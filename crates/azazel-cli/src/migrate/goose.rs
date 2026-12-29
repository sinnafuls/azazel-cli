//! Goose: `config.yaml`, `secrets.yaml` and `custom_providers/` in its configuration directory,
//! hints, skills, agents, recipes and memories, and the sessions database (or, from before it,
//! one JSONL file a session).

use std::path::{Path, PathBuf};

use azazel_ai::providers::presets;
use azazel_ai::{Block, ModelOverride, ProviderSettings, Usage, WireApi};
use serde_json::{Map, Value};

use super::convert::{
    Env, add_agents, add_context_file, add_skills, provider_id, provider_of_variable, read_json, read_text,
    read_yaml, time_of, title_of, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Login, MemoryItem, Provider, Role, Scope,
    Secret, Server, Setting, Source, Turn, TurnKind,
};

/// `GOOSE_PATH_ROOT`, which Goose ignores unless it is absolute.
fn path_root(env: &Env) -> Option<PathBuf> {
    env.var("GOOSE_PATH_ROOT")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Where the configuration or data directory is without `GOOSE_PATH_ROOT`:
/// `%APPDATA%\Block\goose` on Windows and the XDG directories elsewhere, macOS included.
fn default_dir(env: &Env, which: &str) -> PathBuf {
    if cfg!(windows) {
        return env
            .var("APPDATA")
            .map_or_else(|| env.home.join("AppData").join("Roaming"), PathBuf::from)
            .join("Block")
            .join("goose")
            .join(which);
    }
    let base = match which {
        "config" => env.dir("XDG_CONFIG_HOME", ".config"),
        _ => env.dir("XDG_DATA_HOME", ".local/share"),
    };
    base.join("goose")
}

fn dir(env: &Env, which: &str) -> PathBuf {
    path_root(env).map_or_else(|| default_dir(env, which), |root| root.join(which))
}

pub fn root(env: &Env) -> PathBuf {
    dir(env, "config")
}

/// Everything Goose holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    let sessions = dir(env, "data").join("sessions");
    let installed = ["config.yaml", "secrets.yaml", ".goosehints"]
        .iter()
        .any(|name| root.join(name).is_file())
        || sessions.is_dir();
    if !installed {
        return None;
    }
    let mut found = Found::new(Source::Goose, &root);
    let file = root.join("config.yaml");
    let config = match read_yaml(&mut found, &file) {
        Some(Value::Object(config)) => config,
        Some(Value::Null) | None => Map::new(),
        Some(_) => {
            found.problem(&file, "not a table");
            Map::new()
        }
    };
    custom_providers(&mut found, &root.join("custom_providers"));
    models(&mut found, &config);
    extensions(&mut found, &config);
    settings(&mut found, &config);
    keys(&mut found, &root);
    for (file, provider) in [
        ("chatgpt_codex/tokens.json", "openai-codex"),
        ("gemini_oauth/tokens.json", "google"),
        ("githubcopilot/info.json", "github-copilot"),
        ("xai_oauth/tokens.json", "xai"),
        ("huggingface/oauth/tokens.json", "huggingface"),
    ] {
        if root.join(file).is_file() {
            found.logins.push(Login {
                provider: provider.to_string(),
                who: None,
            });
        }
    }
    if root.join("permission.yaml").is_file() {
        found.lossy(
            Kind::Settings,
            "permission.yaml: the permissions of single tools are not carried over",
        );
    }

    let home = &Scope::Home;
    let user_agents = env.home.join(".agents");
    let agents_home = path_root(env).map_or_else(|| user_agents.clone(), |dir| dir.join(".agents"));
    for (path, name) in [
        (root.join(".goosehints"), "goose-hints.md"),
        (root.join("AGENTS.md"), "goose-agents.md"),
        (agents_home.join("AGENTS.md"), "goose-shared-agents.md"),
    ] {
        if path.is_file() {
            add_context_file(&mut found, &path, home, name, env);
        }
    }
    add_skills(&mut found, &root.join("skills"), home);
    add_skills(
        &mut found,
        &env.home.join(".config").join("agents").join("skills"),
        home,
    );
    for name in [".agents", ".claude"] {
        let skills = env.home.join(name).join("skills");
        if skills.is_dir() {
            found.in_place.push(InPlace {
                kind: Kind::Skills,
                path: skills,
            });
        }
    }
    let mut agents = vec![
        root.join("agents"),
        agents_home.join("agents"),
        env.home.join(".goose").join("agents"),
    ];
    if agents_home != user_agents {
        agents.push(user_agents.join("agents"));
    }
    for dir in agents {
        add_agents(&mut found, &dir, home, &Default::default());
    }
    let claude = env.home.join(".claude").join("agents");
    if claude.is_dir() {
        found.lossy(
            Kind::Agents,
            format!("{}: comes over with `--from claude`", claude.display()),
        );
    }
    recipes(&mut found, &root.join("recipes"), home);
    // The memory extension does not follow `GOOSE_PATH_ROOT`.
    memories(&mut found, &default_dir(env, "config").join("memory"), home);
    chats(&mut found, &sessions);
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Goose holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let hints = project.join(".goosehints");
    if hints.is_file() {
        add_context_file(found, &hints, &here, "goose-hints.md", env);
    }
    let agents = project.join("AGENTS.md");
    if agents.is_file() {
        found.in_place.push(InPlace {
            kind: Kind::Rules,
            path: agents,
        });
    }
    let goose = project.join(".goose");
    add_skills(found, &goose.join("skills"), &here);
    for (kind, path) in [
        (Kind::Skills, project.join(".agents").join("skills")),
        (Kind::Skills, project.join(".claude").join("skills")),
        (Kind::Agents, project.join(".claude").join("agents")),
    ] {
        if path.is_dir() {
            found.in_place.push(InPlace { kind, path });
        }
    }
    let shared = project.join(".agents");
    for dir in [goose.join("agents"), shared.join("agents")] {
        add_agents(found, &dir, &here, &Default::default());
    }
    for dir in [goose.join("recipes"), shared.join("recipes")] {
        recipes(found, &dir, &here);
    }
    memories(found, &goose.join("memory"), &here);
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Goose's name for a provider as azazel's.
fn provider_name(theirs: &str) -> String {
    match theirs {
        "github_copilot" => "github-copilot".to_string(),
        "gcp_vertex_ai" => "vertex".to_string(),
        "aws_bedrock" => "bedrock".to_string(),
        "azure_openai" => "azure".to_string(),
        "chatgpt_codex" => "openai-codex".to_string(),
        other => provider_id(other),
    }
}

/// The files of `custom_providers/`, one provider each.
fn custom_providers(found: &mut Found, dir: &Path) {
    for file in files(dir, &["json"]) {
        let Some(value) = read_json(found, &file) else {
            continue;
        };
        let parts = value
            .as_object()
            .and_then(|map| Some((map, text(map, "name")?, text(map, "base_url")?)));
        let Some((map, name, base)) = parts else {
            found.problem(&file, "a provider needs a `name` and a `base_url`");
            continue;
        };
        let id = provider_name(name);
        let base = base.trim_end_matches('/');
        let base = base.strip_suffix("/chat/completions").unwrap_or(base);
        let engine = text(map, "engine").unwrap_or("openai");
        let (api, base) = match engine {
            "anthropic" | "anthropic_compatible" => (
                WireApi::AnthropicMessages,
                // azazel adds `/v1` to an Anthropic address itself.
                base.strip_suffix("/v1/messages")
                    .or_else(|| base.strip_suffix("/v1"))
                    .unwrap_or(base)
                    .to_string(),
            ),
            "ollama" | "ollama_compatible" => (WireApi::OpenAiChat, with_v1(base)),
            _ => (WireApi::OpenAiChat, base.to_string()),
        };
        for key in ["headers", "base_path"] {
            if map.get(key).is_some_and(|value| !value.is_null()) {
                found.lossy(
                    Kind::Models,
                    format!("provider {name}: `{key}` is not carried over"),
                );
            }
        }
        let models = map
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter_map(|model| {
                Some((
                    text(model, "name")?.to_string(),
                    ModelOverride {
                        context_window: model
                            .get("context_limit")
                            .and_then(Value::as_u64)
                            .filter(|n| *n > 0),
                        ..ModelOverride::default()
                    },
                ))
            })
            .collect();
        found.providers.push(Provider {
            id,
            settings: ProviderSettings {
                name: text(map, "display_name").map(str::to_string),
                api: Some(api),
                base_url: Some(base),
                api_key_env: text(map, "api_key_env").map(str::to_string),
                ..ProviderSettings::default()
            },
            models,
        });
    }
}

/// An address as written for a host: with a scheme and ending in `/v1`.
fn with_v1(host: &str) -> String {
    let host = host.trim_end_matches('/');
    let host = match host.contains("://") {
        true => host.to_string(),
        false => format!("http://{host}"),
    };
    match host.ends_with("/v1") {
        true => host,
        false => format!("{host}/v1"),
    }
}

fn models(found: &mut Found, config: &Map<String, Value>) {
    for (key, id) in [
        ("OPENAI_HOST", "openai"),
        ("ANTHROPIC_HOST", "anthropic"),
        ("OLLAMA_HOST", "ollama"),
    ] {
        let Some(host) = text(config, key) else {
            continue;
        };
        // Goose's own default is no setting of the user's.
        if matches!(host, "https://api.openai.com" | "https://api.anthropic.com") || !presets::is_builtin(id)
        {
            continue;
        }
        let base_url = match id {
            "anthropic" => host.trim_end_matches('/').to_string(),
            _ => with_v1(host),
        };
        found.providers.push(Provider {
            id: id.to_string(),
            settings: ProviderSettings {
                base_url: Some(base_url),
                ..ProviderSettings::default()
            },
            models: Vec::new(),
        });
    }
    let Some(theirs) = text(config, "active_provider").or_else(|| text(config, "GOOSE_PROVIDER")) else {
        return;
    };
    let model = config
        .get("providers")
        .and_then(|providers| providers.get(theirs))
        .and_then(Value::as_object)
        .and_then(|entry| text(entry, "model"))
        .or_else(|| text(config, "GOOSE_MODEL"));
    let Some(model) = model else {
        return;
    };
    let id = provider_name(theirs);
    if !presets::is_builtin(&id) && !found.providers.iter().any(|known| known.id == id) {
        found.lossy(
            Kind::Models,
            format!("the model {theirs}/{model}: azazel has no provider `{theirs}`; it is left out"),
        );
        return;
    }
    found.roles.push(Role {
        name: "default".to_string(),
        chain: vec![format!("{id}/{model}")],
    });
}

/// The external extensions are MCP servers; the built-in ones are Goose's own tools.
fn extensions(found: &mut Found, config: &Map<String, Value>) {
    let Some(map) = config.get("extensions").and_then(Value::as_object) else {
        return;
    };
    for (name, entry) in map {
        let Some(entry) = entry.as_object() else {
            found.lossy(
                Kind::Mcp,
                format!("extension {name}: not a table; it is left out"),
            );
            continue;
        };
        let kind = text(entry, "type").unwrap_or_default();
        let mut out = Map::new();
        match kind {
            "builtin" | "platform" => continue,
            "stdio" => {
                let Some(command) = text(entry, "cmd") else {
                    found.lossy(Kind::Mcp, format!("extension {name}: no `cmd`; left out"));
                    continue;
                };
                out.insert("command".to_string(), command.into());
                for key in ["args", "cwd"] {
                    if let Some(value) = entry.get(key).filter(|value| !value.is_null()) {
                        out.insert(key.to_string(), value.clone());
                    }
                }
            }
            "streamable_http" | "sse" => {
                let Some(url) = text(entry, "uri") else {
                    found.lossy(Kind::Mcp, format!("extension {name}: no `uri`; left out"));
                    continue;
                };
                out.insert("url".to_string(), url.into());
                let kind = if kind == "sse" { "sse" } else { "http" };
                out.insert("type".to_string(), kind.into());
                if let Some(headers) = entry.get("headers").and_then(Value::as_object)
                    && !headers.is_empty()
                {
                    out.insert("headers".to_string(), headers.clone().into());
                }
            }
            other => {
                found.lossy(
                    Kind::Mcp,
                    format!("extension {name}: of type `{other}`; it is not carried over"),
                );
                continue;
            }
        }
        let mut env = entry
            .get("envs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let secrets: Vec<&str> = entry
            .get("env_keys")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for key in &secrets {
            env.insert(key.to_string(), format!("${{{key}}}").into());
        }
        if !secrets.is_empty() {
            found.lossy(
                Kind::Mcp,
                format!(
                    "server {name}: Goose takes {} from its secrets; set them in the environment",
                    secrets.join(", ")
                ),
            );
        }
        if !env.is_empty() {
            out.insert("env".to_string(), env.into());
        }
        if entry.get("enabled") == Some(&Value::Bool(false)) {
            out.insert("disabled".to_string(), true.into());
        }
        if let Some(tools) = entry
            .get("available_tools")
            .and_then(Value::as_array)
            .filter(|tools| !tools.is_empty())
        {
            out.insert("includeTools".to_string(), tools.clone().into());
        }
        found.servers.push(Server {
            scope: Scope::Home,
            name: name.clone(),
            entry: out.into(),
            timeout: entry
                .get("timeout")
                .and_then(Value::as_u64)
                .filter(|seconds| *seconds > 0),
        });
    }
}

fn settings(found: &mut Found, config: &Map<String, Value>) {
    const READ: [&str; 11] = [
        "extensions",
        "active_provider",
        "providers",
        "GOOSE_PROVIDER",
        "GOOSE_MODEL",
        "GOOSE_MODE",
        "OPENAI_HOST",
        "ANTHROPIC_HOST",
        "OLLAMA_HOST",
        "slash_commands",
        "$schema",
    ];
    let unread: Vec<&str> = config
        .keys()
        .map(String::as_str)
        .filter(|key| !READ.contains(key))
        .collect();
    if !unread.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("config.yaml: not carried over: {}", unread.join(", ")),
        );
    }
    if let Some(mode) = text(config, "GOOSE_MODE").filter(|mode| *mode != "auto") {
        found.lossy(
            Kind::Settings,
            format!("GOOSE_MODE: {mode} is not carried over; azazel keeps asking"),
        );
    }
    if text(config, "GOOSE_MODE") == Some("auto") {
        found.settings.push(Setting {
            key: vec!["permissions".to_string(), "mode".to_string()],
            value: toml::Value::String("auto".to_string()),
            from: "GOOSE_MODE".to_string(),
        });
        found.lossy(
            Kind::Settings,
            "GOOSE_MODE: auto becomes `auto`, which still asks before a destructive command",
        );
    }
    if config.contains_key("slash_commands") {
        found.lossy(
            Kind::Commands,
            "slash_commands: the names Goose gives recipes are not carried over",
        );
    }
}

