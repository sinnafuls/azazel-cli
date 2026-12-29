//! OpenCode: its configuration directory (`opencode.json`, `AGENTS.md`, agents, commands,
//! skills) and its data directory (`auth.json`, the SQLite database, and the JSON files older
//! versions kept conversations in).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use azazel_ai::{Block, Cost, ModelOverride, ProviderSettings, ThinkingLevel, Usage, WireApi};
use azazel_core::frontmatter;
use serde_json::{Map, Value};

use super::convert::{
    Env, Providers, add_commands, add_context_file, add_skills, command_body, markdown_files, provider_id,
    read_json, read_text, title_of, toml_of, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Login, Provider, Role, Scope, Secret, Server,
    Setting, Source, Turn, TurnKind,
};

/// Where OpenCode keeps its data, on every system: `$XDG_DATA_HOME/opencode`, else
/// `~/.local/share/opencode`.
pub fn root(env: &Env) -> PathBuf {
    xdg(env, "XDG_DATA_HOME", &[".local", "share"])
}

fn xdg(env: &Env, variable: &str, fallback: &[&str]) -> PathBuf {
    let base = match env.var(variable) {
        Some(dir) => PathBuf::from(dir),
        None => fallback.iter().fold(env.home.clone(), |dir, part| dir.join(part)),
    };
    base.join("opencode")
}

fn config_dir(env: &Env) -> PathBuf {
    match env.var("OPENCODE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => xdg(env, "XDG_CONFIG_HOME", &[".config"]),
    }
}

fn expand(env: &Env, path: &str) -> PathBuf {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => env.home.join(rest),
        None => PathBuf::from(path),
    }
}

/// The databases: the one `OPENCODE_DB` names, else `opencode.db` and those of other channels.
fn databases(env: &Env) -> Vec<PathBuf> {
    let data = root(env);
    if let Some(named) = env.var("OPENCODE_DB") {
        return Some(data.join(named))
            .filter(|path| path.is_file())
            .into_iter()
            .collect();
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(&data)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            path.is_file() && name.starts_with("opencode") && name.ends_with(".db")
        })
        .collect();
    // `opencode.db` first: the same session in two files is taken from it.
    out.sort_by_key(|path| (path.file_name() != Some("opencode.db".as_ref()), path.clone()));
    out
}

/// Everything OpenCode holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let data = root(env);
    let config_dir = config_dir(env);
    let databases = databases(env);
    let installed = config_dir.is_dir()
        || !databases.is_empty()
        || data.join("auth.json").is_file()
        || data.join("storage").is_dir()
        || data.join("project").is_dir();
    if !installed {
        return None;
    }
    let mut found = Found::new(Source::Opencode, &data);

    let mut config = Map::new();
    for file in global_files(env) {
        if let Some(part) = read_config(&mut found, &file) {
            merge(&mut config, part);
        }
    }
    let catalog = models(&mut found, env, &config);
    keys(&mut found, &data, &databases);
    servers(&mut found, &config, &Scope::Home);
    settings(&mut found, &config);
    leftovers(&mut found, &config);
    definitions(&mut found, env, &config_dir, &config, &Scope::Home, &catalog);

    let rules = config_dir.join("AGENTS.md");
    if rules.is_file() {
        add_context_file(&mut found, &rules, &Scope::Home, "opencode-agents.md", env);
    }
    instructions(&mut found, env, &config_dir, &config, &Scope::Home);

    chats(&mut found, &data, &databases);
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What OpenCode holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".opencode");
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let path = project.join(name);
        if path.is_file() {
            found.in_place.push(InPlace {
                kind: Kind::Rules,
                path,
            });
            // The first of the two is the one that is read.
            break;
        }
    }
    let shared = project.join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
    let mut config = Map::new();
    for dir in [project, ours.as_path()] {
        for name in ["opencode.json", "opencode.jsonc"] {
            if let Some(part) = read_config(found, &dir.join(name)) {
                merge(&mut config, part);
            }
        }
    }
    if config.is_empty() && !ours.is_dir() {
        return;
    }
    // The user's own providers, so that a model of theirs keeps its name.
    let mut scratch = Found::new(Source::Opencode, &root(env));
    let mut global = Map::new();
    for file in global_files(env) {
        if let Some(part) = read_config(&mut scratch, &file) {
            merge(&mut global, part);
        }
    }
    let catalog = models(&mut scratch, env, &global);
    servers(found, &config, &here);
    definitions(found, env, &ours, &config, &here, &catalog);
    instructions(found, env, project, &config, &here);
    let elsewhere: Vec<&str> = [
        "provider",
        "providers",
        "model",
        "small_model",
        "permission",
        "permissions",
    ]
    .into_iter()
    .filter(|key| config.contains_key(*key))
    .collect();
    if !elsewhere.is_empty() {
        found.lossy(
            Kind::Settings,
            format!(
                "{}: the project's {} are not carried over; set them in azazel's configuration",
                project.display(),
                elsewhere.join(", ")
            ),
        );
    }
}

// ---------------------------------------------------------------- configuration

fn global_files(env: &Env) -> Vec<PathBuf> {
    let dir = config_dir(env);
    let mut out: Vec<PathBuf> = ["config.json", "opencode.json", "opencode.jsonc"]
        .iter()
        .map(|name| dir.join(name))
        .collect();
    if let Some(file) = env.var("OPENCODE_CONFIG") {
        out.push(expand(env, file));
    }
    out
}

fn read_config(found: &mut Found, file: &Path) -> Option<Map<String, Value>> {
    if !file.is_file() {
        return None;
    }
    let text = read_text(found, file)?;
    match serde_json::from_str::<Value>(&azazel_core::jsonc::strip(&text)) {
        Ok(Value::Object(map)) => Some(map),
        Ok(_) => {
            found.problem(file, "not a JSON object");
            None
        }
        Err(e) => {
            // The message of serde_json names a place, never the text there.
            found.problem(file, format!("not valid JSON: {e}"));
            None
        }
    }
}

/// Later files win, table by table.
fn merge(into: &mut Map<String, Value>, from: Map<String, Value>) {
    for (key, value) in from {
        match (into.get_mut(&key), value) {
            (Some(Value::Object(old)), Value::Object(new)) => merge(old, new),
            (_, value) => {
                into.insert(key, value);
            }
        }
    }
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn object<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    map.get(key).and_then(Value::as_object)
}

/// The entries of a table that had a singular name before.
fn entries<'a>(config: &'a Map<String, Value>, old: &str, new: &str) -> Vec<(&'a String, &'a Value)> {
    [old, new]
        .into_iter()
        .filter_map(|key| object(config, key))
        .flatten()
        .collect()
}

