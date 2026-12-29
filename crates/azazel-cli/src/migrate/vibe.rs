//! Mistral Vibe: `~/.vibe` (`config.toml`, `.env`, skills, agents, sign-ins) and its sessions.
//! Sessions come in two layouts: the older `meta.json` with `messages.jsonl`, and the store
//! under `unified/`, whose history is a published snapshot with a journal of changes after it.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use azazel_ai::{Block, ModelOverride, ProviderSettings, WireApi};
use azazel_core::paths::canonical;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::convert::{
    Env, Providers, add_context_file, add_skills, env_lines, image_block, json_of, markdown_files, read_json,
    read_text, read_toml, time_of, title_of, tool_name, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Login, Provider, Role, Scope, Secret, Server,
    Source, Turn, TurnKind,
};
use super::pi;

/// Where Vibe keeps its data: `VIBE_HOME`, else `~/.vibe`.
pub fn root(env: &Env) -> PathBuf {
    env.dir("VIBE_HOME", ".vibe")
}

/// The folders the user told Vibe to trust, which is its list of projects.
pub fn known_dirs(env: &Env) -> Vec<PathBuf> {
    let root = root(env);
    let mut quiet = Found::new(Source::Vibe, &root);
    let file = root.join("trusted_folders.toml");
    let trusted = file
        .is_file()
        .then(|| read_toml(&mut quiet, &file))
        .flatten()
        .and_then(|table| table.get("trusted").cloned());
    let trusted = trusted.as_ref().and_then(toml::Value::as_array);
    trusted
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(PathBuf::from)
        .collect()
}

fn config_of(found: &mut Found, dir: &Path) -> Option<Value> {
    let file = dir.join("config.toml");
    if !file.is_file() {
        return None;
    }
    read_toml(found, &file).map(|table| json_of(&toml::Value::Table(table)))
}

fn tables<'a>(config: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    config[key].as_array().into_iter().flatten()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|s| !s.is_empty())
}

/// An id a provider can have in `provider/model`.
fn plain_id(name: &str) -> String {
    name.chars()
        .map(
            |c| match c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                true => c,
                false => '-',
            },
        )
        .collect()
}

const MISTRAL_URL: &str = "https://api.mistral.ai/v1";

/// What a model alias of the configuration stands for in azazel.
struct Models {
    known: Providers,
    aliases: HashMap<String, String>,
}

/// The providers and models of `config.toml`, and the keys of `.env`.
fn models(found: &mut Found, root: &Path, config: &Value) -> Models {
    let mut known = Providers::default();
    // Vibe's name of a provider to azazel's. Mistral is built into both.
    let mut ids: HashMap<String, String> = HashMap::from([("mistral".to_string(), "mistral".to_string())]);
    // The variable a provider's key is in, to the provider.
    let mut variables: HashMap<String, String> =
        HashMap::from([("MISTRAL_API_KEY".to_string(), "mistral".to_string())]);
    for entry in tables(config, "providers") {
        let Some(name) = text(entry, "name") else { continue };
        let what = format!("provider {name}");
        let builtin = name == "mistral"
            && text(entry, "api_base").is_none_or(|url| url.trim_end_matches('/') == MISTRAL_URL);
        let id = plain_id(name);
        let variable = text(entry, "api_key_env_var").map(|v| (v.to_string(), id.clone()));
        if builtin {
            variables.extend(variable);
            continue;
        }
        let api = match text(entry, "api_style").unwrap_or("openai") {
            "openai" | "reasoning" => Some(WireApi::OpenAiChat),
            "openai-responses" => Some(WireApi::OpenAiResponses),
            "anthropic" => Some(WireApi::AnthropicMessages),
            _ => None,
        };
        let (Some(api), Some(base_url)) = (api, text(entry, "api_base")) else {
            found.lossy(
                Kind::Models,
                format!("{what}: it needs an `api_base` and an `api_style` azazel speaks; it is left out"),
            );
            continue;
        };
        variables.extend(variable);
        let mut settings = ProviderSettings {
            api: Some(api),
            base_url: Some(base_url.to_string()),
            api_key_env: text(entry, "api_key_env_var").map(str::to_string),
            ..ProviderSettings::default()
        };
        for (header, value) in entry["extra_headers"].as_object().into_iter().flatten() {
            if let Some(value) = value.as_str() {
                settings.headers.insert(header.clone(), value.to_string());
            }
        }
        for (header, variable) in entry["env_http_headers"].as_object().into_iter().flatten() {
            if let Some(variable) = variable.as_str() {
                settings
                    .headers
                    .insert(header.clone(), format!("${{{variable}}}"));
            }
        }
        if entry.get("credential_command").is_some_and(|c| c != &json!([])) {
            found.lossy(
                Kind::Models,
                format!("{what}: `credential_command` has no equivalent"),
            );
        }
        known.add_custom(&id);
        ids.insert(name.to_string(), id.clone());
        found.providers.push(Provider {
            id,
            settings,
            models: Vec::new(),
        });
    }

    let mut aliases = HashMap::new();
    for entry in tables(config, "models") {
        let (Some(name), Some(provider)) = (text(entry, "name"), text(entry, "provider")) else {
            continue;
        };
        let Some(id) = ids.get(provider) else { continue };
        aliases.insert(
            text(entry, "alias").unwrap_or(name).to_string(),
            format!("{id}/{name}"),
        );
        if let Some(provider) = found.providers.iter_mut().find(|provider| &provider.id == id) {
            let settings = ModelOverride {
                context_window: entry["max_context_length"].as_u64().filter(|size| *size > 0),
                vision: entry["supports_images"].as_bool(),
                reasoning: text(entry, "thinking")
                    .is_some_and(|level| level != "off")
                    .then_some(true),
                ..ModelOverride::default()
            };
            provider.models.push((name.to_string(), settings));
        }
    }

    let file = root.join(".env");
    let env = file.is_file().then(|| read_text(found, &file)).flatten();
    let mut unused = Vec::new();
    for (variable, value) in env_lines(env.as_deref().unwrap_or_default()) {
        match variables.remove(&variable) {
            Some(provider) => found.keys.push(Key {
                provider,
                key: Secret::new(&value),
                origin: format!(".env ({variable})"),
            }),
            None => unused.push(variable),
        }
    }
    if !unused.is_empty() {
        found.lossy(
            Kind::Keys,
            format!(
                ".env: variables of no provider that is carried over are left there: {}",
                unused.join(", ")
            ),
        );
    }
    // Mistral was only assumed: a setup that names it expects a key somewhere.
    let named = |provider: &str| tables(config, "providers").any(|p| text(p, "name") == Some(provider));
    let mut elsewhere: Vec<String> = variables
        .into_iter()
        .filter(|(_, provider)| named(provider))
        .map(|(variable, _)| variable)
        .collect();
    elsewhere.sort();
    if !elsewhere.is_empty() {
        found.lossy(
            Kind::Keys,
            format!(
                "{} not in .env: a key kept in the system keyring is not read; sign in with `azazel login`",
                elsewhere.join(", ")
            ),
        );
    }
    Models { known, aliases }
}