/// The keys in `secrets.yaml`. The system keyring is not opened.
fn keys(found: &mut Found, root: &Path) {
    let file = root.join("secrets.yaml");
    if !file.is_file() {
        if root.join("config.yaml").is_file() {
            found.lossy(
                Kind::Keys,
                "keys Goose keeps in the system keyring are not read; sign in to azazel again",
            );
        }
        return;
    }
    let Some(text) = read_text(found, &file) else {
        return;
    };
    // The parser's own message could quote a key.
    let Ok(Value::Object(secrets)) = serde_yaml_ng::from_str::<Value>(&text) else {
        found.problem(&file, "not a YAML table");
        return;
    };
    let mut other = 0usize;
    for (name, value) in &secrets {
        let Some(value) = value.as_str().filter(|value| !value.is_empty()) else {
            other += 1;
            continue;
        };
        let custom = found
            .providers
            .iter()
            .find(|provider| provider.settings.api_key_env.as_deref() == Some(name.as_str()))
            .map(|provider| provider.id.clone());
        match custom.or_else(|| provider_of_variable(name)) {
            Some(provider) if !found.keys.iter().any(|key| key.provider == provider) => {
                found.keys.push(Key {
                    provider,
                    key: Secret::new(value),
                    origin: format!("secrets.yaml ({name})"),
                });
            }
            Some(_) => {}
            None => other += 1,
        }
    }
    if other > 0 {
        found.lossy(
            Kind::Keys,
            format!("secrets.yaml: {other} secrets that are no provider's key are not carried over"),
        );
    }
}