/// `{env:NAME}` written the way azazel expands it.
fn variables(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("{env:") {
        let Some(end) = rest[at..].find('}') else { break };
        out.push_str(&rest[..at]);
        out.push_str(&format!("${{{}}}", &rest[at + 5..at + end]));
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    out
}

/// What the models of a configuration are called.
#[derive(Default)]
struct Models {
    providers: Providers,
    /// A model's name in the configuration, where the provider knows it by another.
    aliases: HashMap<String, String>,
}

impl Models {
    /// A model reference (`provider/model#variant`, or an object) as a selector.
    fn selector(&self, value: &Value) -> Option<String> {
        let (spec, variant) = match value {
            Value::String(text) => match text.split_once('#') {
                Some((spec, variant)) => (spec.to_string(), Some(variant.to_string())),
                None => (text.clone(), None),
            },
            Value::Object(map) => (
                format!(
                    "{}/{}",
                    text(map, "providerID")?,
                    text(map, "model").or_else(|| text(map, "modelID"))?
                ),
                text(map, "variant").map(str::to_string),
            ),
            _ => return None,
        };
        let spec = self.aliases.get(&spec).cloned().unwrap_or(spec);
        match variant.filter(|variant| variant.parse::<ThinkingLevel>().is_ok()) {
            Some(level) => Some(format!("{spec}:{level}")),
            None => Some(spec),
        }
    }
}

fn opencode_provider(id: &str) -> String {
    match id {
        "google-vertex-anthropic" => "vertex".to_string(),
        "azure-cognitive-services" => "azure".to_string(),
        other => provider_id(other),
    }
}

/// The wire format of the package that talks to a provider.
fn api_of(package: &str) -> Option<WireApi> {
    let package = package.strip_prefix("aisdk:").unwrap_or(package);
    let name = package
        .strip_prefix("@ai-sdk/")
        .or_else(|| package.strip_prefix("@opencode/ai/providers/"))
        .unwrap_or(package);
    Some(match name {
        "openai-compatible" | "mistral" | "groq" | "xai" | "cerebras" | "togetherai" | "deepinfra"
        | "perplexity" => WireApi::OpenAiChat,
        "openai" => WireApi::OpenAiResponses,
        "anthropic" => WireApi::AnthropicMessages,
        "google" => WireApi::GoogleGenerative,
        "amazon-bedrock" => WireApi::BedrockConverse,
        "azure" => WireApi::AzureOpenAiResponses,
        "@openrouter/ai-sdk-provider" | "openrouter" => WireApi::OpenRouter,
        _ => return None,
    })
}

fn model_override(model: &Map<String, Value>) -> ModelOverride {
    let limit = |key: &str| {
        object(model, "limit")
            .and_then(|limit| limit.get(key))
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
    };
    let context_window = limit("context");
    let max_output = limit("output")
        .map(|max| context_window.map_or(max, |window| max.min(window)))
        .and_then(|max| u32::try_from(max).ok());
    let capabilities = object(model, "capabilities");
    let inputs = object(model, "modalities")
        .and_then(|modalities| modalities.get("input"))
        .or_else(|| capabilities.and_then(|capabilities| capabilities.get("input")))
        .and_then(Value::as_array);
    let reasoning = model.get("reasoning").and_then(Value::as_bool).or_else(|| {
        capabilities?
            .get("reasoning")?
            .get("supported")
            .and_then(Value::as_bool)
    });
    // A list of prices by context size starts with the plain one.
    let cost = match model.get("cost") {
        Some(Value::Array(tiers)) => tiers.first(),
        other => other,
    };
    let cost = cost.and_then(|cost| {
        let price = |flat: &str, nested: &str| {
            cost.get(flat)
                .or_else(|| cost.get("cache").and_then(|cache| cache.get(nested)))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        Some(Cost {
            input: cost.get("input")?.as_f64()?,
            output: cost.get("output")?.as_f64()?,
            cache_read: price("cache_read", "read"),
            cache_write: price("cache_write", "write"),
        })
    });
    ModelOverride {
        name: text(model, "name").map(str::to_string),
        context_window,
        max_output,
        vision: inputs.map(|inputs| inputs.iter().any(|input| input.as_str() == Some("image"))),
        reasoning,
        thinking_levels: None,
        cost,
    }
}

/// A key written into the configuration: itself, a variable, or a file to read.
fn config_key(found: &mut Found, env: &Env, value: &str) -> (Option<String>, Option<Secret>) {
    if let Some(variable) = value.strip_prefix("{env:").and_then(|v| v.strip_suffix('}')) {
        return (Some(variable.to_string()), None);
    }
    if let Some(file) = value.strip_prefix("{file:").and_then(|v| v.strip_suffix('}')) {
        let path = config_dir(env).join(expand(env, file));
        return match read_text(found, &path) {
            Some(key) if !key.trim().is_empty() => (None, Some(Secret::new(key.trim()))),
            _ => {
                found.lossy(
                    Kind::Keys,
                    format!("the key file {} could not be read", path.display()),
                );
                (None, None)
            }
        };
    }
    match value.is_empty() || value.contains("{env:") || value.contains("{file:") {
        true => (None, None),
        false => (None, Some(Secret::new(value))),
    }
}

/// The providers a configuration defines and its default models.
fn models(found: &mut Found, env: &Env, config: &Map<String, Value>) -> Models {
    let mut catalog = Models::default();
    for (name, entry) in entries(config, "provider", "providers") {
        let Some(entry) = entry.as_object() else { continue };
        let id = opencode_provider(name);
        let plain = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !plain {
            found.lossy(
                Kind::Models,
                format!("provider `{name}`: azazel cannot use that id"),
            );
            continue;
        }
        let what = format!("provider {name}");
        let options = object(entry, "options").or_else(|| object(entry, "settings"));
        let option = |key: &str| options.and_then(|options| text(options, key));
        let base_url = option("baseURL")
            .or_else(|| text(entry, "api"))
            .map(variables)
            .filter(|url| !url.is_empty());
        let package = text(entry, "npm").or_else(|| text(entry, "package"));
        let builtin = azazel_ai::providers::presets::is_builtin(&id);

        let mut key_env = entry
            .get("env")
            .and_then(Value::as_array)
            .and_then(|names| names.first())
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(value) = option("apiKey") {
            let (variable, key) = config_key(found, env, value);
            key_env = variable.or(key_env);
            if let Some(key) = key {
                found.keys.push(Key {
                    provider: id.clone(),
                    key,
                    origin: format!("opencode.json ({what})"),
                });
            }
        }

        let mut models = Vec::new();
        for (key, model) in object(entry, "models").into_iter().flatten() {
            let Some(model) = model.as_object() else { continue };
            let real = text(model, "id")
                .or_else(|| text(model, "modelID"))
                .unwrap_or(key);
            if real != key {
                catalog
                    .aliases
                    .insert(format!("{name}/{key}"), format!("{name}/{real}"));
            }
            models.push((real.to_string(), model_override(model)));
        }

        let api = package.and_then(api_of);
        if base_url.is_none() && !builtin {
            if package.is_some() || !models.is_empty() {
                found.lossy(
                    Kind::Models,
                    format!("{what}: it has no `baseURL`, so it is left out"),
                );
            }
            continue;
        }
        let api = match (api, package) {
            (Some(api), _) => Some(api),
            (None, _) if builtin => None,
            // OpenCode's own default.
            (None, None) => Some(WireApi::OpenAiChat),
            (None, Some(package)) => {
                found.lossy(
                    Kind::Models,
                    format!("{what}: azazel does not speak what `{package}` speaks; it is left out"),
                );
                continue;
            }
        };
        let mut settings = ProviderSettings {
            name: text(entry, "name").map(str::to_string),
            api,
            base_url,
            api_key_env: key_env,
            ..ProviderSettings::default()
        };
        let headers = options
            .and_then(|options| object(options, "headers"))
            .into_iter()
            .chain(object(entry, "headers"))
            .flatten();
        for (header, value) in headers {
            if let Some(value) = value.as_str() {
                settings.headers.insert(header.clone(), variables(value));
            }
        }
        // A built-in provider that only has a key needs no entry of its own.
        let changes = settings.base_url.is_some() || !settings.headers.is_empty() || !models.is_empty();
        catalog.providers.add_custom(&id);
        if changes {
            found.providers.push(Provider { id, settings, models });
        }
    }

    for (role, value) in [
        ("default", config.get("model")),
        (
            "smol",
            config.get("small_model").or_else(|| {
                config
                    .get("agents")
                    .and_then(|agents| agents.get("title"))
                    .and_then(|title| title.get("model"))
            }),
        ),
    ] {
        let Some(selector) = value.and_then(|value| catalog.selector(value)) else {
            continue;
        };
        let chain = catalog
            .providers
            .chain(found, &format!("the {role} model"), &[selector]);
        if !chain.is_empty() {
            found.roles.push(Role {
                name: role.to_string(),
                chain,
            });
        }
    }
    catalog
}

/// `auth.json` and the credential table that replaced it: keys travel, sign-ins are listed.
fn keys(found: &mut Found, data: &Path, databases: &[PathBuf]) {
    let mut credentials: Vec<(String, Value, &'static str)> = Vec::new();
    #[cfg(feature = "memory")]
    for database in databases {
        match db::credentials(database) {
            Ok(rows) => credentials.extend(rows.into_iter().map(|(p, v)| (p, v, "the database"))),
            Err(why) => found.problem(database, why),
        }
    }
    #[cfg(not(feature = "memory"))]
    let _ = databases;
    let file = data.join("auth.json");
    if file.is_file()
        && let Some(Value::Object(auth)) = read_json(found, &file)
    {
        credentials.extend(auth.into_iter().map(|(p, v)| (p, v, "auth.json")));
    }
    for (name, value, origin) in credentials {
        let provider = opencode_provider(name.trim_end_matches('/'));
        match value["type"].as_str() {
            Some("api" | "key") => {
                if let Some(key) = value["key"].as_str().filter(|key| !key.is_empty())
                    && !found.keys.iter().any(|known| known.provider == provider)
                {
                    found.keys.push(Key {
                        provider,
                        key: Secret::new(key),
                        origin: origin.to_string(),
                    });
                }
            }
            Some(_) => {
                if !found.logins.iter().any(|known| known.provider == provider) {
                    found.logins.push(Login { provider, who: None });
                }
            }
            None => {}
        }
    }
}

fn servers(found: &mut Found, config: &Map<String, Value>, scope: &Scope) {
    let Some(mcp) = object(config, "mcp") else { return };
    // The newer shape keeps them one level down.
    let table = match object(mcp, "servers").filter(|servers| !servers.contains_key("type")) {
        Some(servers) => servers,
        None => mcp,
    };
    for (name, server) in table {
        let Some(server) = server.as_object() else {
            continue;
        };
        let mut entry = Map::new();
        let strings = |map: &Map<String, Value>| -> Value {
            Value::Object(
                map.iter()
                    .filter_map(|(k, v)| Some((k.clone(), Value::String(variables(v.as_str()?)))))
                    .collect(),
            )
        };
        let command: Vec<String> = server
            .get("command")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(variables)
            .collect();
        if let Some((program, args)) = command.split_first() {
            entry.insert("command".into(), program.clone().into());
            entry.insert("args".into(), args.to_vec().into());
            if let Some(env) = object(server, "environment") {
                entry.insert("env".into(), strings(env));
            }
            if let Some(cwd) = text(server, "cwd") {
                entry.insert("cwd".into(), variables(cwd).into());
            }
        } else if let Some(url) = text(server, "url") {
            entry.insert("type".into(), "http".into());
            entry.insert("url".into(), variables(url).into());
            if let Some(headers) = object(server, "headers") {
                entry.insert("headers".into(), strings(headers));
            }
            if server.get("oauth").is_some_and(Value::is_object) {
                found.lossy(
                    Kind::Mcp,
                    format!("server {name}: its `oauth` settings are not carried over; sign in with azazel"),
                );
            }
        } else {
            // An entry that only switches a server of another file on or off.
            found.lossy(Kind::Mcp, format!("server {name}: it has no command and no url"));
            continue;
        }
        if server.get("enabled") == Some(&Value::Bool(false))
            || server.get("disabled") == Some(&Value::Bool(true))
        {
            entry.insert("enabled".into(), false.into());
        }
        if Value::Object(entry.clone()).to_string().contains("{file:") {
            found.lossy(Kind::Mcp, format!("server {name}: `{{file:…}}` is not filled in"));
        }
        let timeout = server
            .get("timeout")
            .and_then(|timeout| timeout.as_u64().or_else(|| timeout.get("execution")?.as_u64()))
            .filter(|ms| *ms > 0)
            .map(|ms| ms.div_ceil(1000));
        found.servers.push(Server {
            scope: scope.clone(),
            name: name.clone(),
            entry: Value::Object(entry),
            timeout,
        });
    }
}

/// The permission the configuration gives everything, when it gives one.
fn blanket(config: &Map<String, Value>) -> Option<&str> {
    if let Some(word) = config.get("permission").and_then(Value::as_str) {
        return Some(word);
    }
    if let Some(word) = object(config, "permission").and_then(|p| text(p, "*")) {
        return Some(word);
    }
    config
        .get("permissions")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .find(|rule| rule["action"] == "*" && rule["resource"] == "*")?["effect"]
        .as_str()
}

fn settings(found: &mut Found, config: &Map<String, Value>) {
    let mode = match blanket(config) {
        Some("allow") => "auto",
        Some("ask") => "manual",
        _ => return,
    };
    if let Some(value) = toml_of(&Value::String(mode.to_string())) {
        found.settings.push(Setting {
            key: vec!["permissions".to_string(), "mode".to_string()],
            value,
            from: "permission".to_string(),
        });
    }
}

fn leftovers(found: &mut Found, config: &Map<String, Value>) {
    let rules = match (config.get("permission"), config.get("permissions")) {
        (Some(Value::Object(map)), _) => map.keys().any(|key| key != "*"),
        (_, Some(Value::Array(list))) => list
            .iter()
            .any(|rule| rule["action"] != "*" || rule["resource"] != "*"),
        _ => false,
    };
    if rules {
        found.lossy(
            Kind::Settings,
            "permission rules are not carried over: add azazel's permission rules yourself",
        );
    }
    let others: Vec<&str> = [
        "theme",
        "keybinds",
        "plugin",
        "plugins",
        "formatter",
        "lsp",
        "disabled_providers",
        "enabled_providers",
        "compaction",
        "references",
    ]
    .into_iter()
    .filter(|key| config.contains_key(*key))
    .collect();
    if !others.is_empty() {
        found.lossy(Kind::Settings, format!("not carried over: {}", others.join(", ")));
    }
}

// ---------------------------------------------------------------- agents, commands, skills

/// Whether `name` stays inside the directory it is written to.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('\\')
        && !name.contains(':')
        && Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

/// The agents, commands and skills of one configuration directory and its configuration.
fn definitions(
    found: &mut Found,
    env: &Env,
    dir: &Path,
    config: &Map<String, Value>,
    scope: &Scope,
    catalog: &Models,
) {
    for name in ["skill", "skills"] {
        add_skills(found, &dir.join(name), scope);
    }
    let listed = match config.get("skills") {
        Some(Value::Array(list)) => Some(list),
        Some(Value::Object(skills)) => skills.get("paths").and_then(Value::as_array),
        _ => None,
    };
    for path in listed.into_iter().flatten().filter_map(Value::as_str) {
        // Only the user's own configuration may name directories elsewhere.
        match scope {
            Scope::Home if !path.contains("://") => {
                add_skills(found, &dir.join(expand(env, path)), scope);
            }
            _ => found.lossy(Kind::Skills, format!("skills from `{path}` are not brought over")),
        }
    }

    for name in ["command", "commands"] {
        let before = found.files.len();
        add_commands(found, &dir.join(name), scope, true, &catalog.providers);
        for item in &mut found.files[before..] {
            if matches!(&item.body, Body::Text(body) if body.contains("!`")) {
                item.notes
                    .push("!`command` is left as written: azazel does not run it".to_string());
            }
        }
    }
    for (name, command) in entries(config, "command", "commands") {
        let Some(command) = command.as_object() else {
            continue;
        };
        let Some(template) = text(command, "template") else {
            continue;
        };
        if !safe_name(name) {
            found.lossy(Kind::Commands, format!("command `{name}`: not a name for a file"));
            continue;
        }
        let mut notes = Vec::new();
        let mut meta = Map::new();
        if let Some(description) = text(command, "description") {
            meta.insert("description".into(), description.into());
        }
        if let Some(selector) = command.get("model").and_then(|model| catalog.selector(model)) {
            match catalog.providers.spec(&selector) {
                Ok(spec) => {
                    meta.insert("model".into(), spec.into());
                }
                Err(why) => notes.push(format!("model `{selector}` dropped: {why}")),
            }
        }
        if ["agent", "subtask", "subagent"]
            .iter()
            .any(|key| command.contains_key(*key))
        {
            notes.push("it no longer picks an agent".to_string());
        }
        let body = command_body(template, found.source, &mut notes);
        found.files.push(FileItem {
            kind: Kind::Commands,
            scope: scope.clone(),
            from: dir.join("opencode.json"),
            to: Path::new("commands").join(format!("{name}.md")),
            body: Body::Text(with_frontmatter(&meta, &body)),
            notes,
        });
    }

    for name in ["agent", "agents", "mode", "modes"] {
        let base = dir.join(name);
        for file in markdown_files(&base, true) {
            let Some(content) = read_text(found, &file) else {
                continue;
            };
            let Ok(relative) = file.strip_prefix(&base) else {
                continue;
            };
            let (meta, body) = match frontmatter::split(&content) {
                Some((yaml, body)) => match frontmatter::parse(yaml) {
                    Ok(meta) => (meta, body),
                    Err(why) => {
                        found.lossy(Kind::Agents, format!("{}: {why}", file.display()));
                        continue;
                    }
                },
                None => (Map::new(), content.as_str()),
            };
            let stem = relative.with_extension("").to_string_lossy().replace('\\', "/");
            let name = text(&meta, "name").unwrap_or(&stem).to_string();
            agent(found, scope, catalog, &name, &meta, body, &file);
        }
    }
    for (name, meta) in ["agent", "agents", "mode"]
        .into_iter()
        .filter_map(|key| object(config, key))
        .flatten()
    {
        if let Some(meta) = meta.as_object() {
            let body = text(meta, "prompt")
                .or_else(|| text(meta, "system"))
                .unwrap_or("");
            agent(
                found,
                scope,
                catalog,
                name,
                meta,
                body,
                &dir.join("opencode.json"),
            );
        }
    }
}

/// OpenCode's tools as azazel names them; its `edit` permission covers writing too.
fn denied_tools(name: &str) -> Vec<&str> {
    match name {
        "edit" => vec!["edit", "write", "patch"],
        "bash" | "shell" => vec!["shell"],
        "apply_patch" | "patch" => vec!["patch"],
        "task" | "subagent" => vec!["task"],
        "todowrite" | "todoread" => vec!["todo"],
        "webfetch" => vec!["web_fetch"],
        "websearch" => vec!["web_search"],
        "question" => vec!["ask_user"],
        other => vec![other],
    }
}

fn agent(
    found: &mut Found,
    scope: &Scope,
    catalog: &Models,
    name: &str,
    meta: &Map<String, Value>,
    body: &str,
    from: &Path,
) {
    const BUILT_IN: [&str; 7] = [
        "build",
        "plan",
        "general",
        "explore",
        "compaction",
        "title",
        "summary",
    ];
    if meta.get("disable") == Some(&Value::Bool(true)) || meta.get("disabled") == Some(&Value::Bool(true)) {
        return;
    }
    if BUILT_IN.contains(&name) {
        found.lossy(
            Kind::Agents,
            format!("agent {name}: changes to a built-in agent of OpenCode are not carried over"),
        );
        return;
    }
    if !safe_name(name) {
        found.lossy(Kind::Agents, format!("agent `{name}`: not a name for a file"));
        return;
    }
    if body.trim().is_empty() {
        found.lossy(Kind::Agents, format!("agent {name}: it has no prompt"));
        return;
    }
    let mut notes = Vec::new();
    let mut kept = Map::new();
    kept.insert("name".into(), name.into());
    let description = text(meta, "description").map_or_else(|| format!("The {name} agent"), str::to_string);
    kept.insert("description".into(), description.into());
    if let Some(value) = meta.get("model")
        && let Some(selector) = catalog.selector(value)
    {
        match catalog.providers.spec(&selector) {
            Ok(spec) => {
                kept.insert("model".into(), spec.into());
            }
            Err(why) => notes.push(format!("model `{selector}` dropped: {why}")),
        }
    }
    if let Some(steps) = meta.get("steps").or_else(|| meta.get("maxSteps")) {
        kept.insert("max-turns".into(), steps.clone());
    }
    let mut denied: Vec<String> = Vec::new();
    let mut unread = false;
    let mut deny = |tool: &str| {
        for ours in denied_tools(tool) {
            if !denied.iter().any(|known| known == ours) {
                denied.push(ours.to_string());
            }
        }
    };
    for (tool, on) in object(meta, "tools").into_iter().flatten() {
        match (on.as_bool(), tool.contains('*')) {
            (Some(false), false) => deny(tool),
            (Some(false), true) => unread = true,
            _ => {}
        }
    }
    for (tool, effect) in object(meta, "permission").into_iter().flatten() {
        match effect.as_str() {
            Some("deny") if !tool.contains('*') => deny(tool),
            Some("allow") => {}
            _ => unread = true,
        }
    }
    for rule in meta
        .get("permissions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match (
            rule["action"].as_str(),
            rule["effect"].as_str(),
            rule["resource"].as_str(),
        ) {
            (Some(tool), Some("deny"), Some("*")) if !tool.contains('*') => deny(tool),
            (_, Some("allow"), _) => {}
            _ => unread = true,
        }
    }
    if !denied.is_empty() {
        kept.insert("disallowed-tools".into(), denied.into());
    }
    if unread {
        notes.push("some of its permissions are not carried over".to_string());
    }
    if text(meta, "mode") == Some("primary") {
        notes.push("it was a primary agent; azazel runs it as a sub-agent".to_string());
    }
    let content = with_frontmatter(&kept, &format!("\n{}\n", body.trim()));
    if let Err(why) = azazel_core::agents::parse_def(from, &content, azazel_core::agents::DefSource::Home) {
        found.lossy(Kind::Agents, format!("agent {name}: azazel cannot use it: {why}"));
        return;
    }
    found.files.push(FileItem {
        kind: Kind::Agents,
        scope: scope.clone(),
        from: from.to_path_buf(),
        to: Path::new("agents").join(format!("{name}.md")),
        body: Body::Text(content),
        notes,
    });
}

/// The files `instructions` names.
fn instructions(found: &mut Found, env: &Env, base: &Path, config: &Map<String, Value>, scope: &Scope) {
    let mut used = HashSet::new();
    let listed = config.get("instructions").and_then(Value::as_array);
    for entry in listed.into_iter().flatten().filter_map(Value::as_str) {
        if entry.contains("://") || entry.contains(['*', '?', '[', '{']) {
            found.lossy(
                Kind::Rules,
                format!("instructions `{entry}`: patterns and addresses are not followed"),
            );
            continue;
        }
        let path = base.join(expand(env, entry));
        // A project may only name its own files.
        let outside = matches!(scope, Scope::Project(_))
            && !azazel_core::paths::canonical(&path).starts_with(azazel_core::paths::canonical(base));
        if !path.is_file() || outside {
            found.lossy(
                Kind::Rules,
                format!("instructions `{entry}`: no such file to bring"),
            );
            continue;
        }
        let file = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        if matches!(file.as_ref(), "AGENTS.md" | "CLAUDE.md") && matches!(scope, Scope::Project(_)) {
            continue;
        }
        let stem: String = path
            .file_stem()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default()
            .chars()
            .map(|c| match c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                true => c,
                false => '-',
            })
            .collect();
        let mut name = format!("opencode-{stem}.md");
        let mut n = 1;
        while !used.insert(name.clone()) {
            n += 1;
            name = format!("opencode-{stem}-{n}.md");
        }
        add_context_file(found, &path, scope, &name, env);
    }
}

// ---------------------------------------------------------------- chats

/// Sessions OpenCode named itself have no title worth keeping.
fn own_title(title: Option<&str>) -> Option<String> {
    title
        .filter(|title| !title.starts_with("New session - ") && !title.starts_with("Child session - "))
        .and_then(title_of)
}

fn chats(found: &mut Found, data: &Path, databases: &[PathBuf]) {
    #[cfg(feature = "memory")]
    if !databases.is_empty() {
        let mut seen = HashSet::new();
        for database in databases {
            match db::list(database) {
                Ok(listed) => found
                    .chats
                    .extend(listed.into_iter().filter(|chat| seen.insert(chat.id.clone()))),
                Err(why) => found.problem(database, why),
            }
        }
        return;
    }
    #[cfg(not(feature = "memory"))]
    if !databases.is_empty() {
        found.lossy(
            Kind::Chats,
            "the conversations in the database are not read: this build of azazel cannot open SQLite files",
        );
        return;
    }
    // Before the database, one file per session, message and part.
    files::list(found, data);
}

/// A conversation, with its sub-agents'.
pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    if reference.file.extension().is_some_and(|ext| ext == "json") {
        return files::read(reference);
    }
    #[cfg(feature = "memory")]
    return db::read(reference);
    #[cfg(not(feature = "memory"))]
    Err("this build of azazel cannot open SQLite files".to_string())
}