fn default_model(found: &mut Found, config: &Value, models: &Models) {
    let Some(alias) = text(config, "active_model") else {
        return;
    };
    let Some(selector) = models.aliases.get(alias) else {
        found.lossy(
            Kind::Models,
            format!("active_model {alias}: config.toml does not say which model that is"),
        );
        return;
    };
    let chain = models
        .known
        .chain(found, "the default model", std::slice::from_ref(selector));
    if !chain.is_empty() {
        found.roles.push(Role {
            name: "default".to_string(),
            chain,
        });
    }
}

/// The `[[mcp_servers]]` of a `config.toml`.
fn servers(found: &mut Found, config: &Value, scope: &Scope) {
    for server in tables(config, "mcp_servers") {
        let Some(name) = text(server, "name") else {
            continue;
        };
        let mut entry = Map::new();
        for key in ["args", "env", "cwd", "url"] {
            if server.get(key).is_some_and(|v| !v.is_null()) {
                entry.insert(key.to_string(), server[key].clone());
            }
        }
        match &server["command"] {
            Value::String(command) => {
                // Vibe splits a command given as one line.
                let mut words = command.split_whitespace();
                if let Some(first) = words.next() {
                    entry.insert("command".to_string(), json!(first));
                    let mut args: Vec<Value> = words.map(|w| json!(w)).collect();
                    args.extend(server["args"].as_array().into_iter().flatten().cloned());
                    if !args.is_empty() {
                        entry.insert("args".to_string(), Value::Array(args));
                    }
                }
            }
            Value::Array(command) if !command.is_empty() => {
                entry.insert("command".to_string(), command[0].clone());
                let mut args = command[1..].to_vec();
                args.extend(server["args"].as_array().into_iter().flatten().cloned());
                if !args.is_empty() {
                    entry.insert("args".to_string(), Value::Array(args));
                }
            }
            _ => {}
        }
        // The static sign-in is a table of its own, or (older) keys of the server.
        let auth = match server["auth"].is_object() {
            true => &server["auth"],
            false => server,
        };
        let mut headers = auth["headers"].as_object().cloned().unwrap_or_default();
        if let Some(variable) = text(auth, "api_key_env") {
            let header = text(auth, "api_key_header").unwrap_or("Authorization");
            let format = text(auth, "api_key_format").unwrap_or("Bearer {token}");
            headers
                .entry(header.to_string())
                .or_insert_with(|| json!(format.replace("{token}", &format!("${{{variable}}}"))));
        }
        if !headers.is_empty() {
            entry.insert("headers".to_string(), Value::Object(headers));
        }
        if server["disabled"] == true {
            entry.insert("enabled".to_string(), json!(false));
        }
        if server["disabled_tools"].as_array().is_some_and(|t| !t.is_empty()) {
            entry.insert("excludeTools".to_string(), server["disabled_tools"].clone());
        }
        if server["auth"]["type"] == "oauth" {
            found.lossy(
                Kind::Mcp,
                format!(
                    "server {name}: its sign-in is not carried over; sign in with `azazel mcp login {name}`"
                ),
            );
        }
        let timeout = server["tool_timeout_sec"]
            .as_f64()
            .filter(|n| *n > 0.0)
            .map(|n| n.ceil() as u64);
        found.servers.push(Server {
            scope: scope.clone(),
            name: name.to_string(),
            entry: Value::Object(entry),
            timeout,
        });
    }
}

/// Whether a name from a file is one path component and nothing else.
fn plain_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none()
}

/// Vibe's tools, by their names now and before.
const TOOLS: [&str; 27] = [
    "read_file",
    "read",
    "write_file",
    "edit",
    "search_replace",
    "grep",
    "bash",
    "bash_output",
    "bash_stdin",
    "bash_sessions",
    "bash_log_file",
    "git_bash",
    "git_bash_output",
    "git_bash_stdin",
    "git_bash_sessions",
    "git_bash_log_file",
    "powershell",
    "powershell_output",
    "powershell_stdin",
    "powershell_sessions",
    "powershell_log_file",
    "ask_user_question",
    "skill",
    "task",
    "todo",
    "web_fetch",
    "web_search",
];

