//! Hermes Agent: its home (`config.yaml`, `.env`, `auth.json`, `SOUL.md`, `skills/`,
//! `memories/`) and the conversations in `state.db`.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use azazel_ai::{ModelOverride, ProviderSettings, ThinkingLevel, WireApi};
use serde_json::{Map, Value};

use super::convert::{
    Env, Providers, add_context_file, add_skills, env_lines, provider_id, provider_of_variable, read_json,
    read_text, read_yaml, toml_of,
};
use super::model::{
    Chat, ChatRef, Found, InPlace, Key, Kind, Login, MemoryItem, Provider, Role, Scope, Secret, Server,
    Setting, Source,
};

/// Where Hermes keeps its data: `HERMES_HOME`, else `%LOCALAPPDATA%\hermes` on Windows and
/// `~/.hermes` elsewhere; a profile picked with `hermes profile use` moves it under `profiles/`.
pub fn root(env: &Env) -> PathBuf {
    let suffix = env.var("HERMES_DATA_DIR_SUFFIX").unwrap_or("");
    let native = match cfg!(windows) {
        true => env
            .var("LOCALAPPDATA")
            .map_or_else(|| env.home.join("AppData").join("Local"), PathBuf::from)
            .join(format!("hermes{suffix}")),
        false => env.home.join(format!(".hermes{suffix}")),
    };
    let base = match env.var("HERMES_HOME") {
        Some(dir) => expand(env, dir),
        None => native,
    };
    // A home that already is a profile stays the one asked for.
    if base
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "profiles")
    {
        return base;
    }
    let active = std::fs::read_to_string(base.join("active_profile")).unwrap_or_default();
    let name = active.trim_start_matches('\u{feff}').trim();
    match plain_name(name) && name != "default" {
        true => {
            let profile = base.join("profiles").join(name);
            match profile.is_dir() {
                true => profile,
                false => base,
            }
        }
        false => base,
    }
}

/// Whether `name` is one directory and nothing else.
fn plain_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None))
}

fn expand(env: &Env, path: &str) -> PathBuf {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => env.home.join(rest),
        None if path == "~" => env.home.clone(),
        None => PathBuf::from(path),
    }
}

/// Everything Hermes holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !["config.yaml", ".env", "state.db"]
        .iter()
        .any(|name| root.join(name).is_file())
    {
        return None;
    }
    let mut found = Found::new(Source::Hermes, &root);

    let config_file = root.join("config.yaml");
    let config = match config_file.is_file() {
        true => read_yaml(&mut found, &config_file),
        false => None,
    };
    let config = config.as_ref().and_then(Value::as_object);
    let dotenv = read_text(&mut found, &root.join(".env"))
        .map(|text| env_lines(&text))
        .unwrap_or_default();
    let mut variables = HashMap::new();
    if let Some(config) = config {
        variables = models(&mut found, config, &config_file);
        servers(&mut found, config);
        settings(&mut found, config);
        leftovers(&mut found, config);
        external_skills(&mut found, env, config);
    }
    env_keys(&mut found, dotenv, &variables);
    sign_ins(&mut found, &root);

    own_skills(&mut found, &root.join("skills"));
    soul(&mut found, env, &root.join("SOUL.md"));
    memories(&mut found, &root.join("memories"));
    for (name, what) in [
        ("cron", "scheduled jobs"),
        ("hooks", "gateway hooks"),
        ("plugins", "plugins"),
    ] {
        let holds = std::fs::read_dir(root.join(name)).is_ok_and(|mut entries| entries.next().is_some());
        if holds {
            found.lossy(
                Kind::Settings,
                format!("{name}/: Hermes's {what} are not carried over"),
            );
        }
    }
    chats(&mut found, &root);
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Hermes holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".hermes");
    // A project that is the home directory would list the user's own skills twice.
    if azazel_core::paths::canonical(&ours) != azazel_core::paths::canonical(&root(env)) {
        add_skills(found, &ours.join("skills"), &here);
    }
    for (name, to) in [
        (".hermes.md", "hermes-project.md"),
        ("HERMES.md", "hermes-project-notes.md"),
    ] {
        let file = project.join(name);
        if file.is_file() {
            add_context_file(found, &file, &here, to, env);
            // Hermes reads the first of the two only.
            break;
        }
    }
    for name in ["AGENTS.md", "CLAUDE.md", ".cursorrules"] {
        let path = project.join(name);
        if path.is_file() {
            found.in_place.push(InPlace {
                kind: Kind::Rules,
                path,
            });
        }
    }
    let shared = project.join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn first<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| text(map, key))
}

/// The variable a value written as `${VAR}` or `${env:VAR}` names.
fn variable_of(value: &str) -> Option<&str> {
    let name = value.strip_prefix("${")?.strip_suffix('}')?;
    Some(name.strip_prefix("env:").unwrap_or(name))
}

/// An id azazel can write as a table name.
fn slug(name: &str) -> String {
    let slug: String = name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
            true => c,
            false => '-',
        })
        .collect();
    slug.trim_matches('-').to_string()
}