fn at(value: &Value) -> Option<jiff::Timestamp> {
    value
        .as_i64()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
}

fn image(url_or_data: &str, mime: Option<&str>) -> Option<Block> {
    let (mime, data) = match url_or_data.strip_prefix("data:") {
        Some(url) => url.split_once(";base64,")?,
        None => (mime?, url_or_data),
    };
    mime.starts_with("image/").then(|| Block::Image {
        mime: mime.to_string(),
        data: data.to_string(),
    })
}

fn thinking(text: &str) -> Block {
    Block::Thinking {
        text: text.to_string(),
        signature: None,
        redacted: false,
    }
}

fn usage(tokens: &Value, cost: &Value) -> Usage {
    let count = |value: &Value| value.as_u64().unwrap_or(0);
    Usage {
        input: count(&tokens["input"]),
        output: count(&tokens["output"]),
        cache_read: count(&tokens["cache"]["read"]),
        cache_write: count(&tokens["cache"]["write"]),
        reasoning: count(&tokens["reasoning"]),
        cost_usd: cost.as_f64(),
        ..Usage::default()
    }
}

fn spoken(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The messages of the older shape: what they are (`info`) and their parts.
#[derive(Default)]
struct Old {
    /// The first turn each message became, for a compaction that names the first one kept.
    starts: HashMap<String, usize>,
    /// The request for a compaction that the next reply answers, with where its tail starts.
    compacting: Option<Option<String>>,
    /// Files that were attached by a link rather than with their bytes.
    linked: usize,
}

impl Old {
    fn message(&mut self, chat: &mut Chat, id: &str, info: &Value, parts: &[Value]) {
        self.starts.insert(id.to_string(), chat.turns.len());
        let when = at(&info["time"]["created"]);
        let assistant = info["role"] == "assistant";
        let mut blocks = Vec::new();
        let mut results = Vec::new();
        for part in parts {
            match part["type"].as_str() {
                Some("text") if part["ignored"] != true => {
                    if let Some(text) = part["text"].as_str().filter(|t| !t.is_empty()) {
                        blocks.push(Block::text(text));
                    }
                }
                Some("reasoning") => {
                    if let Some(text) = part["text"].as_str().filter(|t| !t.is_empty()) {
                        blocks.push(thinking(text));
                    }
                }
                Some("file") => match part["url"].as_str().and_then(|url| image(url, None)) {
                    Some(block) => blocks.push(block),
                    None => self.linked += 1,
                },
                Some("compaction") => {
                    self.compacting = Some(part["tail_start_id"].as_str().map(str::to_string));
                }
                Some("tool") => {
                    let call = part["callID"].as_str().unwrap_or_default().to_string();
                    let Some(name) = part["tool"].as_str() else {
                        continue;
                    };
                    let state = &part["state"];
                    blocks.push(Block::ToolCall {
                        id: call.clone(),
                        name: name.to_string(),
                        input: state["input"].clone(),
                        signature: None,
                    });
                    let (content, is_error) = match state["status"].as_str() {
                        Some("completed") => {
                            let mut content = vec![Block::text(state["output"].as_str().unwrap_or(""))];
                            let attached = state["attachments"].as_array().into_iter().flatten();
                            content.extend(attached.filter_map(|file| image(file["url"].as_str()?, None)));
                            (content, false)
                        }
                        Some("error") => (vec![Block::text(state["error"].as_str().unwrap_or(""))], true),
                        _ => (vec![Block::text("interrupted before it finished")], true),
                    };
                    results.push(TurnKind::ToolResult {
                        call_id: call,
                        content,
                        is_error,
                    });
                }
                _ => {}
            }
        }
        if assistant && info["summary"] == true {
            let tail = self.compacting.take().flatten();
            let kept = tail.and_then(|id| self.starts.get(&id)).map_or(0, |start| {
                // The request for the summary is no turn, so what is kept ends here.
                chat.turns.len().saturating_sub(*start)
            });
            chat.turns.push(Turn {
                at: when,
                kind: TurnKind::Compaction {
                    summary: spoken(&blocks),
                    tokens_before: 0,
                    kept,
                },
            });
            return;
        }
        if blocks.is_empty() {
            return;
        }
        let kind = match assistant {
            true => TurnKind::Assistant {
                blocks,
                model: info["providerID"]
                    .as_str()
                    .zip(info["modelID"].as_str())
                    .map(|(provider, model)| (opencode_provider(provider), model.to_string())),
                api: None,
                usage: usage(&info["tokens"], &info["cost"]),
                failed: !info["error"].is_null(),
            },
            false => TurnKind::User(blocks),
        };
        chat.turns.push(Turn { at: when, kind });
        chat.turns
            .extend(results.into_iter().map(|kind| Turn { at: when, kind }));
    }

    fn finish(self, chat: &mut Chat) {
        if self.linked > 0 {
            chat.dropped
                .push(format!("{} attached files that were only linked", self.linked));
        }
    }
}

mod files {
    use super::*;

    /// The session files of both layouts: `storage/session/<project>/` and the older
    /// `project/<name>/storage/session/info/`.
    fn session_files(data: &Path) -> Vec<PathBuf> {
        let dirs = |dir: PathBuf| -> Vec<PathBuf> {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .collect()
        };
        let mut holders = dirs(data.join("storage").join("session"));
        holders.extend(
            dirs(data.join("project"))
                .into_iter()
                .map(|project| project.join("storage").join("session").join("info")),
        );
        let mut out: Vec<PathBuf> = holders
            .into_iter()
            .flat_map(dirs)
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        out.sort();
        out
    }

    fn json(path: &Path) -> Result<Value, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_json::from_str(&text).map_err(|e| format!("not valid JSON: {e}"))
    }

    /// `(id, message directory, part directory)` of a session file.
    fn layout(file: &Path) -> Option<(String, PathBuf, PathBuf)> {
        let id = file.file_stem()?.to_string_lossy().into_owned();
        let holder = file.parent()?;
        let base = holder.parent()?;
        Some(match holder.file_name()? == "info" {
            true => (
                id.clone(),
                base.join("message").join(&id),
                base.join("part").join(&id),
            ),
            false => {
                let storage = base.parent()?;
                (
                    id.clone(),
                    storage.join("message").join(&id),
                    storage.join("part"),
                )
            }
        })
    }

    /// The `.json` files of a directory, in the order of their names, which ids sort by.
    fn below(dir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        out.sort();
        out
    }

    pub(super) fn list(found: &mut Found, data: &Path) {
        for file in session_files(data) {
            let info = match json(&file) {
                Ok(info) => info,
                Err(why) => {
                    found.problem(&file, why);
                    continue;
                }
            };
            let Some((id, messages, _)) = layout(&file) else {
                continue;
            };
            if info["parentID"].is_string() || below(&messages).is_empty() {
                continue;
            }
            found.chats.push(ChatRef {
                cwd: info["directory"].as_str().map(PathBuf::from),
                title: own_title(info["title"].as_str()),
                file,
                id,
            });
        }
    }

    fn one(file: &Path, info: &Value) -> Chat {
        let mut chat = Chat {
            title: own_title(info["title"].as_str()),
            cwd: info["directory"].as_str().map(PathBuf::from),
            created: at(&info["time"]["created"]),
            ..Chat::default()
        };
        let Some((id, messages, parts)) = layout(file) else {
            return chat;
        };
        chat.id = id;
        let mut old = Old::default();
        let mut unread = 0usize;
        let reverted = info["revert"]["messageID"].as_str();
        for message in below(&messages) {
            let Some(id) = message.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            if reverted.is_some_and(|from| id.as_str() >= from) {
                break;
            }
            let Ok(info) = json(&message) else {
                unread += 1;
                continue;
            };
            let parts: Vec<Value> = below(&parts.join(&id))
                .iter()
                .filter_map(|part| json(part).map_err(|_| unread += 1).ok())
                .collect();
            old.message(&mut chat, &id, &info, &parts);
        }
        old.finish(&mut chat);
        if unread > 0 {
            chat.dropped
                .push(format!("{unread} files that are not valid JSON"));
        }
        chat
    }

    pub(super) fn read(reference: &ChatRef) -> Result<Chat, String> {
        let info = json(&reference.file)?;
        let mut chat = one(&reference.file, &info);
        // Children are found among the sessions beside this one.
        let mut siblings: Vec<(PathBuf, Value)> = reference
            .file
            .parent()
            .map(below)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|file| Some((file.clone(), json(&file).ok()?)))
            .collect();
        let mut parents = HashSet::from([reference.id.clone()]);
        while let Some(found) = siblings
            .iter()
            .position(|(_, info)| info["parentID"].as_str().is_some_and(|p| parents.contains(p)))
        {
            let (file, info) = siblings.remove(found);
            let agent = one(&file, &info);
            if parents.insert(agent.id.clone()) && !agent.turns.is_empty() {
                let name = info["title"].as_str().unwrap_or("subagent").to_string();
                chat.agents.push((name, agent));
            }
        }
        Ok(chat)
    }
}