enum Access {
    All,
    Only(Vec<&'static str>),
    Without(Vec<&'static str>),
}

/// azazel's tools for what a pattern of `enabled_tools` or `disabled_tools` names: a `*` pattern or, after
/// `re:`, a regular expression, neither minding case. `None` when it names none of Vibe's own.
fn named(pattern: &str) -> Option<Vec<&'static str>> {
    let expression = match pattern.strip_prefix("re:") {
        Some(expression) => expression.to_string(),
        None => regex::escape(pattern)
            .replace("\\*", ".*")
            .replace("\\?", ".")
            .replace("\\[!", "[^")
            .replace("\\[", "[")
            .replace("\\]", "]"),
    };
    let expression = Regex::new(&format!("(?i)^(?:{expression})$")).ok()?;
    let tools: Vec<&str> = TOOLS
        .into_iter()
        .filter(|name| expression.is_match(name))
        .map(|name| tool_name(Source::Vibe, name).unwrap_or(name))
        .collect();
    (!tools.is_empty()).then_some(tools)
}

/// What an agent may use, never more than Vibe gave it; the error says why azazel cannot put
/// that into an agent file.
fn access(agent: &Value, servers: bool) -> Result<Access, String> {
    let patterns = |key: &str| -> Vec<&str> {
        tables(agent, key)
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty())
            .collect()
    };
    let all = |key: &str| -> Result<Vec<&'static str>, String> {
        let mut tools = Vec::new();
        for pattern in patterns(key) {
            tools.extend(
                named(pattern)
                    .ok_or_else(|| format!("`{key}` names `{pattern}`, which is no tool azazel can say"))?,
            );
        }
        Ok(tools)
    };
    let enabled = all("enabled_tools")?;
    let mut disabled = all("disabled_tools")?;
    // A pattern would also take the tools of MCP servers, which cannot be listed here.
    let wild = |pattern: &&str| pattern.starts_with("re:") || pattern.contains(['*', '?', '[']);
    if servers && enabled.is_empty() && patterns("disabled_tools").iter().any(wild) {
        return Err("a pattern of `disabled_tools` may also cover tools of MCP servers".to_string());
    }
    // A tool Vibe would ask for first, or never run.
    for (name, settings) in agent["tools"].as_object().into_iter().flatten() {
        if matches!(text(settings, "permission"), Some("ask" | "never")) {
            disabled
                .extend(named(name).ok_or_else(|| {
                    format!("`tools.{name}.permission` limits a tool azazel does not have")
                })?);
        }
    }
    // Which skills it may load cannot be said, so it loads none.
    if ["enabled_skills", "disabled_skills"]
        .iter()
        .any(|key| !patterns(key).is_empty())
    {
        disabled.push("skill");
    }
    // What else can do the same: a shell and `eval` can do what was taken away.
    let mut without: Vec<&'static str> = Vec::new();
    for &tool in &disabled {
        let also: &[&'static str] = match tool {
            "shell" => &["shell", "eval", "pty"],
            "edit" => &["edit", "patch", "eval"],
            "write" => &["write", "patch", "eval"],
            _ => &[],
        };
        for &tool in [tool].iter().chain(also) {
            if !without.contains(&tool) {
                without.push(tool);
            }
        }
    }
    if enabled.is_empty() {
        return Ok(match without.is_empty() {
            true => Access::All,
            false => Access::Without(without),
        });
    }
    let mut only: Vec<&'static str> = Vec::new();
    for tool in enabled {
        if !disabled.contains(&tool) && !only.contains(&tool) {
            only.push(tool);
        }
    }
    match only.is_empty() {
        true => Err("it may use no tool".to_string()),
        false => Ok(Access::Only(only)),
    }
}

/// `agents/<name>.toml`, whose prompt is `prompts/<system_prompt_id>.md`.
fn agents(
    found: &mut Found,
    dir: &Path,
    prompts: &[PathBuf],
    scope: &Scope,
    models: Option<&Models>,
    servers: bool,
) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    files.sort();
    for file in files {
        let Some(table) = read_toml(found, &file) else {
            continue;
        };
        let agent = json_of(&toml::Value::Table(table));
        let Some(name) = file.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let mut notes = Vec::new();
        let mut meta = Map::new();
        meta.insert("name".to_string(), json!(name));
        let description = text(&agent, "description").or_else(|| text(&agent, "display_name"));
        meta.insert("description".to_string(), json!(description.unwrap_or(name)));
        match access(&agent, servers) {
            Ok(Access::All) => {}
            Ok(Access::Only(tools)) => {
                meta.insert("tools".to_string(), json!(tools));
            }
            Ok(Access::Without(tools)) => {
                meta.insert("disallowed-tools".to_string(), json!(tools));
            }
            Err(why) => {
                found.lossy(Kind::Agents, format!("{}: {why}; it is left out", file.display()));
                continue;
            }
        }
        if let Some(alias) = text(&agent, "active_model") {
            match models.and_then(|m| m.aliases.get(alias)) {
                Some(selector) => {
                    meta.insert("model".to_string(), json!(selector));
                }
                None => notes.push(format!("model `{alias}` dropped")),
            }
        }
        let prompt = text(&agent, "system_prompt_id")
            .filter(|id| plain_name(id))
            .and_then(|id| {
                prompts
                    .iter()
                    .map(|dir| dir.join(format!("{id}.md")))
                    .find(|path| path.is_file())
            });
        let body = match prompt.and_then(|path| read_text(found, &path)) {
            Some(body) => body,
            None => {
                notes.push("it has no prompt file of its own: its description stands for it".to_string());
                format!("{}\n", description.unwrap_or(name))
            }
        };
        found.files.push(FileItem {
            kind: Kind::Agents,
            scope: scope.clone(),
            to: Path::new("agents").join(format!("{name}.md")),
            from: file.clone(),
            body: Body::Text(with_frontmatter(&meta, &body)),
            notes,
        });
    }
}