fn api_of(mode: Option<&str>, base_url: &str) -> Option<WireApi> {
    Some(match mode.unwrap_or("") {
        "" if base_url.contains("api.anthropic.com")
            || base_url.trim_end_matches('/').ends_with("/anthropic") =>
        {
            WireApi::AnthropicMessages
        }
        "" | "chat_completions" | "openai" | "openai_chat" | "openai-chat" | "chat-completions"
        | "chatcompletions" => WireApi::OpenAiChat,
        "codex_responses" | "responses" | "openai_responses" | "openai-responses" => WireApi::OpenAiResponses,
        "anthropic_messages" | "anthropic" | "anthropic-messages" | "messages" => WireApi::AnthropicMessages,
        "bedrock_converse" | "bedrock" | "bedrock-converse" => WireApi::BedrockConverse,
        _ => return None,
    })
}

/// The azazel id of a provider Hermes names.
fn hermes_provider(name: &str) -> String {
    match name {
        "openai-api" => "openai".to_string(),
        "kimi-coding-cn" => "moonshot".to_string(),
        other => provider_id(other),
    }
}

/// The providers Hermes defines, its default model and fallbacks; returns which provider each
/// key variable belongs to.
fn models(found: &mut Found, config: &Map<String, Value>, file: &Path) -> HashMap<String, String> {
    let mut known = Providers::default();
    let mut variables = HashMap::new();
    let mut named: HashMap<String, String> = HashMap::new();

    let mut entries: Vec<(String, &Map<String, Value>)> = Vec::new();
    for (name, entry) in config
        .get("providers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if let Some(entry) = entry.as_object() {
            entries.push((name.clone(), entry));
        }
    }
    // The list older versions wrote.
    for entry in config
        .get("custom_providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(entry) = entry.as_object()
            && let Some(name) = text(entry, "name")
        {
            entries.push((name.to_string(), entry));
        }
    }
    for (name, entry) in entries {
        let id = slug(&name);
        if id.is_empty() || found.providers.iter().any(|known| known.id == id) {
            continue;
        }
        let what = format!("provider {name}");
        let base_url = first(entry, &["base_url", "url", "api"]).filter(|url| url.contains("://"));
        let Some(base_url) = base_url else {
            found.lossy(
                Kind::Models,
                format!("{what}: it has no `base_url`, so only what Hermes knows of it is left out"),
            );
            continue;
        };
        let Some(api) = api_of(first(entry, &["api_mode", "transport"]), base_url) else {
            found.lossy(
                Kind::Models,
                format!("{what}: azazel does not speak its `api_mode`; it is left out"),
            );
            continue;
        };
        let mut settings = ProviderSettings {
            name: text(entry, "name").map(str::to_string),
            api: Some(api),
            base_url: Some(base_url.to_string()),
            api_key_env: first(entry, &["key_env", "api_key_env"]).map(str::to_string),
            ..ProviderSettings::default()
        };
        if let Some(key) = text(entry, "api_key") {
            match variable_of(key) {
                Some(variable) => settings.api_key_env = Some(variable.to_string()),
                None => found.keys.push(Key {
                    provider: id.clone(),
                    key: Secret::new(key),
                    origin: format!("config.yaml ({what})"),
                }),
            }
        }
        if let Some(variable) = &settings.api_key_env {
            variables.insert(variable.clone(), id.clone());
        }
        for (header, value) in entry
            .get("extra_headers")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(value) = value.as_str() {
                settings.headers.insert(header.clone(), value.to_string());
            }
        }
        if let Some(body) = entry.get("extra_body").and_then(Value::as_object) {
            settings.extra_body = body.clone();
        }
        for dropped in [
            "key_cmd",
            "ssl_ca_cert",
            "ssl_verify",
            "rate_limit_delay",
            "session_affinity_header",
        ] {
            if entry.contains_key(dropped) {
                found.lossy(Kind::Models, format!("{what}: `{dropped}` has no equivalent"));
            }
        }
        let context = |value: Option<&Value>| value.and_then(Value::as_u64).filter(|n| *n > 0);
        let shared = context(entry.get("context_length"));
        let model = |window: Option<u64>| ModelOverride {
            context_window: window,
            ..ModelOverride::default()
        };
        let mut models: Vec<(String, ModelOverride)> = match entry.get("models") {
            Some(Value::Object(map)) => map
                .iter()
                .map(|(id, value)| (id.clone(), model(context(value.get("context_length")).or(shared))))
                .collect(),
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(|item| item.as_str().or_else(|| item.get("id").and_then(Value::as_str)))
                .map(|id| (id.to_string(), model(shared)))
                .collect(),
            _ => Vec::new(),
        };
        if let Some(id) = first(entry, &["default_model", "model"])
            && !models.iter().any(|(known, _)| known == id)
        {
            models.push((id.to_string(), model(shared)));
        }
        known.add_custom(&id);
        named.insert(name.clone(), id.clone());
        found.providers.push(Provider { id, settings, models });
    }

    let main = match config.get("model") {
        Some(Value::String(model)) if !model.trim().is_empty() => {
            let mut map = Map::new();
            map.insert("default".to_string(), Value::String(model.clone()));
            Some(map)
        }
        Some(Value::Object(map)) => Some(map.clone()),
        _ => None,
    };
    let mut chain = Vec::new();
    let selector = |found: &mut Found, known: &mut Providers, entry: &Map<String, Value>| {
        let model = first(entry, &["default", "model", "name"])?;
        let asked = text(entry, "provider").unwrap_or("auto");
        let base_url = text(entry, "base_url");
        let openrouter = base_url.is_none_or(|url| url.contains("openrouter.ai"));
        let own = named.get(asked.strip_prefix("custom:").unwrap_or(asked)).cloned();
        let provider = match own {
            Some(id) => id,
            // An address written beside the model is an endpoint of its own.
            None if matches!(asked, "custom" | "auto") && !openrouter => {
                let base_url = base_url?;
                let Some(api) = api_of(text(entry, "api_mode"), base_url) else {
                    found.lossy(
                        Kind::Models,
                        format!("model {model}: azazel does not speak its `api_mode`; it is left out"),
                    );
                    return None;
                };
                let written = text(entry, "api_key");
                let window = entry.get("context_length").and_then(Value::as_u64);
                let entry_of = |window| ModelOverride {
                    context_window: window,
                    ..ModelOverride::default()
                };
                let same = found.providers.iter_mut().find(|known| {
                    known.id.starts_with("hermes-custom")
                        && known.settings.base_url.as_deref() == Some(base_url)
                        && known.settings.api == Some(api)
                });
                match same {
                    Some(provider) => {
                        if !provider.models.iter().any(|(known, _)| known == model) {
                            provider.models.push((model.to_string(), entry_of(window)));
                        }
                        let id = provider.id.clone();
                        let other = written
                            .filter(|key| variable_of(key).is_none())
                            .is_some_and(|key| {
                                !found
                                    .keys
                                    .iter()
                                    .any(|k| k.provider == id && k.key.expose() == key)
                            });
                        if other {
                            found.lossy(
                                Kind::Keys,
                                format!("model {model}: a second key for the address of {id} is left out"),
                            );
                        }
                        id
                    }
                    None => {
                        let mut id = "hermes-custom".to_string();
                        let mut n = 1;
                        while found.providers.iter().any(|known| known.id == id) {
                            n += 1;
                            id = format!("hermes-custom-{n}");
                        }
                        let mut settings = ProviderSettings {
                            api: Some(api),
                            base_url: Some(base_url.to_string()),
                            ..ProviderSettings::default()
                        };
                        if let Some(key) = written {
                            match variable_of(key) {
                                Some(variable) => settings.api_key_env = Some(variable.to_string()),
                                None => found.keys.push(Key {
                                    provider: id.clone(),
                                    key: Secret::new(key),
                                    origin: "config.yaml (model)".to_string(),
                                }),
                            }
                        }
                        known.add_custom(&id);
                        found.providers.push(Provider {
                            id: id.clone(),
                            settings,
                            models: vec![(model.to_string(), entry_of(window))],
                        });
                        id
                    }
                }
            }
            None if asked == "auto" => "openrouter".to_string(),
            None => {
                let provider = hermes_provider(asked);
                if let Some(key) = text(entry, "api_key").filter(|key| variable_of(key).is_none()) {
                    found.keys.push(Key {
                        provider: provider.clone(),
                        key: Secret::new(key),
                        origin: "config.yaml (model)".to_string(),
                    });
                }
                provider
            }
        };
        Some(format!("{provider}/{model}"))
    };
    if let Some(main) = &main
        && let Some(mut spec) = selector(found, &mut known, main)
    {
        let effort = config
            .get("agent")
            .and_then(Value::as_object)
            .and_then(|agent| text(agent, "reasoning_effort"));
        if let Some(effort) = effort.filter(|effort| effort.parse::<ThinkingLevel>().is_ok()) {
            spec = format!("{spec}:{effort}");
        }
        chain.push(spec);
    }
    for key in ["fallback_providers", "fallback_model"] {
        let list = match config.get(key) {
            Some(Value::Array(list)) => list.iter().collect(),
            Some(one @ Value::Object(_)) => vec![one],
            _ => Vec::new(),
        };
        for entry in list.into_iter().filter_map(Value::as_object) {
            if let Some(spec) = selector(found, &mut known, entry) {
                chain.push(spec);
            }
        }
    }
    if !chain.is_empty() {
        let chain = known.chain(found, "the default model", &chain);
        if !chain.is_empty() {
            found.roles.push(Role {
                name: "default".to_string(),
                chain,
            });
        }
    } else if main.is_some() {
        found.lossy(
            Kind::Models,
            format!("{}: the default model could not be read", file.display()),
        );
    }
    for (table, key) in [("delegation", "model"), ("auxiliary", "")] {
        let set = config
            .get(table)
            .and_then(Value::as_object)
            .is_some_and(|table| match key {
                "" => table.values().any(|task| {
                    task.get("model")
                        .and_then(Value::as_str)
                        .is_some_and(|m| !m.is_empty())
                }),
                key => text(table, key).is_some(),
            });
        if set {
            found.lossy(
                Kind::Models,
                format!("`{table}` picks models for particular jobs; give azazel's roles those yourself"),
            );
        }
    }
    variables
}