/// The files of `dir` with one of the extensions, in order.
fn files(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| extensions.contains(&ext))
        })
        .collect();
    out.sort();
    out
}

/// A recipe becomes a command when it is no more than its text: one that picks extensions,
/// a model, a schema, retries or other recipes is named instead.
fn recipes(found: &mut Found, dir: &Path, scope: &Scope) {
    for file in files(dir, &["yaml", "yml", "json"]) {
        let Some(value) = read_yaml(found, &file) else {
            continue;
        };
        let value = value.get("recipe").unwrap_or(&value);
        let Some(recipe) = value.as_object() else {
            found.problem(&file, "not a recipe");
            continue;
        };
        match command_of(recipe) {
            Ok((body, notes)) => {
                let name = file.file_stem().unwrap_or_default().to_string_lossy();
                let mut meta = Map::new();
                if let Some(description) = text(recipe, "description").or_else(|| text(recipe, "title")) {
                    meta.insert("description".to_string(), description.into());
                }
                let to = Path::new("commands").join(format!("{name}.md"));
                found.files.push(FileItem {
                    kind: Kind::Commands,
                    scope: scope.clone(),
                    body: Body::Text(with_frontmatter(&meta, &body)),
                    from: file,
                    to,
                    notes,
                });
            }
            Err(why) => found.lossy(
                Kind::Commands,
                format!("{}: a recipe {why}; it is not imported", file.display()),
            ),
        }
    }
}