fn settings(found: &mut Found, root: &Path, config: &Value) {
    let automatic = config["bypass_tool_permissions"] == true
        || config["auto_approve"] == true
        || text(config, "default_approval_policy") == Some("auto-approve")
        || text(config, "default_agent") == Some("auto-approve");
    if automatic {
        pi::setting(
            found,
            "auto-approve",
            &json!(true),
            &["permissions", "mode"],
            Some(toml::Value::String("auto".to_string())),
        );
    }
    let unmapped: Vec<&str> = [
        "default_agent",
        "default_approval_policy",
        "theme",
        "enabled_tools",
        "disabled_tools",
        "tools",
        "skill_paths",
        "agent_paths",
        "tool_paths",
        "compaction_model",
        "system_prompt_id",
    ]
    .into_iter()
    .filter(|key| {
        config.get(*key).is_some_and(|value| match value {
            Value::Null => false,
            Value::Object(entries) => !entries.is_empty(),
            Value::Array(entries) => !entries.is_empty(),
            _ => true,
        })
    })
    .collect();
    if !unmapped.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("not carried over from config.toml: {}", unmapped.join(", ")),
        );
    }
    if root.join("hooks.toml").is_file() {
        found.lossy(
            Kind::Settings,
            "hooks.toml: hooks are not carried over; see azazel's hooks",
        );
    }
    if !markdown_files(&root.join("prompts"), false).is_empty() {
        found.lossy(
            Kind::Settings,
            "prompts/: only the prompts an agent uses are carried over, as that agent's",
        );
    }
}

/// What Vibe holds for `project` alone.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".vibe");
    // A project's `.vibe` is the user's own when the project is the home directory.
    if canonical(&ours) != canonical(&found.root) {
        let mut user = Found::new(Source::Vibe, &found.root);
        let user_config = config_of(&mut user, &found.root);
        let has_servers = |config: &Value| tables(config, "mcp_servers").next().is_some();
        let own_servers = user_config.as_ref().is_some_and(has_servers)
            || config_of(&mut user, &ours).as_ref().is_some_and(has_servers);
        let models = user_config.map(|config| models(&mut user, &found.root, &config));
        add_skills(found, &ours.join("skills"), &here);
        let prompts = [ours.join("prompts"), found.root.join("prompts")];
        agents(
            found,
            &ours.join("agents"),
            &prompts,
            &here,
            models.as_ref(),
            own_servers,
        );
        if let Some(config) = config_of(found, &ours) {
            servers(found, &config, &here);
            let others: Vec<&str> = config
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, _)| key.as_str())
                .filter(|key| *key != "mcp_servers")
                .collect();
            if !others.is_empty() {
                found.lossy(
                    Kind::Settings,
                    format!(
                        ".vibe/config.toml of this project: not carried over: {}",
                        others.join(", ")
                    ),
                );
            }
        }
    }
    let rules = project.join("AGENTS.md");
    if rules.is_file() {
        found.in_place.push(InPlace {
            kind: Kind::Rules,
            path: rules,
        });
    }
    let shared = project.join(".agents").join("skills");
    if shared.is_dir() && canonical(project) != canonical(&env.home) {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
}

/// Everything Vibe holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !root.is_dir() {
        return None;
    }
    let mut found = Found::new(Source::Vibe, &root);
    let home = Scope::Home;

    let config = config_of(&mut found, &root).unwrap_or_else(|| json!({}));
    let models = models(&mut found, &root, &config);
    default_model(&mut found, &config, &models);
    servers(&mut found, &config, &home);
    settings(&mut found, &root, &config);
    add_skills(&mut found, &root.join("skills"), &home);
    let shared = env.home.join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
    agents(
        &mut found,
        &root.join("agents"),
        &[root.join("prompts")],
        &home,
        Some(&models),
        tables(&config, "mcp_servers").next().is_some(),
    );
    add_context_file(&mut found, &root.join("AGENTS.md"), &home, "vibe-agents.md", env);
    // Only that they exist: the files hold tokens.
    if root.join("oidc_tokens.json").is_file() {
        found.logins.push(Login {
            provider: "mistral".to_string(),
            who: None,
        });
    }
    if root.join("mcp_oauth_tokens.json").is_file() {
        found.lossy(
            Kind::Mcp,
            "mcp_oauth_tokens.json: sign-ins of servers are not carried over; sign in with `azazel mcp login`",
        );
    }

    let logging = &config["session_logging"];
    let save_dir = text(logging, "save_dir")
        .map(|dir| match dir.strip_prefix("~/") {
            Some(rest) => env.home.join(rest),
            None => PathBuf::from(dir),
        })
        .unwrap_or_else(|| root.join("logs").join("session"));
    let prefix = text(logging, "session_prefix").unwrap_or("session");
    found.chats = sessions(&mut found, &save_dir, prefix);
    super::scan_project(env, project, &mut found);
    Some(found)
}

// ---------------------------------------------------------------- the unified store

/// The most a stored chunk may unpack to.
const MAX_CHUNK: u64 = 256 * 1024 * 1024;

/// `base` with a relative path from a file below it; `None` when it would leave `base`.
fn below(base: &Path, relative: &str) -> Option<PathBuf> {
    let relative = Path::new(relative);
    let plain = relative.components().all(|c| matches!(c, Component::Normal(_)));
    (plain && relative.components().next().is_some()).then(|| base.join(relative))
}