fn env_keys(found: &mut Found, dotenv: Vec<(String, String)>, variables: &HashMap<String, String>) {
    let mut other = 0usize;
    for (variable, value) in dotenv {
        let provider = variables
            .get(&variable)
            .cloned()
            .or_else(|| provider_of_variable(&variable));
        match provider {
            Some(provider) if !value.is_empty() => found.keys.push(Key {
                provider,
                key: Secret::new(value),
                origin: format!(".env ({variable})"),
            }),
            _ => other += 1,
        }
    }
    if other > 0 {
        found.lossy(
            Kind::Keys,
            format!("{other} other variables in .env (tool and messaging settings) are not carried over"),
        );
    }
}

/// `auth.json`: keys that were added by hand travel, sign-ins are only listed.
fn sign_ins(found: &mut Found, root: &Path) {
    let mut logins: Vec<Login> = Vec::new();
    let mut login = |provider: String, who: Option<String>| {
        if !logins.iter().any(|known| known.provider == provider) {
            logins.push(Login { provider, who });
        }
    };
    let file = root.join("auth.json");
    let auth = match file.is_file() {
        true => read_json(found, &file),
        false => None,
    };
    let table = |key: &str| {
        auth.as_ref()
            .and_then(|auth| auth.get(key))
            .and_then(Value::as_object)
    };
    for (name, entries) in table("credential_pool").into_iter().flatten() {
        let provider = match name.strip_prefix("custom:") {
            Some(own) => slug(own),
            None => hermes_provider(name),
        };
        for entry in entries
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            match text(entry, "auth_type") {
                Some("api_key") => {
                    // A key borrowed from the environment is stored without its value.
                    if let Some(key) = text(entry, "access_token")
                        && !found.keys.iter().any(|known| known.key.expose() == key)
                    {
                        found.keys.push(Key {
                            provider: provider.clone(),
                            key: Secret::new(key),
                            origin: "auth.json".to_string(),
                        });
                    }
                }
                Some(_) => login(provider.clone(), None),
                None => {}
            }
        }
    }
    for (name, state) in table("providers").into_iter().flatten() {
        if state.as_object().is_some_and(|state| !state.is_empty()) {
            login(hermes_provider(name), None);
        }
    }
    if root.join(".anthropic_oauth.json").is_file() {
        login("anthropic".to_string(), None);
    }
    found.logins.extend(logins);
}