#[cfg(feature = "memory")]
mod db {
    use rusqlite::Connection;

    use super::super::hermes::{column, columns, open_database};
    use super::*;

    struct Session {
        table: &'static str,
        parent: Option<String>,
        title: Option<String>,
        directory: Option<String>,
        revert: Option<String>,
        created: i64,
    }

    /// The sessions of both generations of tables; the newer one wins.
    fn sessions(conn: &Connection) -> rusqlite::Result<Vec<(String, Session)>> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for table in ["session_v2", "session"] {
            let have = columns(conn, table);
            if have.is_empty() {
                continue;
            }
            let mut statement = conn.prepare(&format!(
                "SELECT id, {}, {}, {}, {}, {} FROM {table} ORDER BY id",
                column(&have, "parent_id"),
                column(&have, "title"),
                column(&have, "directory"),
                column(&have, "revert"),
                column(&have, "time_created"),
            ))?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                if !seen.insert(id.clone()) {
                    continue;
                }
                out.push((
                    id,
                    Session {
                        table,
                        parent: row.get(1)?,
                        title: row.get(2)?,
                        directory: row.get(3)?,
                        revert: row.get(4)?,
                        created: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    },
                ));
            }
        }
        Ok(out)
    }

    /// The table that holds a session's messages.
    fn messages_of(conn: &Connection, id: &str, session: &Session) -> Option<&'static str> {
        let tables: &[&str] = match session.table {
            "session_v2" => &["session_message", "message"],
            _ => &["message"],
        };
        tables.iter().copied().find(|table| {
            conn.query_row(
                &format!("SELECT 1 FROM {table} WHERE session_id = ?1 LIMIT 1"),
                [id],
                |_| Ok(()),
            )
            .is_ok()
        })
    }

    /// The first thing the user said, for a session without a title.
    fn opening(conn: &Connection, id: &str, table: &str) -> Option<String> {
        let sql = match table {
            "session_message" => {
                "SELECT json_extract(data, '$.text') FROM session_message
                 WHERE session_id = ?1 AND type = 'user' ORDER BY seq LIMIT 1"
            }
            _ => {
                "SELECT json_extract(p.data, '$.text') FROM part p JOIN message m ON m.id = p.message_id
                 WHERE p.session_id = ?1 AND json_extract(m.data, '$.role') = 'user'
                 AND json_extract(p.data, '$.type') = 'text' ORDER BY p.message_id, p.id LIMIT 1"
            }
        };
        let text: String = conn.query_row(sql, [id], |row| row.get(0)).ok()?;
        title_of(&text)
    }

    pub(super) fn list(path: &Path) -> Result<Vec<ChatRef>, String> {
        let (conn, _copy) = open_database(path)?;
        let mut out = Vec::new();
        for (id, session) in sessions(&conn).map_err(|e| e.to_string())? {
            if session.parent.is_some() {
                continue;
            }
            let Some(table) = messages_of(&conn, &id, &session) else {
                continue;
            };
            out.push(ChatRef {
                file: path.to_path_buf(),
                cwd: session
                    .directory
                    .as_deref()
                    .filter(|dir| !dir.is_empty())
                    .map(PathBuf::from),
                title: own_title(session.title.as_deref()).or_else(|| opening(&conn, &id, table)),
                id,
            });
        }
        Ok(out)
    }

    /// `(provider, credential)` rows of the credential table.
    pub(super) fn credentials(path: &Path) -> Result<Vec<(String, Value)>, String> {
        let (conn, _copy) = open_database(path)?;
        let have = columns(&conn, "credential");
        if !have.contains("integration_id") || !have.contains("value") {
            return Ok(Vec::new());
        }
        let read = || -> rusqlite::Result<Vec<(String, Value)>> {
            let mut statement = conn.prepare(
                "SELECT integration_id, value FROM credential
                 WHERE integration_id IS NOT NULL ORDER BY integration_id",
            )?;
            let rows = statement.query_map([], |row| {
                let value: String = row.get(1)?;
                Ok((row.get(0)?, serde_json::from_str(&value).unwrap_or(Value::Null)))
            })?;
            rows.collect()
        };
        read().map_err(|e| e.to_string())
    }

    fn parsed(text: &str, unread: &mut usize) -> Value {
        serde_json::from_str(text).unwrap_or_else(|_| {
            *unread += 1;
            Value::Null
        })
    }

    /// The older tables: a message, and its parts.
    fn old_turns(conn: &Connection, id: &str, session: &Session, chat: &mut Chat) -> rusqlite::Result<usize> {
        let mut unread = 0;
        let mut parts: HashMap<String, Vec<Value>> = HashMap::new();
        let mut statement =
            conn.prepare("SELECT message_id, data FROM part WHERE session_id = ?1 ORDER BY id")?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let data: String = row.get(1)?;
            parts
                .entry(row.get(0)?)
                .or_default()
                .push(parsed(&data, &mut unread));
        }
        let reverted = session
            .revert
            .as_deref()
            .and_then(|revert| serde_json::from_str::<Value>(revert).ok())
            .and_then(|revert| revert["messageID"].as_str().map(str::to_string));
        let mut old = Old::default();
        let mut statement =
            conn.prepare("SELECT id, data FROM message WHERE session_id = ?1 ORDER BY time_created, id")?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let message: String = row.get(0)?;
            if reverted.as_ref().is_some_and(|from| message >= *from) {
                break;
            }
            let data: String = row.get(1)?;
            let info = parsed(&data, &mut unread);
            old.message(
                chat,
                &message,
                &info,
                parts.get(&message).map_or(&[], Vec::as_slice),
            );
        }
        old.finish(chat);
        Ok(unread)
    }

    /// One row of `session_message`, with the parts of a reply that have rows of their own.
    fn new_turn(chat: &mut Chat, kind: &str, data: &Value, parts: Vec<Value>) {
        let when = at(&data["time"]["created"]);
        let mut push = |kind: TurnKind| chat.turns.push(Turn { at: when, kind });
        let said = |key: &str| data[key].as_str().filter(|text| !text.is_empty());
        match kind {
            "user" => {
                let mut blocks: Vec<Block> = said("text").map(Block::text).into_iter().collect();
                let files = data["files"].as_array().into_iter().flatten();
                blocks.extend(files.filter_map(|file| image(file["data"].as_str()?, file["mime"].as_str())));
                if !blocks.is_empty() {
                    push(TurnKind::User(blocks));
                }
            }
            "synthetic" | "skill" => {
                if let Some(text) = said("text") {
                    push(TurnKind::User(vec![Block::text(text)]));
                }
            }
            "shell" => {
                if let Some(command) = said("command") {
                    let output = data["output"]["output"]
                        .as_str()
                        .or_else(|| data["output"].as_str())
                        .unwrap_or("");
                    push(TurnKind::User(vec![Block::text(format!(
                        "$ {command}\n{output}"
                    ))]));
                }
            }
            "compaction" => {
                if let Some(summary) = said("summary").filter(|_| data["status"] != "failed") {
                    push(TurnKind::Compaction {
                        summary: summary.to_string(),
                        tokens_before: 0,
                        kept: 0,
                    });
                }
            }
            "assistant" => {
                let inline = data["content"].as_array().cloned().unwrap_or_default();
                let mut blocks = Vec::new();
                let mut results = Vec::new();
                for item in parts.iter().chain(&inline) {
                    let text = item["text"].as_str().filter(|text| !text.is_empty());
                    match item["type"].as_str() {
                        Some("text") => blocks.extend(text.map(Block::text)),
                        Some("reasoning") => blocks.extend(text.map(thinking)),
                        Some("tool") => {
                            let id = item["id"].as_str().unwrap_or_default().to_string();
                            let state = &item["state"];
                            blocks.push(Block::ToolCall {
                                id: id.clone(),
                                name: item["name"].as_str().unwrap_or_default().to_string(),
                                input: match state["input"].as_str() {
                                    Some(text) => serde_json::from_str(text)
                                        .unwrap_or_else(|_| serde_json::json!({ "arguments": text })),
                                    None => state["input"].clone(),
                                },
                                signature: None,
                            });
                            let mut content: Vec<Block> = state["content"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|c| match c["type"].as_str() {
                                    Some("text") => c["text"].as_str().map(Block::text),
                                    _ => image(c["uri"].as_str()?, None),
                                })
                                .collect();
                            let status = state["status"].as_str();
                            if status != Some("completed") && content.is_empty() {
                                let why = state["error"]["message"]
                                    .as_str()
                                    .or_else(|| state["error"].as_str())
                                    .unwrap_or("interrupted before it finished");
                                content.push(Block::text(why));
                            }
                            results.push(TurnKind::ToolResult {
                                call_id: id,
                                content,
                                is_error: status != Some("completed"),
                            });
                        }
                        _ => {}
                    }
                }
                if blocks.is_empty() {
                    return;
                }
                push(TurnKind::Assistant {
                    blocks,
                    model: data["model"]["providerID"]
                        .as_str()
                        .zip(data["model"]["id"].as_str())
                        .map(|(provider, model)| (opencode_provider(provider), model.to_string())),
                    api: None,
                    usage: usage(&data["tokens"], &data["cost"]),
                    failed: !data["error"].is_null(),
                });
                for result in results {
                    push(result);
                }
            }
            // Switches of agent and model, notices of the system.
            _ => {}
        }
    }

    fn new_turns(conn: &Connection, id: &str, session: &Session, chat: &mut Chat) -> rusqlite::Result<usize> {
        let mut unread = 0;
        let mut parts: HashMap<String, Vec<Value>> = HashMap::new();
        if !columns(conn, "session_part").is_empty() {
            let mut statement = conn.prepare(
                "SELECT message_id, data FROM session_part WHERE session_id = ?1 ORDER BY message_id, ordinal",
            )?;
            let mut rows = statement.query([id])?;
            while let Some(row) = rows.next()? {
                let data: String = row.get(1)?;
                parts
                    .entry(row.get(0)?)
                    .or_default()
                    .push(parsed(&data, &mut unread));
            }
        }
        let reverted = session
            .revert
            .as_deref()
            .and_then(|revert| serde_json::from_str::<Value>(revert).ok())
            .and_then(|revert| revert["messageID"].as_str().map(str::to_string));
        let mut statement =
            conn.prepare("SELECT id, type, data FROM session_message WHERE session_id = ?1 ORDER BY seq")?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let message: String = row.get(0)?;
            if reverted.as_ref() == Some(&message) {
                break;
            }
            let kind: String = row.get(1)?;
            let data: String = row.get(2)?;
            let data = parsed(&data, &mut unread);
            new_turn(chat, &kind, &data, parts.remove(&message).unwrap_or_default());
        }
        Ok(unread)
    }

    fn one(conn: &Connection, id: &str, session: &Session) -> Result<Chat, String> {
        let mut chat = Chat {
            id: id.to_string(),
            title: own_title(session.title.as_deref()),
            cwd: session.directory.clone().map(PathBuf::from),
            created: jiff::Timestamp::from_millisecond(session.created)
                .ok()
                .filter(|_| session.created > 0),
            ..Chat::default()
        };
        let unread = match messages_of(conn, id, session) {
            Some("session_message") => new_turns(conn, id, session, &mut chat),
            Some(_) => old_turns(conn, id, session, &mut chat),
            None => Ok(0),
        }
        .map_err(|e| e.to_string())?;
        if unread > 0 {
            chat.dropped
                .push(format!("{unread} rows that are not valid JSON"));
        }
        Ok(chat)
    }

    pub(super) fn read(reference: &ChatRef) -> Result<Chat, String> {
        let (conn, _copy) = open_database(&reference.file)?;
        let mut all = sessions(&conn).map_err(|e| e.to_string())?;
        let at = all
            .iter()
            .position(|(id, _)| *id == reference.id)
            .ok_or("the session is gone")?;
        let (id, session) = all.remove(at);
        let mut chat = one(&conn, &id, &session)?;
        chat.title = reference.title.clone();
        let mut parents = HashSet::from([id]);
        while let Some(at) = all
            .iter()
            .position(|(_, s)| s.parent.as_ref().is_some_and(|p| parents.contains(p)))
        {
            let (id, session) = all.remove(at);
            parents.insert(id.clone());
            match one(&conn, &id, &session) {
                Ok(agent) if !agent.turns.is_empty() => {
                    let name = session.title.clone().unwrap_or_else(|| "subagent".to_string());
                    chat.agents.push((name, agent));
                }
                Ok(_) => {}
                Err(why) => chat
                    .dropped
                    .push(format!("a sub-agent's messages could not be read: {why}")),
            }
        }
        Ok(chat)
    }
}