fn document(path: &Path) -> Result<Value, String> {
    let body = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&body).map_err(|e| format!("{}: not valid JSON: {e}", path.display()))
}

/// The complete lines of a journal from byte `from` on, and how many of them are not JSON. A
/// last line without its end was never committed.
fn records(path: &Path, from: u64) -> Result<(Vec<Value>, usize), String> {
    let why = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(why(e)),
    };
    file.seek(SeekFrom::Start(from)).map_err(why)?;
    let mut reader = BufReader::new(file);
    let (mut out, mut broken) = (Vec::new(), 0);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).map_err(why)?;
        if read == 0 || !line.ends_with(b"\n") {
            return Ok((out, broken));
        }
        match serde_json::from_slice(&line) {
            Ok(record) => out.push(record),
            Err(_) if line.trim_ascii().is_empty() => {}
            Err(_) => broken += 1,
        }
    }
}

/// The newest checkpoint of a log and the byte after it, found from the end: what stands
/// before it is not read.
fn newest_checkpoint(path: &Path) -> std::io::Result<Option<(u64, Value)>> {
    let checkpoint = |line: &[u8]| {
        let may_be = line.windows(12).any(|window| window == b"\"checkpoint\"");
        let record: Value = may_be.then(|| serde_json::from_slice(line).ok()).flatten()?;
        (record["type"] == "checkpoint").then_some(record)
    };
    let mut file = std::fs::File::open(path)?;
    let mut start = file.metadata()?.len();
    let mut tail: Vec<u8> = Vec::new();
    let mut block = 64 * 1024;
    loop {
        let step = start.min(block);
        start -= step;
        let mut head = vec![0; step as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut head)?;
        head.append(&mut tail);
        tail = head;
        while let Some(end) = tail.iter().rposition(|byte| *byte == b'\n') {
            let before = tail[..end].iter().rposition(|byte| *byte == b'\n');
            // The line may begin in what is not read yet.
            let Some(begin) = before.map(|at| at + 1).or((start == 0).then_some(0)) else {
                break;
            };
            if let Some(record) = checkpoint(&tail[begin..end]) {
                return Ok(Some((start + end as u64 + 1, record)));
            }
            tail.truncate(begin);
        }
        if start == 0 {
            return Ok(None);
        }
        block *= 2;
    }
}