/// The skills Hermes installed itself, which its manifest names.
fn bundled(root: &Path) -> HashSet<String> {
    std::fs::read_to_string(root.join(".bundled_manifest"))
        .unwrap_or_default()
        .lines()
        .map(|line| line.split(':').next().unwrap_or("").trim().to_string())
        .filter(|name| !name.is_empty())
        .collect()
}

fn own_skills(found: &mut Found, root: &Path) {
    let bundled = bundled(root);
    let before = found.files.len();
    add_skills(found, root, &Scope::Home);
    let mut shipped = 0usize;
    let added = found.files.split_off(before);
    for item in added {
        let hidden = item.from.strip_prefix(root).is_ok_and(|relative| {
            relative
                .components()
                .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
        });
        if hidden {
            continue;
        }
        let name = |name: &std::ffi::OsStr| bundled.contains(name.to_string_lossy().as_ref());
        if item.from.file_name().is_some_and(name) {
            shipped += 1;
            continue;
        }
        found.files.push(item);
    }
    if shipped > 0 {
        found.lossy(
            Kind::Skills,
            format!("{shipped} skills that ship with Hermes are left out, edited ones among them"),
        );
    }
}

fn external_skills(found: &mut Found, env: &Env, config: &Map<String, Value>) {
    let dirs = config
        .get("skills")
        .and_then(|skills| skills.get("external_dirs"));
    let dirs: Vec<&Value> = match dirs {
        Some(Value::Array(list)) => list.iter().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(one) => vec![one],
    };
    for dir in dirs {
        let Some(written) = dir.as_str() else {
            found.lossy(
                Kind::Skills,
                "skills.external_dirs: an entry that is not a path is skipped",
            );
            continue;
        };
        let dir = expand(env, written);
        let why = if !dir.is_absolute() {
            "it is not an absolute path"
        } else if dir == env.home.join(".agents").join("skills") {
            "azazel reads it where it is"
        } else if !dir.is_dir() {
            "there is no such directory"
        } else {
            add_skills(found, &dir, &Scope::Home);
            continue;
        };
        found.lossy(
            Kind::Skills,
            format!("skills.external_dirs: `{written}` is skipped: {why}"),
        );
    }
}

/// The persona, unless it is still what Hermes wrote there itself.
fn soul(found: &mut Found, env: &Env, file: &Path) {
    let Some(content) = read_text(found, file) else {
        return;
    };
    let mut said = String::new();
    let mut rest = content.as_str();
    while let Some(start) = rest.find("<!--") {
        said.push_str(&rest[..start]);
        rest = rest[start..].split_once("-->").map_or("", |(_, after)| after);
    }
    said.push_str(rest);
    let mut lines = said
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let Some(opening) = lines.next() else { return };
    if opening.starts_with("You are Hermes Agent,") && lines.next().is_none() {
        found.lossy(
            Kind::Rules,
            "SOUL.md is Hermes's own default persona and is left out",
        );
        return;
    }
    add_context_file(found, file, &Scope::Home, "hermes-soul.md", env);
}

fn memories(found: &mut Found, dir: &Path) {
    for (name, kind) in [("MEMORY.md", "fact"), ("USER.md", "preference")] {
        let file = dir.join(name);
        if !file.is_file() {
            continue;
        }
        let Some(content) = read_text(found, &file) else {
            continue;
        };
        for entry in content.replace("\r\n", "\n").split("\n§\n") {
            if !entry.trim().is_empty() {
                found.memories.push(MemoryItem {
                    scope: Scope::Home,
                    kind,
                    text: entry.trim().to_string(),
                });
            }
        }
    }
}