fn command_of(recipe: &Map<String, Value>) -> Result<(String, Vec<String>), String> {
    let used: Vec<&str> = ["extensions", "sub_recipes", "response", "retry", "settings"]
        .into_iter()
        .filter(|key| recipe.get(*key).is_some_and(|value| !value.is_null()))
        .collect();
    if !used.is_empty() {
        return Err(format!("that sets {}", used.join(", ")));
    }
    let mut body: Vec<&str> = ["instructions", "prompt"]
        .into_iter()
        .filter_map(|key| text(recipe, key))
        .collect();
    body.dedup();
    let mut body = body.join("\n\n");
    if body.is_empty() {
        return Err("without instructions or a prompt".to_string());
    }
    if body.contains("{%") {
        return Err("with template logic".to_string());
    }
    let parameters: Vec<&str> = recipe
        .get("parameters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|parameter| parameter["key"].as_str())
        .collect();
    if parameters.len() > 9 {
        return Err("with more than nine parameters".to_string());
    }
    let mut notes = Vec::new();
    for (index, name) in parameters.iter().enumerate() {
        let with = match parameters.len() {
            1 => "$ARGUMENTS".to_string(),
            _ => format!("${}", index + 1),
        };
        for written in [format!("{{{{ {name} }}}}"), format!("{{{{{name}}}}}")] {
            body = body.replace(&written, &with);
        }
    }
    if parameters.len() > 1 {
        notes.push(format!(
            "its parameters are given in order: {}",
            parameters.join(", ")
        ));
    }
    if body.contains("{{") {
        return Err("with template expressions".to_string());
    }
    Ok((body, notes))
}

/// The memory extension's files: one a category, entries apart by a blank line, each with an
/// optional `# tags` line.
fn memories(found: &mut Found, dir: &Path, scope: &Scope) {
    for file in files(dir, &["txt"]) {
        let Some(content) = read_text(found, &file) else {
            continue;
        };
        let category = file.file_stem().unwrap_or_default().to_string_lossy();
        for entry in content.replace("\r\n", "\n").split("\n\n") {
            let entry = entry.trim();
            let text = match entry.strip_prefix('#') {
                Some(tagged) => tagged.split_once('\n').map_or("", |(_, rest)| rest.trim()),
                None => entry,
            };
            if !text.is_empty() {
                found.memories.push(MemoryItem {
                    scope: scope.clone(),
                    kind: "fact",
                    text: format!("{category}: {text}"),
                });
            }
        }
    }
}

/// The database, or the JSONL files of the versions before it: Goose copies those into the
/// database when it first makes one, so with a database they are stale.
fn chats(found: &mut Found, dir: &Path) {
    let database = dir.join("sessions.db");
    if database.is_file() {
        db::list(found, &database);
        return;
    }
    for file in files(dir, &["jsonl"]) {
        let header = read_header(&file);
        let Ok(header) = header else {
            found.problem(&file, "its first line is not a session's description");
            continue;
        };
        let id = file
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        found.chats.push(ChatRef {
            id,
            cwd: header["working_dir"]
                .as_str()
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
            title: header["description"].as_str().and_then(title_of),
            file,
        });
    }
}

/// The first line of a JSONL session.
fn read_header(file: &Path) -> Result<Value, String> {
    use std::io::BufRead;
    let open = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut line = String::new();
    std::io::BufReader::new(open)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    match serde_json::from_str::<Value>(&line) {
        Ok(value) if value.is_object() => Ok(value),
        _ => Err("its first line is not a session's description".to_string()),
    }
}

pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    if reference.file.extension().is_none_or(|ext| ext != "jsonl") {
        return db::read_chat(reference);
    }
    let header = read_header(&reference.file)?;
    let content = std::fs::read_to_string(&reference.file).map_err(|e| e.to_string())?;
    let mut messages = Vec::new();
    let mut unread = 0usize;
    for line in content.lines().skip(1).filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<Value>(line) {
            Ok(mut value) => messages.push(Message {
                role: value["role"].as_str().unwrap_or_default().to_string(),
                content: value["content"].take(),
                at: time_of(Some(&value["created"])),
                metadata: value["metadata"].take(),
            }),
            Err(_) => unread += 1,
        }
    }
    let mut chat = Chat {
        id: reference.id.clone(),
        title: reference.title.clone(),
        cwd: reference.cwd.clone(),
        created: time_of(Some(&header["created_at"])),
        ..Chat::default()
    };
    convert(&mut chat, messages, None);
    if unread > 0 {
        chat.dropped
            .push(format!("{unread} messages that could not be read"));
    }
    Ok(chat)
}