/// Whether a file of `logs/` is a log: `<first sequence>-<id>.jsonl`.
fn log_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let parts = name.strip_suffix(".jsonl").and_then(|name| name.split_once('-'));
    parts.is_some_and(|(first, id)| {
        first.len() == 16
            && first.bytes().all(|b| b.is_ascii_digit())
            && id.len() == 32
            && id.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// A session of the unified store: where its published documents are, and the journal after them.
struct Store {
    dir: PathBuf,
    /// The directory the paths of the document descriptors start from.
    documents: PathBuf,
    /// `checkpoint`, `runtime_state` and `projection_state`: `{path, chunks}`.
    manifest: Value,
    /// The file of the changes since, and the byte they begin at.
    journal: Option<(PathBuf, u64)>,
}

impl Store {
    /// Follows `CURRENT`: to a generation and its journal, or to the newest log and its
    /// newest checkpoint. A log stands for itself, as in Vibe: the logs it was forked or
    /// continued from are not needed, and one without a checkpoint is damaged.
    fn open(dir: &Path) -> Result<Store, String> {
        let current = document(&dir.join("CURRENT"))?;
        let damaged = || format!("{}: the session store is damaged", dir.display());
        if current["layout"] == "log" {
            let log = std::fs::read_dir(dir.join("logs"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| log_name(path))
                .max()
                .ok_or_else(damaged)?;
            let (after, mut record) = newest_checkpoint(&log)
                .map_err(|e| format!("{}: {e}", log.display()))?
                .ok_or_else(|| format!("{}: the session log has no checkpoint", log.display()))?;
            return Ok(Store {
                dir: dir.to_path_buf(),
                documents: dir.join("documents"),
                manifest: record["payload"].take(),
                journal: Some((log, after)),
            });
        }
        let generations = dir.join("generations");
        let generation = current["generation"].to_string().trim_matches('"').to_string();
        let generation = below(&generations, &generation).ok_or_else(damaged)?;
        let manifest = document(&generation.join("manifest.json"))?;
        let journal = manifest["recovery_journal_segment"]["path"]
            .as_str()
            .and_then(|path| below(dir, path))
            .map(|path| (path, 0));
        Ok(Store {
            dir: dir.to_path_buf(),
            documents: generation,
            manifest,
            journal,
        })
    }

    /// One of the published documents, without what it keeps in chunks.
    fn envelope(&self, which: &str) -> Result<Value, String> {
        let path = self.manifest[which]["path"]
            .as_str()
            .and_then(|path| below(&self.documents, path))
            .ok_or_else(|| format!("{}: no `{which}` document", self.dir.display()))?;
        document(&path)
    }

    /// The list a document keeps in chunks; empty when it keeps it in the document.
    fn chunked(&self, which: &str) -> Result<Vec<Value>, String> {
        let mut items = Vec::new();
        for digest in self.manifest[which]["chunks"].as_array().into_iter().flatten() {
            let digest = digest
                .as_str()
                .filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_hexdigit()))
                .ok_or_else(|| format!("{}: a chunk has no usable name", self.dir.display()))?;
            let plain = self.dir.join("chunks").join(format!("{digest}.json"));
            let chunk = if plain.is_file() {
                document(&plain)?
            } else {
                let packed = plain.with_extension("json.gz");
                let file = std::fs::File::open(&packed).map_err(|e| format!("{}: {e}", packed.display()))?;
                let mut body = Vec::new();
                flate2::read::GzDecoder::new(file)
                    .take(MAX_CHUNK)
                    .read_to_end(&mut body)
                    .map_err(|e| format!("{}: {e}", packed.display()))?;
                serde_json::from_slice(&body)
                    .map_err(|e| format!("{}: not valid JSON: {e}", packed.display()))?
            };
            match chunk {
                Value::Array(mut chunk) => items.append(&mut chunk),
                _ => return Err(format!("{}: a chunk is not a list", self.dir.display())),
            }
        }
        Ok(items)
    }

    /// The history a user sees: the published one, with the journal's changes applied. Also
    /// how many lines of the journal cannot be read.
    fn history(&self) -> Result<(Vec<Value>, usize), String> {
        let projection = self.envelope("projection_state")?;
        let mut entries = self.chunked("projection_state")?;
        if entries.is_empty() {
            entries = entries_of(&projection["snapshot"]);
        }
        let (journal, broken) = match &self.journal {
            Some((path, from)) => records(path, *from)?,
            None => (Vec::new(), 0),
        };
        for record in &journal {
            let payload = &record["payload"];
            match record["type"].as_str() {
                Some("projection_advanced") => entries = entries_of(&payload["snapshot"]),
                Some("projection_delta") => {
                    for op in payload["delta"].as_array().into_iter().flatten() {
                        let at = || entries.iter().position(|entry| entry["id"] == op["id"]);
                        match op["op"].as_str() {
                            Some("append_entry") => entries.push(op["entry"].clone()),
                            Some("replace_entry") => {
                                if let Some(at) = at() {
                                    entries[at] = op["entry"].clone();
                                }
                            }
                            Some("remove_entry") => {
                                if let Some(at) = at() {
                                    entries.remove(at);
                                }
                            }
                            Some("set_history_entries") => {
                                entries = op["entries"].as_array().cloned().unwrap_or_default();
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        Ok((entries, broken))
    }

    /// The newest compaction summary the model's context holds.
    fn summary(&self) -> Option<String> {
        let checkpoint = self.envelope("checkpoint").ok()?;
        let mut messages = self.chunked("checkpoint").ok()?;
        if messages.is_empty() {
            messages = checkpoint["context"]["messages"].as_array().cloned()?;
        }
        messages.iter().rev().find_map(|stored| {
            let text = stored["message"]["content"]
                .as_array()?
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let (_, rest) = text.split_once("<compaction_summary>")?;
            let (summary, _) = rest.split_once("</compaction_summary>")?;
            Some(summary.trim().to_string())
        })
    }
}

fn entries_of(snapshot: &Value) -> Vec<Value> {
    snapshot["history"]["entries"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

// ---------------------------------------------------------------- sessions

fn directories(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    paths.sort();
    paths
}

/// The sessions of `save_dir`. Listing reads what describes a session, not its history.
fn sessions(found: &mut Found, save_dir: &Path, prefix: &str) -> Vec<ChatRef> {
    let mut quiet = Found::new(Source::Vibe, &found.root);
    let mut meta_of = |dir: &Path| {
        let file = dir.join("meta.json");
        file.is_file()
            .then(|| read_json(&mut quiet, &file))
            .flatten()
            .unwrap_or(Value::Null)
    };
    let cwd_of = |meta: &Value| text(&meta["environment"], "working_directory").map(PathBuf::from);
    let mut chats = Vec::new();
    // Ids the unified store holds already, its own and the ones it was imported from.
    let mut held = HashSet::new();
    for dir in directories(&save_dir.join("unified")) {
        if !dir.join("CURRENT").is_file() {
            continue;
        }
        let id = super::convert::file_name(&dir);
        let described = Store::open(&dir).and_then(|store| {
            let runtime = store.envelope("runtime_state")?;
            Ok((store, runtime))
        });
        let (store, runtime) = match described {
            Ok(described) => described,
            Err(why) => {
                found.problem(&dir, why);
                continue;
            }
        };
        let session = &runtime["session_metadata"];
        // A sub-agent's session is read with the session that started it. A fork carries the
        // root of the session it came from too, and is a chat of its own.
        if runtime["identity"]["kind"] == "subagent" || text(session, "subagent_spawn_key").is_some() {
            continue;
        }
        held.insert(id.clone());
        if let Some(from) = text(&session["external_import"], "session_id") {
            held.insert(from.to_string());
        }
        let meta = meta_of(&dir);
        let title = text(&meta, "title").and_then(title_of).or_else(|| {
            let projection = store.envelope("projection_state").ok()?;
            let session = &projection["snapshot"]["session"];
            text(session, "title")
                .or_else(|| text(session, "preview"))
                .and_then(title_of)
        });
        chats.push(ChatRef {
            cwd: text(session, "cwd").map(PathBuf::from).or_else(|| cwd_of(&meta)),
            file: dir.join("CURRENT"),
            id,
            title,
        });
    }
    let prefix = format!("{prefix}_");
    for dir in directories(save_dir) {
        let file = dir.join("messages.jsonl");
        if !super::convert::file_name(&dir).starts_with(&prefix) || !file.is_file() {
            continue;
        }
        let meta = meta_of(&dir);
        let Some(id) = text(&meta, "session_id") else {
            found.problem(
                &dir.join("meta.json"),
                "missing, not valid JSON, or without `session_id`".to_string(),
            );
            continue;
        };
        if held.contains(id) {
            continue;
        }
        let title = text(&meta, "title")
            .and_then(title_of)
            .or_else(|| first_prompt(&file));
        chats.push(ChatRef {
            cwd: cwd_of(&meta),
            file,
            id: id.to_string(),
            title,
        });
    }
    chats
}

fn first_prompt(file: &Path) -> Option<String> {
    let reader = BufReader::new(std::fs::File::open(file).ok()?);
    reader.lines().map_while(Result::ok).find_map(|line| {
        let message: Value = serde_json::from_str(&line).ok()?;
        let said = message["role"] == "user" && message["injected"] != true;
        said.then(|| message["content"].as_str().and_then(title_of))
            .flatten()
    })
}

fn image(attachment: &Value) -> Block {
    let mime = attachment["mimeType"]
        .as_str()
        .or_else(|| attachment["mime_type"].as_str())
        .unwrap_or("image/png");
    let source = match attachment["source"].is_object() {
        true => &attachment["source"],
        false => attachment,
    };
    match (source["data"].as_str(), source["path"].as_str()) {
        (Some(data), _) => image_block(&format!("data:{mime};base64,{data}")),
        // A file named by a session file is not read.
        (None, path) => Block::text(format!("[image: {}]", path.unwrap_or("not stored"))),
    }
}

fn assistant(blocks: Vec<Block>, at: Option<jiff::Timestamp>) -> Turn {
    Turn {
        at,
        kind: TurnKind::Assistant {
            blocks,
            model: None,
            api: None,
            usage: Default::default(),
            failed: false,
        },
    }
}

/// The arguments of a call, from the JSON text the model wrote.
fn arguments(text: &str) -> Value {
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({ "arguments": text }))
}

/// A conversation of the older layout: `messages.jsonl`.
fn read_messages(file: &Path, chat: &mut Chat) -> Result<(), String> {
    let reader = std::fs::File::open(file)
        .map(BufReader::new)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let mut broken = 0;
    for line in reader.lines() {
        let line = line.map_err(|e| format!("{}: {e}", file.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            broken += 1;
            continue;
        };
        let content = message["content"].as_str().unwrap_or_default();
        if message["context_boundary"] == "compaction" {
            chat.turns.push(Turn {
                at: None,
                kind: TurnKind::Compaction {
                    summary: content.to_string(),
                    tokens_before: 0,
                    kept: 0,
                },
            });
            continue;
        }
        let mut blocks = Vec::new();
        if let Some(thought) = text(&message, "reasoning_content") {
            blocks.push(Block::Thinking {
                text: thought.to_string(),
                signature: None,
                redacted: false,
            });
        }
        if !content.is_empty() {
            blocks.push(Block::text(content));
        }
        blocks.extend(tables(&message, "images").map(image));
        match message["role"].as_str() {
            Some("user") if message["injected"] != true && !blocks.is_empty() => {
                chat.turns.push(Turn {
                    at: None,
                    kind: TurnKind::User(blocks),
                });
            }
            Some("assistant") => {
                for call in tables(&message, "tool_calls") {
                    let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str())
                    else {
                        continue;
                    };
                    blocks.push(Block::ToolCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        input: arguments(call["function"]["arguments"].as_str().unwrap_or("{}")),
                        signature: None,
                    });
                }
                if !blocks.is_empty() {
                    chat.turns.push(assistant(blocks, None));
                }
            }
            Some("tool") => {
                let Some(id) = message["tool_call_id"].as_str() else {
                    continue;
                };
                chat.turns.push(Turn {
                    at: None,
                    kind: TurnKind::ToolResult {
                        call_id: id.to_string(),
                        is_error: content.starts_with("<tool_error>"),
                        content: blocks,
                    },
                });
            }
            _ => {}
        }
    }
    if broken > 0 {
        chat.dropped.push(format!("{broken} lines that are not JSON"));
    }
    Ok(())
}

/// The store writes an effect's input with camel-case keys; Vibe's tools take snake case.
fn snake_keys(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| {
                    let mut snake = String::new();
                    for c in key.chars() {
                        if c.is_ascii_uppercase() {
                            snake.push('_');
                        }
                        snake.push(c.to_ascii_lowercase());
                    }
                    (snake, snake_keys(value))
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(snake_keys).collect()),
        other => other.clone(),
    }
}

/// The call and the result a tool's entry stands for.
fn effect(entry: &Value) -> (Block, Turn) {
    let detail = &entry["detail"];
    let id = text(entry, "toolCallId")
        .or_else(|| text(entry, "id"))
        .unwrap_or_default()
        .to_string();
    let name = text(detail, "toolName")
        .or_else(|| text(entry, "title"))
        .unwrap_or("tool");
    let name = match name {
        "agents.spawn" => "task",
        name => name.strip_prefix("file_system.").unwrap_or(name),
    };
    // The arguments of a tool azazel has no shape for are the model's own.
    let input = match detail["kind"].as_str() {
        Some("tool" | "process" | "subagent") => detail["input"].clone(),
        _ => snake_keys(&detail["input"]),
    };
    let state = &entry["state"];
    let status = state["status"].as_str().unwrap_or_default();
    let output = text(state, "outputText")
        .map(str::to_string)
        .or_else(|| text(&state["error"], "message").map(str::to_string))
        .or_else(|| text(state, "reason").map(str::to_string))
        .or_else(|| match &state["output"] {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        })
        .unwrap_or_default();
    let at = time_of(entry.get("updatedAt"));
    let call = Block::ToolCall {
        id: id.clone(),
        name: name.to_string(),
        input: if input.is_object() { input } else { json!({}) },
        signature: None,
    };
    let result = Turn {
        at,
        kind: TurnKind::ToolResult {
            call_id: id,
            content: vec![Block::text(output)],
            is_error: matches!(status, "failed" | "cancelled" | "skipped"),
        },
    };
    (call, result)
}

/// A conversation of the unified store. The ids of the sub-agents it started are added to
/// `children`.
fn read_history(store: &Store, chat: &mut Chat, children: &mut Vec<String>) -> Result<(), String> {
    let (entries, broken) = store.history()?;
    if broken > 0 {
        chat.dropped
            .push(format!("{broken} lines of the journal that are not JSON"));
    }
    let mut summary = store.summary();
    let last_compaction = entries
        .iter()
        .rposition(|entry| entry["type"] == "checkpoint" && entry["kind"] == "compaction");
    // The reply being put together, and the results of its calls.
    let mut said: Vec<Block> = Vec::new();
    let mut said_at = None;
    let mut results: Vec<Turn> = Vec::new();
    let flush = |chat: &mut Chat, said: &mut Vec<Block>, results: &mut Vec<Turn>, at| {
        if !said.is_empty() {
            chat.turns.push(assistant(std::mem::take(said), at));
        }
        chat.turns.append(results);
    };
    let mut discarded = 0;
    for (index, entry) in entries.iter().enumerate() {
        let at = time_of(entry.get("createdAt"));
        chat.created = chat.created.or(at);
        let kind = entry["type"].as_str().unwrap_or_default();
        if entry["outcome"]["type"] == "discarded" {
            discarded += 1;
            continue;
        }
        let from_assistant = kind == "reasoning" || (kind == "message" && entry["role"] == "assistant");
        // Text after a call is the next reply.
        if from_assistant && !results.is_empty() {
            flush(chat, &mut said, &mut results, said_at.take());
        }
        match kind {
            "reasoning" => {
                if let Some(thought) = text(entry, "text") {
                    said_at = said_at.or(at);
                    said.push(Block::Thinking {
                        text: thought.to_string(),
                        signature: None,
                        redacted: false,
                    });
                }
            }
            "message" => {
                let blocks: Vec<Block> = tables(entry, "content")
                    .filter_map(|block| match block["type"].as_str()? {
                        "text" => text(block, "text").map(Block::text),
                        "image" => Some(image(&block["attachment"])),
                        _ => None,
                    })
                    .collect();
                if entry["role"] == "assistant" {
                    said_at = said_at.or(at);
                    said.extend(blocks);
                } else if entry["role"] == "user" && entry["source"] != "harness" && !blocks.is_empty() {
                    flush(chat, &mut said, &mut results, said_at.take());
                    chat.turns.push(Turn {
                        at,
                        kind: TurnKind::User(blocks),
                    });
                }
            }
            "effect" => {
                said_at = said_at.or(at);
                let (call, result) = effect(entry);
                said.push(call);
                results.push(result);
                if let Some(child) = text(&entry["detail"], "childSessionId") {
                    children.push(child.to_string());
                }
            }
            "checkpoint" if entry["kind"] == "compaction" => {
                flush(chat, &mut said, &mut results, said_at.take());
                // The store keeps the newest summary only.
                let summary = (Some(index) == last_compaction)
                    .then(|| summary.take())
                    .flatten()
                    .unwrap_or_else(|| "The conversation was compacted here.".to_string());
                chat.turns.push(Turn {
                    at,
                    kind: TurnKind::Compaction {
                        summary,
                        tokens_before: 0,
                        kept: 0,
                    },
                });
            }
            _ => {}
        }
    }
    flush(chat, &mut said, &mut results, said_at.take());
    if discarded > 0 {
        chat.dropped.push(format!("{discarded} replies Vibe discarded"));
    }
    Ok(())
}

/// Reads a session, and the conversations of its sub-agents.
pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    let mut chat = Chat {
        id: reference.id.clone(),
        cwd: reference.cwd.clone(),
        title: reference.title.clone(),
        ..Chat::default()
    };
    let dir = reference.file.parent().unwrap_or(Path::new(""));
    let child = |id: &str| Chat {
        id: id.to_string(),
        cwd: reference.cwd.clone(),
        ..Chat::default()
    };
    let lost = |chat: &mut Chat, name: &str| {
        chat.dropped
            .push(format!("sub-agent {name}, whose conversation cannot be read"));
    };
    if reference.file.file_name().is_some_and(|name| name == "CURRENT") {
        let mut children = Vec::new();
        read_history(&Store::open(dir)?, &mut chat, &mut children)?;
        let mut seen = HashSet::new();
        for id in children {
            if !seen.insert(id.clone()) {
                continue;
            }
            let mut inner = child(&id);
            let read = dir
                .parent()
                .filter(|_| plain_name(&id))
                .ok_or_else(String::new)
                .and_then(|unified| Store::open(&unified.join(&id)))
                .and_then(|store| read_history(&store, &mut inner, &mut Vec::new()));
            match read {
                Ok(()) => chat.agents.push((id, inner)),
                // Vibe deletes the store of a sub-agent it has closed.
                Err(_) => lost(&mut chat, &id),
            }
        }
        return Ok(chat);
    }
    let mut quiet = Found::new(Source::Vibe, dir);
    let meta = read_json(&mut quiet, &dir.join("meta.json")).unwrap_or(Value::Null);
    chat.created = time_of(meta.get("start_time"));
    read_messages(&reference.file, &mut chat)?;
    for link in tables(&meta, "child_sessions") {
        let Some(id) = text(link, "session_id") else {
            continue;
        };
        let mut inner = child(id);
        let file = text(link, "relative_path")
            .and_then(|path| below(dir, path))
            .map(|path| path.join("messages.jsonl"));
        match file.map(|file| read_messages(&file, &mut inner)) {
            Some(Ok(())) => chat.agents.push((id.to_string(), inner)),
            _ => lost(&mut chat, id),
        }
    }
    Ok(chat)
}