fn servers(found: &mut Found, config: &Map<String, Value>) {
    let servers = config.get("mcp_servers").and_then(Value::as_object);
    for (name, entry) in servers.into_iter().flatten() {
        if !entry.is_object() {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: it is not a table; it is left out"),
            );
            continue;
        }
        let mut entry = entry.clone();
        let timeout = entry
            .get("timeout")
            .and_then(Value::as_u64)
            .filter(|seconds| *seconds > 0);
        if let Some(fields) = entry.as_object_mut() {
            if let Some(word) = fields.get("enabled").and_then(Value::as_str) {
                let off = matches!(word.to_ascii_lowercase().as_str(), "false" | "0" | "no" | "off");
                fields.insert("enabled".to_string(), Value::Bool(!off));
            }
            let tools = fields.remove("tools");
            for (theirs, ours) in [("include", "includeTools"), ("exclude", "excludeTools")] {
                if let Some(list) = tools.as_ref().and_then(|tools| tools.get(theirs)) {
                    fields.insert(ours.to_string(), list.clone());
                }
            }
            for dropped in [
                "auth",
                "oauth",
                "sampling",
                "connect_timeout",
                "ssl_verify",
                "client_cert",
            ] {
                if fields.remove(dropped).is_some() {
                    found.lossy(
                        Kind::Mcp,
                        format!("server {name}: `{dropped}` is not carried over"),
                    );
                }
            }
        }
        found.servers.push(Server {
            scope: Scope::Home,
            name: name.clone(),
            entry,
            timeout,
        });
    }
}

fn settings(found: &mut Found, config: &Map<String, Value>) {
    let mut set = |key: [&str; 2], value: Value, from: &str| {
        if let Some(value) = toml_of(&value) {
            found.settings.push(Setting {
                key: key.iter().map(|part| (*part).to_string()).collect(),
                value,
                from: from.to_string(),
            });
        }
    };
    let approvals = config.get("approvals").and_then(Value::as_object);
    // YAML reads a bare `off` as false.
    let mode = approvals
        .and_then(|approvals| approvals.get("mode"))
        .map(|mode| match mode {
            Value::Bool(false) => "off",
            other => other.as_str().unwrap_or(""),
        });
    match mode {
        Some("manual" | "smart") => set(["permissions", "mode"], "manual".into(), "approvals.mode"),
        Some("off") => set(["permissions", "mode"], "auto".into(), "approvals.mode"),
        _ => {}
    }
    let children = config
        .get("delegation")
        .and_then(|delegation| delegation.get("max_concurrent_children"))
        .and_then(Value::as_u64)
        .filter(|children| *children > 0);
    if let Some(children) = children {
        set(
            ["team", "max_parallel"],
            children.into(),
            "delegation.max_concurrent_children",
        );
    }
    match mode {
        Some("smart") => found.lossy(
            Kind::Settings,
            "approvals.mode: smart becomes `manual`: azazel asks you, not a model",
        ),
        Some("off") => found.lossy(
            Kind::Settings,
            "approvals.mode: off becomes `auto`, which keeps azazel's guards",
        ),
        _ => {}
    }
}

/// Names what has no equivalent.
fn leftovers(found: &mut Found, config: &Map<String, Value>) {
    let filled = |value: Option<&Value>| match value {
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Array(list)) => !list.is_empty(),
        _ => false,
    };
    let approvals = config.get("approvals");
    let deny = approvals.and_then(|approvals| approvals.get("deny"));
    let tools = approvals.and_then(|approvals| approvals.get("tools"));
    if filled(deny) || filled(tools) {
        found.lossy(
            Kind::Settings,
            "approvals.deny and approvals.tools are not carried over: add azazel's permission rules yourself",
        );
    }
    if filled(config.get("command_allowlist")) {
        found.lossy(Kind::Settings, "command_allowlist is not carried over");
    }
    if filled(config.get("quick_commands")) {
        found.lossy(
            Kind::Commands,
            "quick_commands run without the model; azazel's commands are prompts, so they are left out",
        );
    }
    for (key, kind) in [("personalities", Kind::Agents), ("hooks", Kind::Settings)] {
        if filled(config.get(key)) {
            found.lossy(kind, format!("{key} are not carried over"));
        }
    }
    const READ: [&str; 11] = [
        "model",
        "providers",
        "custom_providers",
        "fallback_providers",
        "fallback_model",
        "agent",
        "approvals",
        "delegation",
        "mcp_servers",
        "skills",
        "_config_version",
    ];
    // Those with a note of their own above, when they hold something.
    const NOTED: [&str; 5] = [
        "auxiliary",
        "command_allowlist",
        "quick_commands",
        "personalities",
        "hooks",
    ];
    let others: Vec<&str> = config
        .iter()
        .filter(|(key, value)| {
            !READ.contains(&key.as_str()) && !(NOTED.contains(&key.as_str()) && filled(Some(value)))
        })
        .map(|(key, _)| key.as_str())
        .collect();
    if !others.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("config.yaml: not carried over: {}", others.join(", ")),
        );
    }
}

// ---------------------------------------------------------------- chats

#[cfg(not(feature = "memory"))]
fn chats(found: &mut Found, root: &Path) {
    if root.join("state.db").is_file() {
        found.lossy(
            Kind::Chats,
            "the conversations in state.db are not read: this build of azazel cannot open SQLite files",
        );
    }
}