struct Message {
    role: String,
    content: Value,
    at: Option<jiff::Timestamp>,
    metadata: Value,
}

/// What Goose ends a compacted context with, up to where the three texts differ.
const COMPACTED: &str = "Your context was compacted";

/// The messages as turns. What only the model saw is left out, except the summary of the
/// compaction in force; what only the user still sees stays in front of it.
fn convert(chat: &mut Chat, messages: Vec<Message>, model: Option<(String, String)>) {
    let flagged = messages
        .iter()
        .any(|message| message.metadata["compactionSummary"] == true);
    for message in messages {
        let visible = |key: &str| message.metadata[key] != false;
        let (user, agent) = (visible("userVisible"), visible("agentVisible"));
        let parts = message.content.as_array().map(Vec::as_slice).unwrap_or_default();
        let texts = || {
            parts
                .iter()
                .filter(|part| part["type"] == "text")
                .filter_map(|part| part["text"].as_str())
        };
        // Sessions from before the flag have the summary and the closing words in one.
        let summary = match flagged {
            true => message.metadata["compactionSummary"] == true,
            false => {
                !user
                    && texts().any(|text| text.contains(COMPACTED))
                    && texts().any(|text| !text.starts_with(COMPACTED))
            }
        };
        if summary {
            // A summary the next compaction replaced is no longer in the context.
            if agent {
                let summary: Vec<&str> = texts().filter(|text| !text.starts_with(COMPACTED)).collect();
                chat.turns.push(Turn {
                    at: message.at,
                    kind: TurnKind::Compaction {
                        summary: summary.join("\n"),
                        tokens_before: 0,
                        kept: 0,
                    },
                });
            }
            continue;
        }
        if !user {
            continue;
        }
        let mut blocks = Vec::new();
        for part in parts {
            let field = |key: &str| part[key].as_str().unwrap_or_default();
            match field("type") {
                "text" if !field("text").is_empty() => blocks.push(Block::text(field("text"))),
                "image" => blocks.push(Block::Image {
                    mime: field("mimeType").to_string(),
                    data: field("data").to_string(),
                }),
                "thinking" if !field("thinking").is_empty() => blocks.push(Block::Thinking {
                    text: field("thinking").to_string(),
                    signature: None,
                    redacted: false,
                }),
                "toolRequest" => {
                    let call = &part["toolCall"]["value"];
                    let Some(name) = call["name"].as_str() else {
                        continue;
                    };
                    let input = match &call["arguments"] {
                        Value::Null => Value::Object(Map::new()),
                        arguments => arguments.clone(),
                    };
                    blocks.push(Block::ToolCall {
                        id: field("id").to_string(),
                        name: name.to_string(),
                        input,
                        signature: None,
                    });
                }
                "toolResponse" => {
                    let result = &part["toolResult"];
                    let value = &result["value"];
                    // Older rows hold the content alone.
                    let content = value.as_array().or_else(|| value["content"].as_array());
                    let mut content: Vec<Block> = content
                        .into_iter()
                        .flatten()
                        .filter_map(|item| match item["type"].as_str()? {
                            "text" => item["text"].as_str().map(Block::text),
                            "image" => Some(Block::Image {
                                mime: item["mimeType"].as_str()?.to_string(),
                                data: item["data"].as_str()?.to_string(),
                            }),
                            _ => None,
                        })
                        .collect();
                    let failed = result["status"] == "error";
                    if failed {
                        let error = &result["error"];
                        let why = error.as_str().or_else(|| error["message"].as_str());
                        content.push(Block::text(why.unwrap_or("the call failed")));
                    }
                    chat.turns.push(Turn {
                        at: message.at,
                        kind: TurnKind::ToolResult {
                            call_id: field("id").to_string(),
                            content,
                            is_error: failed || value["isError"] == true,
                        },
                    });
                }
                _ => {}
            }
        }
        if blocks.is_empty() {
            continue;
        }
        let kind = match message.role.as_str() {
            "assistant" => TurnKind::Assistant {
                blocks,
                model: model.clone(),
                api: None,
                usage: Usage::default(),
                failed: false,
            },
            "user" => TurnKind::User(blocks),
            _ => continue,
        };
        chat.turns.push(Turn { at: message.at, kind });
    }
}