#[cfg(not(feature = "memory"))]
pub fn read_chat(_reference: &ChatRef) -> Result<Chat, String> {
    Err("this build of azazel cannot open SQLite files".to_string())
}

#[cfg(feature = "memory")]
pub use db::read_chat;

#[cfg(feature = "memory")]
use db::chats;

#[cfg(feature = "memory")]
mod db {
    use super::super::convert::title_of;
    use super::super::model::{Turn, TurnKind};
    use super::super::sqlite::{column, columns, open_database};
    use super::*;
    use azazel_ai::{Block, Usage};
    use rusqlite::Connection;

    /// How the summary rows of a compaction begin.
    const SUMMARIES: [&str; 2] = ["[CONTEXT COMPACTION", "[CONTEXT SUMMARY]:"];
    const CONTENT_JSON: &str = "\u{0}json:";

    struct Session {
        parent: Option<String>,
        title: Option<String>,
        cwd: Option<String>,
        model: Option<String>,
        provider: Option<String>,
        source: Option<String>,
        /// The markers in `model_config`, each naming the session this one was made from.
        delegate_from: Option<String>,
        branched_from: Option<String>,
        reset_from: Option<String>,
        compressed: bool,
        started: f64,
    }

    /// Every session that could be read, and how many rows could not.
    fn sessions(conn: &Connection) -> rusqlite::Result<(Vec<(String, Session)>, usize)> {
        let have = columns(conn, "sessions");
        let want = |name: &str| column(&have, name);
        let mut statement = conn.prepare(&format!(
            "SELECT id, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM sessions ORDER BY rowid",
            want("parent_session_id"),
            want("title"),
            want("cwd"),
            want("model"),
            want("billing_provider"),
            want("model_config"),
            want("end_reason"),
            want("started_at"),
            want("source"),
        ))?;
        let rows = statement.query_map([], |row| {
            let config: Option<String> = row.get(6)?;
            let config: Value = config
                .and_then(|config| serde_json::from_str(&config).ok())
                .unwrap_or(Value::Null);
            let marker = |key: &str| config[key].as_str().map(str::to_string);
            let reason: Option<String> = row.get(7)?;
            Ok((
                row.get::<_, String>(0)?,
                Session {
                    parent: row.get(1)?,
                    title: row.get(2)?,
                    cwd: row.get(3)?,
                    model: row.get(4)?,
                    provider: row.get(5)?,
                    delegate_from: marker("_delegate_from"),
                    branched_from: marker("_branched_from"),
                    reset_from: marker("_reset_from"),
                    compressed: reason.as_deref() == Some("compression"),
                    started: row.get::<_, Option<f64>>(8)?.unwrap_or(0.0),
                    source: row.get(9)?,
                },
            ))
        })?;
        let mut out = Vec::new();
        let mut unread = 0;
        for row in rows {
            match row {
                Ok(row) => out.push(row),
                Err(_) => unread += 1,
            }
        }
        Ok((out, unread))
    }

    /// The session this one continues, when a compaction moved it into a new one. A branch,
    /// a delegation or a reset names its parent in a marker; a continuation only inherits them.
    fn continued<'a>(all: &'a HashMap<String, Session>, session: &Session) -> Option<&'a str> {
        let parent = session.parent.as_deref()?;
        let (id, older) = all.get_key_value(parent)?;
        let marked = [
            &session.delegate_from,
            &session.branched_from,
            &session.reset_from,
        ]
        .iter()
        .any(|marker| marker.as_deref() == Some(parent));
        (older.compressed && !marked && session.source.as_deref() != Some("tool")).then_some(id.as_str())
    }

    /// The sessions of one conversation that ends in `id`, the oldest first.
    fn lineage<'a>(all: &'a HashMap<String, Session>, id: &'a str) -> Vec<&'a str> {
        let mut lineage = vec![id];
        let mut at = id;
        while let Some(older) = all.get(at).and_then(|session| continued(all, session)) {
            if lineage.contains(&older) {
                break;
            }
            lineage.push(older);
            at = older;
        }
        lineage.reverse();
        lineage
    }

    /// Whether the conversation that starts with this session was spawned by `delegate_task`.
    fn delegated(first: &Session) -> bool {
        first.delegate_from.is_some() && (first.parent.is_none() || first.delegate_from == first.parent)
    }

    pub(super) fn chats(found: &mut Found, root: &Path) {
        let database = root.join("state.db");
        let old = std::fs::read_dir(root.join("sessions"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.ends_with(".jsonl") || (name.starts_with("session_") && name.ends_with(".json"))
            })
            .count();
        if old > 0 {
            found.lossy(
                Kind::Chats,
                format!("{old} session files under sessions/ are not read: conversations come from state.db"),
            );
        }
        if !database.is_file() {
            return;
        }
        let listed = open_database(&database).and_then(|conn| {
            let (rows, unread) = sessions(&conn).map_err(|e| e.to_string())?;
            let with_messages: HashSet<String> = conn
                .prepare("SELECT DISTINCT session_id FROM messages")
                .and_then(|mut s| {
                    let ids = s.query_map([], |row| row.get(0))?;
                    Ok(ids.filter_map(Result::ok).collect())
                })
                .map_err(|e| e.to_string())?;
            let order: Vec<String> = rows.iter().map(|(id, _)| id.clone()).collect();
            let all: HashMap<String, Session> = rows.into_iter().collect();
            let replaced: HashSet<&str> = all.values().filter_map(|s| continued(&all, s)).collect();
            let mut out = Vec::new();
            for id in &order {
                let Some(session) = all.get(id) else { continue };
                let spawned = lineage(&all, id)
                    .first()
                    .and_then(|first| all.get(*first))
                    .is_some_and(delegated);
                if spawned || replaced.contains(id.as_str()) || !with_messages.contains(id) {
                    continue;
                }
                let title = match session.title.as_deref().and_then(title_of) {
                    Some(title) => Some(title),
                    None => opening(&conn, id),
                };
                out.push(ChatRef {
                    file: database.clone(),
                    id: id.clone(),
                    cwd: session
                        .cwd
                        .as_deref()
                        .filter(|cwd| !cwd.is_empty())
                        .map(PathBuf::from),
                    title,
                });
            }
            Ok((out, unread))
        });
        match listed {
            Ok((chats, unread)) => {
                found.chats = chats;
                if unread > 0 {
                    found.problem(&database, format!("{unread} sessions could not be read"));
                }
            }
            Err(why) => found.problem(&database, why),
        }
    }

    /// The first thing the user said, for a session without a title.
    fn opening(conn: &Connection, id: &str) -> Option<String> {
        let content: String = conn
            .query_row(
                "SELECT content FROM messages WHERE session_id = ?1 AND role = 'user' AND content IS NOT NULL
                 ORDER BY id LIMIT 1",
                [id],
                |row| row.get(0),
            )
            .ok()?;
        blocks_of(&content).iter().find_map(|block| match block {
            Block::Text { text } => title_of(text),
            _ => None,
        })
    }

    /// A stored content column: text, or the JSON of its parts behind a marker.
    fn blocks_of(content: &str) -> Vec<Block> {
        let Some(json) = content.strip_prefix(CONTENT_JSON) else {
            return match content.is_empty() {
                true => Vec::new(),
                false => vec![Block::text(content)],
            };
        };
        match serde_json::from_str::<Value>(json) {
            Ok(Value::Array(parts)) => parts.iter().filter_map(part).collect(),
            Ok(Value::String(text)) => vec![Block::text(text)],
            _ => vec![Block::text(content)],
        }
    }

    fn part(part: &Value) -> Option<Block> {
        match part["type"].as_str() {
            Some("text" | "input_text" | "output_text") => part["text"].as_str().map(Block::text),
            Some("image_url" | "input_image") => {
                let url = part["image_url"]["url"]
                    .as_str()
                    .or_else(|| part["image_url"].as_str())?;
                let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
                Some(Block::Image {
                    mime: mime.to_string(),
                    data: data.to_string(),
                })
            }
            _ => None,
        }
    }

    fn timestamp(seconds: f64) -> Option<jiff::Timestamp> {
        jiff::Timestamp::from_millisecond((seconds * 1000.0) as i64)
            .ok()
            .filter(|_| seconds > 0.0)
    }

    /// The calls of an assistant row, in the shape of the chat completions API.
    fn calls(column: Option<String>) -> Vec<Block> {
        let calls: Value = column
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null);
        calls
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|call| {
                let id = call["id"].as_str().or_else(|| call["call_id"].as_str())?;
                let name = call["function"]["name"].as_str()?;
                let arguments = &call["function"]["arguments"];
                let input = match arguments.as_str() {
                    Some(text) => serde_json::from_str(text)
                        .unwrap_or_else(|_| serde_json::json!({ "arguments": text })),
                    None => arguments.clone(),
                };
                Some(Block::ToolCall {
                    id: id.to_string(),
                    name: name.to_string(),
                    input,
                    signature: None,
                })
            })
            .collect()
    }

    /// Hermes answers a failed call with an `error` in the JSON of its result.
    fn failed(content: &str) -> bool {
        serde_json::from_str::<Value>(content).is_ok_and(|result| {
            result["success"] == Value::Bool(false)
                || result["error"].as_str().is_some_and(|error| !error.is_empty())
        })
    }

    /// The rows of one session, appended to `chat`.
    fn turns(
        conn: &Connection,
        id: &str,
        session: &Session,
        seen: &mut HashSet<String>,
        chat: &mut Chat,
    ) -> rusqlite::Result<()> {
        let have = columns(conn, "messages");
        let want = |name: &str| column(&have, name);
        // A row that is neither active nor compacted was taken back.
        let live = match have.contains("active") && have.contains("compacted") {
            true => "AND (active = 1 OR compacted = 1)",
            false => "",
        };
        let mut statement = conn.prepare(&format!(
            "SELECT role, content, tool_call_id, tool_calls, timestamp, {}, {}, {}, {}, {}
             FROM messages WHERE session_id = ?1 {live} ORDER BY id",
            want("reasoning"),
            want("reasoning_content"),
            want("token_count"),
            want("_compressed_summary"),
            want("message_uid"),
        ))?;
        let mut rows = statement.query([id])?;
        // The summary whose kept tail is being written again.
        let mut summed: Option<usize> = None;
        while let Some(row) = rows.next()? {
            // A compaction writes the tail it keeps again, under the same id.
            if let Some(uid) = row.get::<_, Option<String>>(9)?
                && !uid.is_empty()
                && !seen.insert(uid)
            {
                if let Some(at) = summed
                    && let Some(TurnKind::Compaction { kept, .. }) =
                        chat.turns.get_mut(at).map(|turn| &mut turn.kind)
                {
                    *kept += 1;
                }
                continue;
            }
            let role: String = row.get(0)?;
            let content: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let at = timestamp(row.get::<_, Option<f64>>(4)?.unwrap_or(0.0));
            let summary = row.get::<_, Option<i64>>(8)?.unwrap_or(0) != 0
                || SUMMARIES.iter().any(|start| content.starts_with(start));
            let kind = if summary {
                let summary = blocks_of(&content)
                    .into_iter()
                    .filter_map(|block| match block {
                        Block::Text { text } => Some(text),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                TurnKind::Compaction {
                    summary,
                    tokens_before: 0,
                    kept: 0,
                }
            } else {
                match role.as_str() {
                    "user" => TurnKind::User(blocks_of(&content)),
                    "assistant" => {
                        let mut blocks = Vec::new();
                        let reasoning = [row.get::<_, Option<String>>(5)?, row.get(6)?]
                            .into_iter()
                            .flatten()
                            .find(|text| !text.trim().is_empty());
                        if let Some(text) = reasoning {
                            blocks.push(Block::Thinking {
                                text,
                                signature: None,
                                redacted: false,
                            });
                        }
                        blocks.extend(blocks_of(&content));
                        blocks.extend(calls(row.get(3)?));
                        let provider = session.provider.as_deref().filter(|p| !p.is_empty());
                        let model = session.model.clone().filter(|model| !model.is_empty());
                        TurnKind::Assistant {
                            blocks,
                            model: model
                                .map(|model| (hermes_provider(provider.unwrap_or("openrouter")), model)),
                            api: None,
                            usage: Usage {
                                output: row.get::<_, Option<i64>>(7)?.unwrap_or(0).max(0) as u64,
                                ..Usage::default()
                            },
                            failed: false,
                        }
                    }
                    "tool" => TurnKind::ToolResult {
                        call_id: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        is_error: failed(&content),
                        content: blocks_of(&content),
                    },
                    _ => continue,
                }
            };
            let empty = match &kind {
                TurnKind::User(blocks) | TurnKind::Assistant { blocks, .. } => blocks.is_empty(),
                _ => false,
            };
            if empty {
                continue;
            }
            // A new message ends the copies.
            summed = matches!(kind, TurnKind::Compaction { .. }).then_some(chat.turns.len());
            chat.turns.push(Turn { at, kind });
        }
        Ok(())
    }

    /// A conversation with the sessions compaction split it into, and its sub-agents'.
    pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
        let conn = open_database(&reference.file)?;
        let (rows, _) = sessions(&conn).map_err(|e| e.to_string())?;
        let all: HashMap<String, Session> = rows.into_iter().collect();
        let (id, _) = all.get_key_value(&reference.id).ok_or("the session is gone")?;
        let own = lineage(&all, id);

        let mut chat = Chat {
            id: reference.id.clone(),
            title: reference.title.clone(),
            cwd: reference.cwd.clone(),
            created: own
                .first()
                .and_then(|first| all.get(*first))
                .and_then(|first| timestamp(first.started)),
            ..Chat::default()
        };
        let mut seen = HashSet::new();
        for id in &own {
            let Some(session) = all.get(*id) else { continue };
            turns(&conn, id, session, &mut seen, &mut chat).map_err(|e| e.to_string())?;
        }

        // Sub-agents, their own sub-agents among them.
        let replaced: HashSet<&str> = all.values().filter_map(|s| continued(&all, s)).collect();
        let mut children: Vec<(&Session, Vec<&str>)> = all
            .keys()
            .filter(|id| !replaced.contains(id.as_str()))
            .filter_map(|id| {
                let lineage = lineage(&all, id);
                let first = all.get(*lineage.first()?)?;
                delegated(first).then_some((first, lineage))
            })
            .collect();
        children.sort_by(|a, b| a.0.started.total_cmp(&b.0.started).then(a.1.cmp(&b.1)));
        let mut parents: HashSet<&str> = own.iter().copied().collect();
        while let Some(at) = children.iter().position(|(first, _)| {
            first
                .parent
                .as_deref()
                .is_some_and(|parent| parents.contains(parent))
        }) {
            let (first, sessions) = children.remove(at);
            parents.extend(sessions.iter().copied());
            let Some(tip) = sessions.last().and_then(|id| all.get(*id)) else {
                continue;
            };
            let mut agent = Chat {
                id: sessions.last().map(|id| (*id).to_string()).unwrap_or_default(),
                title: tip.title.clone(),
                created: timestamp(first.started),
                ..Chat::default()
            };
            let mut seen = HashSet::new();
            let read = sessions.iter().try_for_each(|id| match all.get(*id) {
                Some(session) => turns(&conn, id, session, &mut seen, &mut agent),
                None => Ok(()),
            });
            match read {
                Ok(()) if !agent.turns.is_empty() => {
                    let name = tip.title.clone().unwrap_or_else(|| "delegate".to_string());
                    chat.agents.push((name, agent));
                }
                Ok(()) => {}
                Err(why) => chat
                    .dropped
                    .push(format!("a sub-agent's messages could not be read: {why}")),
            }
        }
        Ok(chat)
    }
}