#[cfg(not(feature = "memory"))]
mod db {
    use super::*;

    pub fn list(found: &mut Found, file: &Path) {
        found.lossy(
            Kind::Chats,
            format!(
                "the conversations in {} are not read: this build of azazel cannot open SQLite files",
                file.display()
            ),
        );
    }

    pub fn read_chat(_reference: &ChatRef) -> Result<Chat, String> {
        Err("this build of azazel cannot open SQLite files".to_string())
    }
}

#[cfg(feature = "memory")]
mod db {
    use std::collections::HashSet;

    use rusqlite::Connection;

    use super::super::sqlite::{column, columns, open_database};
    use super::*;

    struct Session {
        id: String,
        kind: String,
        parent: Option<String>,
        title: Option<String>,
        cwd: Option<String>,
    }

    /// The sessions that match `filter`, and how many rows could not be read.
    fn sessions(
        conn: &Connection,
        filter: &str,
        values: impl rusqlite::Params,
    ) -> Result<(Vec<Session>, usize), String> {
        let have = columns(conn, "sessions");
        let sql = format!(
            "SELECT id, {}, {}, {}, {}, {} FROM sessions {filter} ORDER BY rowid",
            column(&have, "session_type"),
            column(&have, "parent_session_id"),
            column(&have, "name"),
            column(&have, "description"),
            column(&have, "working_dir"),
        );
        let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(values, |row| {
                let name: Option<String> = row.get(3)?;
                let description: Option<String> = row.get(4)?;
                Ok(Session {
                    id: row.get(0)?,
                    kind: row
                        .get::<_, Option<String>>(1)?
                        .unwrap_or_else(|| "user".to_string()),
                    parent: row.get(2)?,
                    title: name.filter(|name| !name.is_empty()).or(description),
                    cwd: row.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut read = Vec::new();
        let mut unread = 0;
        for row in rows {
            match row {
                Ok(session) => read.push(session),
                Err(_) => unread += 1,
            }
        }
        Ok((read, unread))
    }

    pub fn list(found: &mut Found, file: &Path) {
        let read = open_database(file).and_then(|conn| sessions(&conn, "", []));
        let (all, unread) = match read {
            Ok(read) => read,
            Err(why) => return found.problem(file, why),
        };
        if unread > 0 {
            found.problem(file, format!("{unread} sessions that could not be read"));
        }
        let mut reached: HashSet<&str> = all
            .iter()
            .filter(|session| !matches!(session.kind.as_str(), "hidden" | "sub_agent" | "scheduled"))
            .map(|session| session.id.as_str())
            .collect();
        loop {
            let before = reached.len();
            for session in &all {
                if session.kind == "sub_agent"
                    && session.parent.as_deref().is_some_and(|id| reached.contains(id))
                {
                    reached.insert(&session.id);
                }
            }
            if reached.len() == before {
                break;
            }
        }
        let orphans = all
            .iter()
            .filter(|session| session.kind == "sub_agent" && !reached.contains(session.id.as_str()))
            .count();
        if orphans > 0 {
            found.lossy(
                Kind::Chats,
                format!("{orphans} sub-agent sessions belong to no imported conversation"),
            );
        }
        let mut scheduled = 0usize;
        for session in all {
            match session.kind.as_str() {
                "hidden" | "sub_agent" => {}
                "scheduled" => scheduled += 1,
                _ => found.chats.push(ChatRef {
                    file: file.to_path_buf(),
                    id: session.id,
                    cwd: session.cwd.filter(|dir| !dir.is_empty()).map(PathBuf::from),
                    title: session.title.as_deref().and_then(title_of),
                }),
            }
        }
        if scheduled > 0 {
            found.lossy(
                Kind::Chats,
                format!("{scheduled} runs of scheduled recipes are not imported"),
            );
        }
    }

    pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
        let conn = open_database(&reference.file)?;
        let mut chat = session(&conn, &reference.id)?;
        chat.title = reference.title.clone();
        chat.cwd = reference.cwd.clone();
        let have = columns(&conn, "sessions");
        if !have.contains("parent_session_id") || !have.contains("session_type") {
            return Ok(chat);
        }
        let mut family: HashSet<String> = HashSet::from([reference.id.clone()]);
        let mut pending = vec![reference.id.clone()];
        while let Some(parent) = pending.pop() {
            let (children, _) = sessions(
                &conn,
                "WHERE parent_session_id = ?1 AND session_type = 'sub_agent'",
                [&parent],
            )?;
            for child in children {
                if !family.insert(child.id.clone()) {
                    continue;
                }
                pending.push(child.id.clone());
                match session(&conn, &child.id) {
                    Ok(agent) if !agent.turns.is_empty() => {
                        let name = child.title.unwrap_or_else(|| "subagent".to_string());
                        chat.agents.push((name, agent));
                    }
                    Ok(_) => {}
                    Err(why) => chat.dropped.push(format!("a sub-agent: {why}")),
                }
            }
        }
        Ok(chat)
    }

    fn session(conn: &Connection, id: &str) -> Result<Chat, String> {
        let have = columns(conn, "sessions");
        let (created, provider, config): (Option<String>, Option<String>, Option<String>) = conn
            .query_row(
                &format!(
                    "SELECT {}, {}, {} FROM sessions WHERE id = ?1",
                    column(&have, "created_at"),
                    column(&have, "provider_name"),
                    column(&have, "model_config_json"),
                ),
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| e.to_string())?;
        // SQLite writes `CURRENT_TIMESTAMP` as `2026-01-01 10:00:00`, in UTC.
        let created = created.and_then(|at| {
            let at = at.replacen(' ', "T", 1);
            let zoned = at.ends_with('Z') || at.contains('+');
            let at = if zoned { at } else { format!("{at}Z") };
            time_of(Some(&at.into()))
        });
        let model = config
            .and_then(|json| serde_json::from_str::<Value>(&json).ok())
            .and_then(|config| config["model_name"].as_str().map(str::to_string))
            .map(|model| (provider_name(&provider.unwrap_or_default()), model));

        let have = columns(conn, "messages");
        let sql = format!(
            "SELECT role, content_json, created_timestamp, {} FROM messages \
             WHERE session_id = ?1 ORDER BY created_timestamp, id",
            column(&have, "metadata_json"),
        );
        let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut rows = statement.query([id]).map_err(|e| e.to_string())?;
        let mut messages = Vec::new();
        let mut unread = 0usize;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let read = || -> rusqlite::Result<_> {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            };
            let Ok((role, content, at, metadata)) = read() else {
                unread += 1;
                continue;
            };
            let Ok(content) = serde_json::from_str::<Value>(&content) else {
                unread += 1;
                continue;
            };
            messages.push(Message {
                role,
                content,
                at: at.and_then(|at| time_of(Some(&at.into()))),
                metadata: metadata
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default(),
            });
        }
        let mut chat = Chat {
            id: id.to_string(),
            created,
            ..Chat::default()
        };
        convert(&mut chat, messages, model);
        if unread > 0 {
            chat.dropped
                .push(format!("{unread} messages that could not be read"));
        }
        Ok(chat)
    }
}
