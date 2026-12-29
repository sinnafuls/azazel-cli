//! DeepSeek TUI, now called CodeWhale: `~/.codewhale`, or the older `~/.deepseek` (`config.toml`,
//! `secrets/`, `mcp.json`, skills, commands, agent profiles, memory and `sessions/*.json`).

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use azazel_ai::{Block, ModelOverride, ProviderSettings, WireApi};
use azazel_core::paths::canonical;
use serde_json::{Map, Value, json};

use super::convert::{
    Env, Providers, add_agents, add_commands, add_context_file, add_skills, image_block, json_of, read_json,
    read_text, read_toml, time_of, title_of, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Login, MemoryItem, Provider, Role, Scope,
    Secret, Server, Source, Turn, TurnKind,
};
use super::pi;

/// `path` with a leading `~` as the home directory.
fn expand(env: &Env, path: &str) -> PathBuf {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => env.home.join(rest),
        None => PathBuf::from(path),
    }
}

/// The directories that hold the data, the current one first. `CODEWHALE_HOME` isolates: the
/// older `~/.deepseek` is then not looked at.
fn homes(env: &Env) -> Vec<PathBuf> {
    match env.var("CODEWHALE_HOME").map(str::trim).filter(|v| !v.is_empty()) {
        Some(dir) => vec![expand(env, dir)],
        None => vec![env.home.join(".codewhale"), env.home.join(".deepseek")],
    }
}

/// The directory DeepSeek TUI keeps its data in.
pub fn root(env: &Env) -> PathBuf {
    let homes = homes(env);
    let present = homes.iter().find(|dir| dir.is_dir());
    present.unwrap_or(&homes[0]).clone()
}

/// The first of the data directories that has `name`.
fn first_file(env: &Env, name: &str) -> Option<PathBuf> {
    homes(env)
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

fn config_file(env: &Env) -> Option<PathBuf> {
    ["CODEWHALE_CONFIG_PATH", "DEEPSEEK_CONFIG_PATH"]
        .iter()
        .find_map(|name| env.var(name))
        .map(|path| expand(env, path))
        .or_else(|| first_file(env, "config.toml"))
}

fn config_of(found: &mut Found, env: &Env) -> Value {
    config_file(env)
        .filter(|file| file.is_file())
        .and_then(|file| read_toml(found, &file))
        .map_or_else(|| json!({}), |table| json_of(&toml::Value::Table(table)))
}

/// The projects `config.toml` records a trust level for.
pub fn known_dirs(env: &Env) -> Vec<PathBuf> {
    let config = config_of(&mut Found::new(Source::Deepseek, &root(env)), env);
    let mut dirs: Vec<PathBuf> = config["projects"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(path, _)| expand(env, path))
        .collect();
    dirs.sort();
    dirs
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|s| !s.trim().is_empty())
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

/// azazel's id of a provider it has built in, for DeepSeek TUI's name of it.
fn builtin(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase().replace('_', "-");
    Some(match name.as_str() {
        "deepseek" | "deepseek-cn" => "deepseek",
        "nvidia-nim" | "nvidia" | "nim" => "nvidia",
        "openai" => "openai",
        "anthropic" => "anthropic",
        "google" => "google",
        "openrouter" => "openrouter",
        "mistral" => "mistral",
        "xai" => "xai",
        "moonshot" => "moonshot",
        "zai" => "zai",
        "together" => "together",
        "fireworks" | "fireworks-ai" => "fireworks",
        "novita" | "novita-ai" => "novita",
        "siliconflow" => "siliconflow",
        "siliconflow-cn" => "siliconflow-cn",
        "huggingface" => "huggingface",
        "minimax" => "minimax",
        "stepfun" => "stepfun",
        "sakana" => "sakana",
        "meta" => "meta",
        "qianfan" => "qianfan",
        "deepinfra" => "deepinfra",
        "ollama" => "ollama",
        "ollama-cloud" => "ollama-cloud",
        "vllm" => "vllm",
        "zenmux" => "zenmux",
        "opencode-go" => "opencode-go",
        "opencode-zen" => "opencode-zen",
        "openai-codex" => "openai-codex",
        _ => return None,
    })
}

fn wire_of(name: Option<&str>) -> Option<WireApi> {
    match name.unwrap_or("openai").to_ascii_lowercase().as_str() {
        "openai" | "chat" | "chat-completions" | "chat_completions" => Some(WireApi::OpenAiChat),
        "responses" => Some(WireApi::OpenAiResponses),
        "anthropic" | "messages" => Some(WireApi::AnthropicMessages),
        _ => None,
    }
}

/// What stands in a `config.toml` for a key that is kept in the secret store.
const IN_SECRET_STORE: &str = "__KEYRING__";

/// The providers, keys and default model of `config.toml` and `secrets/secrets.json`.
fn models(found: &mut Found, env: &Env, config: &Value) {
    let mut known = Providers::default();
    let selected = text(config, "provider").unwrap_or("deepseek").to_string();
    let mut tables: Map<String, Value> = config["providers"].as_object().cloned().unwrap_or_default();
    // Files from before `[providers]`: the key and the address at the top belong to the
    // selected provider.
    for key in ["api_key", "base_url"] {
        if let Some(value) = text(config, key) {
            let table = tables
                .entry(selected.replace('-', "_"))
                .or_insert_with(|| json!({}));
            if let Some(table) = table.as_object_mut() {
                table.entry(key).or_insert_with(|| json!(value));
            }
        }
    }

    let mut ids: HashMap<String, String> = HashMap::new();
    let mut models: HashMap<String, String> = HashMap::new();
    let mut in_keyring = Vec::new();
    for (name, entry) in &tables {
        let what = format!("provider {name}");
        let base_url = text(entry, "base_url");
        let id = builtin(name).map_or_else(|| plain_id(name), str::to_string);
        let custom = builtin(name).is_none();
        if custom && base_url.is_none() {
            found.lossy(
                Kind::Models,
                format!(
                    "{what}: azazel has no provider of that name and it has no `base_url`; it is left out"
                ),
            );
            continue;
        }
        // DeepSeek's own address is what azazel uses anyway.
        let own_address = base_url.filter(|url| !(id == "deepseek" && url.contains("api.deepseek.com")));
        let mut api = None;
        if own_address.is_some() && (custom || text(entry, "wire").is_some()) {
            api = wire_of(text(entry, "wire"));
            if api.is_none() {
                found.lossy(
                    Kind::Models,
                    format!("{what}: azazel does not speak its `wire`; it is left out"),
                );
                continue;
            }
        }
        // From here on the provider is carried over, and so is its key.
        match text(entry, "api_key") {
            Some(IN_SECRET_STORE) => in_keyring.push(name.clone()),
            Some(key) => found.keys.push(Key {
                provider: id.clone(),
                key: Secret::new(key),
                origin: format!("config.toml ({what})"),
            }),
            None => {}
        }
        ids.insert(name.to_ascii_lowercase().replace('_', "-"), id.clone());
        if let Some(model) = text(entry, "model") {
            models.insert(id.clone(), model.to_string());
        }
        if own_address.is_none() {
            continue;
        }
        let mut settings = ProviderSettings {
            api,
            base_url: own_address.map(str::to_string),
            api_key_env: text(entry, "api_key_env").map(str::to_string),
            ..ProviderSettings::default()
        };
        for (header, value) in entry["http_headers"].as_object().into_iter().flatten() {
            if let Some(value) = value.as_str() {
                settings.headers.insert(header.clone(), value.to_string());
            }
        }
        let mut listed = Vec::new();
        let window = entry["context_window"].as_u64().filter(|size| *size > 0);
        if let (Some(model), Some(window)) = (text(entry, "model"), window) {
            let settings = ModelOverride {
                context_window: Some(window),
                ..ModelOverride::default()
            };
            listed.push((model.to_string(), settings));
        }
        for model in config["custom_models"].as_array().into_iter().flatten() {
            let theirs = text(model, "provider").is_some_and(|p| p.eq_ignore_ascii_case(name));
            if let (true, Some(model_id)) = (theirs, text(model, "id")) {
                let settings = ModelOverride {
                    context_window: model["limit"]["context"].as_u64().filter(|size| *size > 0),
                    ..ModelOverride::default()
                };
                listed.push((model_id.to_string(), settings));
            }
        }
        if custom {
            known.add_custom(&id);
        }
        found.providers.push(Provider {
            id,
            settings,
            models: listed,
        });
    }

    let secrets = first_file(env, "secrets/secrets.json").and_then(|file| read_json(found, &file));
    let entries = secrets.as_ref().and_then(|s| s["entries"].as_object());
    let mut names: Vec<&String> = entries.into_iter().flat_map(Map::keys).collect();
    names.sort();
    for name in names {
        let value = entries.and_then(|e| e[name].as_str()).unwrap_or_default();
        let table = name.to_ascii_lowercase().replace('_', "-");
        let provider = builtin(name)
            .map(str::to_string)
            .or_else(|| ids.get(&table).cloned());
        match provider {
            // A sign-in is kept as a document; a key as a line.
            Some(provider) if !value.is_empty() && !value.starts_with('{') => {
                if !found.keys.iter().any(|key| key.provider == provider) {
                    found.keys.push(Key {
                        provider,
                        key: Secret::new(value),
                        origin: format!("secrets.json ({name})"),
                    });
                }
                in_keyring.retain(|missing| !missing.eq_ignore_ascii_case(name));
            }
            None if !value.is_empty() && !value.starts_with('{') => found.lossy(
                Kind::Keys,
                format!(
                    "secrets.json ({name}): the key of a provider that is not carried over is left there"
                ),
            ),
            _ => found.logins.push(Login {
                provider: plain_id(name),
                who: None,
            }),
        }
    }
    if !in_keyring.is_empty() {
        found.lossy(
            Kind::Keys,
            format!(
                "{}: the key is in the system keyring, which is not read; sign in with `azazel login`",
                in_keyring.join(", ")
            ),
        );
    }

    let table = selected.to_ascii_lowercase().replace('_', "-");
    let id = builtin(&selected)
        .map(str::to_string)
        .or_else(|| ids.get(&table).cloned());
    let model = id
        .as_ref()
        .and_then(|id| models.get(id).map(String::as_str))
        .or_else(|| text(config, "model"))
        .or_else(|| text(config, "default_text_model"));
    let Some(model) = model else { return };
    let (Some(id), false) = (id, model == "auto") else {
        found.lossy(
            Kind::Models,
            format!("default model {selected}/{model}: azazel has no such provider or model"),
        );
        return;
    };
    let selector = format!("{id}/{model}");
    let chain = known.chain(found, "the default model", std::slice::from_ref(&selector));
    if !chain.is_empty() {
        found.roles.push(Role {
            name: "default".to_string(),
            chain,
        });
    }
}

fn settings(found: &mut Found, config: &Value) {
    // "never" means that nothing needing approval ever runs, the opposite of asking nothing.
    if let Some(policy) = text(config, "approval_policy") {
        let mode = matches!(
            policy.to_ascii_lowercase().as_str(),
            "auto" | "auto-review" | "bypass" | "full" | "full-access" | "yolo"
        )
        .then(|| toml::Value::String("auto".to_string()));
        pi::setting(
            found,
            "approval_policy",
            &config["approval_policy"],
            &["permissions", "mode"],
            mode,
        );
    }
    let unmapped: Vec<&str> = [
        "sandbox_mode",
        "hooks",
        "tools",
        "fallback_providers",
        "network",
        "lsp",
        "fleet",
        "workflow",
        "verbosity",
        "auth_mode",
    ]
    .into_iter()
    .filter(|key| config.get(*key).is_some_and(|value| !value.is_null()))
    .collect();
    if !unmapped.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("not carried over from config.toml: {}", unmapped.join(", ")),
        );
    }
}

/// The servers of `mcp.json`.
fn servers(found: &mut Found, file: &Path, scope: &Scope) {
    if !file.is_file() {
        return;
    }
    let Some(root) = read_json(found, file) else {
        return;
    };
    let listed = root.get("servers").or_else(|| root.get("mcpServers"));
    for (name, server) in listed.and_then(Value::as_object).into_iter().flatten() {
        let mut entry = Map::new();
        for key in ["command", "args", "env", "cwd", "url", "headers"] {
            let value = &server[key];
            let empty = value.is_null()
                || value.as_array().is_some_and(Vec::is_empty)
                || value.as_object().is_some_and(Map::is_empty);
            if !empty {
                entry.insert(key.to_string(), value.clone());
            }
        }
        if server["transport"] == "sse" {
            entry.insert("type".to_string(), json!("sse"));
        }
        if server["disabled"] == true || server["enabled"] == false {
            entry.insert("enabled".to_string(), json!(false));
        }
        for (from, to) in [
            ("enabled_tools", "includeTools"),
            ("disabled_tools", "excludeTools"),
        ] {
            if server[from].as_array().is_some_and(|tools| !tools.is_empty()) {
                entry.insert(to.to_string(), server[from].clone());
            }
        }
        if server.get("oauth").is_some_and(|v| !v.is_null()) {
            found.lossy(
                Kind::Mcp,
                format!(
                    "server {name}: its sign-in is not carried over; sign in with `azazel mcp login {name}`"
                ),
            );
        }
        if server["always_allow_tools"]
            .as_array()
            .is_some_and(|t| !t.is_empty())
        {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: `always_allow_tools` is not carried over; allow them in azazel"),
            );
        }
        let timeout = server["execute_timeout"]
            .as_u64()
            .or_else(|| root["timeouts"]["execute_timeout"].as_u64())
            .filter(|seconds| *seconds > 0);
        found.servers.push(Server {
            scope: scope.clone(),
            name: name.clone(),
            entry: Value::Object(entry),
            timeout,
        });
    }
}

/// Whether a name from a file is one path component and nothing else.
fn plain_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none()
        && !name.contains(['/', '\\', ':'])
}

/// The tools a profile must not have: what its posture, its permissions and its role take away.
/// A role that only reads has a bounded shell in DeepSeek TUI, which azazel cannot say, so it
/// gets none. `approval_required` has no form in an agent file either.
fn restrictions(agent: &Value, name: &str) -> Result<Vec<&'static str>, String> {
    let mut read_only = match text(&agent["tools"], "posture").map(str::trim) {
        None => false,
        Some("read-only" | "readonly" | "read_only") => true,
        Some(other) => return Err(format!("tools.posture `{other}` is not one azazel knows")),
    };
    read_only |= agent["permissions"]["approval_required"] == true;
    let role = ["base_role", "role_hint", "name"]
        .iter()
        .find_map(|key| text(agent, key))
        .unwrap_or(name);
    read_only |= matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "explore"
            | "scout"
            | "exploration"
            | "explorer"
            | "reviewer"
            | "review"
            | "code-review"
            | "code_review"
            | "planner"
            | "plan"
            | "planning"
            | "awaiter"
            | "advisor"
            | "consultant"
            | "oracle"
            | "test"
            | "verifier"
            | "verify"
            | "verification"
            | "validator"
            | "tester"
    );
    Ok(if read_only {
        vec!["edit", "write", "patch", "shell", "eval", "pty"]
    } else if agent["permissions"]["allow_shell"] == false {
        vec!["shell", "eval", "pty"]
    } else {
        Vec::new()
    })
}

/// The agent profiles of a directory: markdown definitions, and TOML ones.
fn agents(found: &mut Found, dir: &Path, scope: &Scope) {
    add_agents(found, dir, scope, &Providers::default());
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
        let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        let name = text(&agent, "id")
            .or_else(|| text(&agent, "name"))
            .unwrap_or(stem);
        if !plain_name(name) {
            found.lossy(
                Kind::Agents,
                format!(
                    "{}: its name cannot be a file name; it is left out",
                    file.display()
                ),
            );
            continue;
        }
        let description = text(&agent, "description")
            .or_else(|| text(&agent, "display_name"))
            .unwrap_or(name);
        let mut meta = Map::new();
        meta.insert("name".to_string(), json!(name));
        meta.insert("description".to_string(), json!(description));
        if let (Some(model), Some(provider)) = (text(&agent, "model"), text(&agent, "provider")) {
            if let Some(provider) = builtin(provider) {
                meta.insert("model".to_string(), json!(format!("{provider}/{model}")));
            }
        }
        let mut notes = Vec::new();
        match restrictions(&agent, name) {
            Ok(without) if without.is_empty() => {}
            Ok(without) => {
                notes.push(format!("kept from: {}", without.join(", ")));
                meta.insert("disallowed-tools".to_string(), json!(without));
            }
            Err(why) => {
                found.lossy(Kind::Agents, format!("{}: {why}; it is left out", file.display()));
                continue;
            }
        }
        for key in ["model", "persona", "loadout"] {
            if agent.get(key).is_some() && !(key == "model" && meta.contains_key("model")) {
                notes.push(format!("`{key}` dropped"));
            }
        }
        let body = text(&agent["instructions"], "text").unwrap_or(description);
        found.files.push(FileItem {
            kind: Kind::Agents,
            scope: scope.clone(),
            to: Path::new("agents").join(format!("{name}.md")),
            from: file.clone(),
            body: Body::Text(with_frontmatter(&meta, &format!("{}\n", body.trim_end()))),
            notes,
        });
    }
}

/// `memory.md`: a memory for each bullet, or the whole text when it has none.
fn memory(found: &mut Found, file: &Path) {
    let Some(text) = read_text(found, file) else {
        return;
    };
    let mut items: Vec<String> = text
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
        })
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();
    if items.is_empty() && !text.trim().is_empty() {
        items.push(text.trim().to_string());
    }
    found.memories.extend(items.into_iter().map(|text| MemoryItem {
        scope: Scope::Home,
        kind: "fact",
        text,
    }));
}

/// What DeepSeek TUI holds for `project` alone.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".codewhale");
    // A project's `.codewhale` is the user's own when the project is the home directory.
    let own = canonical(&ours);
    if !homes(env).iter().any(|home| canonical(home) == own) {
        add_skills(found, &ours.join("skills"), &here);
        // The program moves these over from the older directory when it first needs them.
        let older = |name: &str| match ours.join(name) {
            path if path.exists() => path,
            _ => project.join(".deepseek").join(name),
        };
        add_commands(found, &older("commands"), &here, false, &Providers::default());
        agents(found, &ours.join("agents"), &here);
        servers(found, &ours.join("mcp.json"), &here);
        add_context_file(
            found,
            &older("instructions.md"),
            &here,
            "codewhale-instructions.md",
            env,
        );
        if older("config.toml").is_file() {
            found.lossy(
                Kind::Settings,
                "this project's config.toml is not converted: copy what you need into .azazel/config.toml",
            );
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

/// Everything DeepSeek TUI holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !root.is_dir() {
        return None;
    }
    let mut found = Found::new(Source::Deepseek, &root);
    let home = Scope::Home;

    let config = config_of(&mut found, env);
    models(&mut found, env, &config);
    settings(&mut found, &config);
    let at = |key: &str, default: &str| {
        text(&config, key).map_or_else(|| root.join(default), |path| expand(env, path))
    };
    servers(&mut found, &at("mcp_config_path", "mcp.json"), &home);
    add_skills(&mut found, &at("skills_dir", "skills"), &home);
    add_commands(
        &mut found,
        &root.join("commands"),
        &home,
        false,
        &Providers::default(),
    );
    agents(&mut found, &root.join("agents"), &home);
    memory(&mut found, &at("memory_path", "memory.md"));
    for (file, to) in [
        ("AGENTS.md", "codewhale-agents.md"),
        ("instructions.md", "codewhale-instructions.md"),
    ] {
        add_context_file(&mut found, &root.join(file), &home, to, env);
    }
    let shared = env.home.join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
    found.chats = sessions(&mut found, env);
    super::scan_project(env, project, &mut found);
    Some(found)
}

// ---------------------------------------------------------------- sessions

/// How much of a session file is read to list it.
const HEAD: u64 = 64 * 1024;

/// The `metadata` of a session document, which stands before its messages.
fn metadata(file: &Path) -> Result<Value, String> {
    let why = |e: &dyn std::fmt::Display| format!("{e}");
    let mut head = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(HEAD).read_to_end(&mut head))
        .map_err(|e| why(&e))?;
    let head = String::from_utf8_lossy(&head);
    let early = head.split_once("\"metadata\"").and_then(|(_, rest)| {
        let rest = rest.trim_start().strip_prefix(':')?;
        serde_json::Deserializer::from_str(rest)
            .into_iter::<Value>()
            .next()?
            .ok()
    });
    if let Some(metadata) = early.filter(Value::is_object) {
        return Ok(metadata);
    }
    // Not at the start: read the whole document.
    let body = std::fs::read(file).map_err(|e| why(&e))?;
    let mut document: Value = serde_json::from_slice(&body).map_err(|e| format!("not valid JSON: {e}"))?;
    match document["metadata"].take() {
        metadata @ Value::Object(_) => Ok(metadata),
        _ => Err("a session without `metadata`".to_string()),
    }
}

/// `sessions/<id>.json` of every data directory; a session in both is listed once.
fn sessions(found: &mut Found, env: &Env) -> Vec<ChatRef> {
    let mut chats = Vec::new();
    let mut seen = HashSet::new();
    for home in homes(env) {
        let mut files: Vec<PathBuf> = std::fs::read_dir(home.join("sessions"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
            // Other files stand beside the sessions: an id has no dot, and the list of
            // running programs is none.
            .filter(|path| {
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| {
                        stem != "session_boot_owners"
                            && stem
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                    })
            })
            .collect();
        files.sort();
        for file in files {
            let metadata = match metadata(&file) {
                Ok(metadata) => metadata,
                Err(why) => {
                    found.problem(&file, why);
                    continue;
                }
            };
            let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned());
            let Some(id) = text(&metadata, "id").map(str::to_string).or(stem) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            chats.push(ChatRef {
                id,
                cwd: text(&metadata, "workspace").map(PathBuf::from),
                title: text(&metadata, "title").and_then(title_of),
                file,
            });
        }
    }
    chats
}

/// The text of a compaction summary, as a message or a system prompt holds it.
fn summary_in(text: &str) -> Option<&str> {
    let text = text.trim();
    if let Some((_, rest)) = text.split_once("<!-- compaction-summary:begin -->") {
        return Some(
            rest.split("<!-- compaction-summary:end -->")
                .next()
                .unwrap_or(rest)
                .trim(),
        );
    }
    let marked = text.starts_with("Codewhale handoff note.")
        || text.starts_with("Conversation Summary (Auto-Generated)")
        || text.starts_with("## 📋 Conversation Summary (Auto-Generated)");
    marked.then_some(text)
}

/// The messages of the journal that are on no path to its leaf.
fn other_branches(journal: &Value) -> usize {
    let (Some(entries), Some(leaf)) = (journal["entries"].as_array(), journal["leaf_id"].as_str()) else {
        return 0;
    };
    let parents: HashMap<&str, Option<&str>> = entries
        .iter()
        .filter_map(|entry| Some((entry["id"].as_str()?, entry["parent_id"].as_str())))
        .collect();
    let mut active = HashSet::new();
    let mut at = Some(leaf);
    while let Some(id) = at.filter(|id| active.insert(*id)) {
        at = parents.get(id).copied().flatten();
    }
    entries
        .iter()
        .filter(|entry| matches!(entry["kind"].as_str(), Some("message" | "user" | "assistant")))
        .filter(|entry| entry["id"].as_str().is_some_and(|id| !active.contains(id)))
        .count()
}

/// Reads a session document.
pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    let file = &reference.file;
    let body = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let document: Value =
        serde_json::from_slice(&body).map_err(|e| format!("{}: not valid JSON: {e}", file.display()))?;
    let Some(messages) = document["messages"].as_array() else {
        return Err(format!("{}: a session without `messages`", file.display()));
    };
    let metadata = &document["metadata"];
    let mut chat = Chat {
        id: reference.id.clone(),
        cwd: reference.cwd.clone(),
        title: reference.title.clone(),
        created: time_of(metadata.get("created_at")),
        ..Chat::default()
    };
    let provider = text(metadata, "model_provider_id")
        .or_else(|| text(metadata, "model_provider"))
        .unwrap_or("deepseek");
    let model = text(metadata, "model")
        .filter(|model| *model != "auto")
        .map(|model| {
            let provider = builtin(provider).map_or_else(|| plain_id(provider), str::to_string);
            (provider, model.to_string())
        });

    let mut unknown = 0;
    for message in messages {
        let role = message["role"].as_str().unwrap_or_default();
        let assistant = matches!(role, "assistant" | "assistant_interrupted");
        let mut said = Vec::new();
        let mut results = Vec::new();
        let mut summary = None;
        for block in message["content"].as_array().into_iter().flatten() {
            match block["type"].as_str().unwrap_or_default() {
                "text" => {
                    let Some(words) = text(block, "text") else {
                        continue;
                    };
                    // The mark the program puts beside a summary it wrote.
                    if words.trim() == "<!-- codewhale.compaction-checkpoint.v1 -->" {
                        continue;
                    }
                    match summary_in(words) {
                        Some(found) if !assistant => summary = Some(found.to_string()),
                        // What the program tells the model about the turn.
                        _ if words.trim_start().starts_with("<turn_meta>") => {}
                        _ => said.push(Block::text(words)),
                    }
                }
                "image_url" => {
                    let url = &block["image_url"];
                    if let Some(url) = url["url"].as_str().or_else(|| url.as_str()) {
                        said.push(image_block(url));
                    }
                }
                "thinking" => {
                    if let Some(thought) = text(block, "thinking") {
                        said.push(Block::Thinking {
                            text: thought.to_string(),
                            signature: None,
                            redacted: false,
                        });
                    }
                }
                "tool_use" => {
                    let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str()) else {
                        continue;
                    };
                    said.push(Block::ToolCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        input: match &block["input"] {
                            input @ Value::Object(_) => input.clone(),
                            other => json!({ "arguments": other }),
                        },
                        signature: None,
                    });
                }
                "tool_result" => {
                    let Some(id) = block["tool_use_id"].as_str() else {
                        continue;
                    };
                    results.push(Turn {
                        at: None,
                        kind: TurnKind::ToolResult {
                            call_id: id.to_string(),
                            content: vec![Block::text(block["content"].as_str().unwrap_or_default())],
                            is_error: block["is_error"] == true,
                        },
                    });
                }
                _ => unknown += 1,
            }
        }
        chat.turns.append(&mut results);
        if let Some(summary) = summary {
            // What stands before the summary is what was kept.
            let kept = chat.turns.len();
            chat.turns.push(Turn {
                at: None,
                kind: TurnKind::Compaction {
                    summary,
                    tokens_before: 0,
                    kept,
                },
            });
        }
        if said.is_empty() {
            continue;
        }
        let kind = match role {
            "user" => TurnKind::User(said),
            _ if assistant => TurnKind::Assistant {
                blocks: said,
                model: model.clone(),
                api: None,
                usage: Default::default(),
                failed: role == "assistant_interrupted",
            },
            // Instructions of the program, not a turn of the conversation.
            _ => continue,
        };
        chat.turns.push(Turn { at: None, kind });
    }
    let others = other_branches(&document["journal"]);
    if others > 0 {
        chat.dropped.push(format!("{others} messages of other branches"));
    }
    if unknown > 0 {
        chat.dropped
            .push(format!("{unknown} blocks of server-side tools"));
    }
    // Older sessions keep the summary in the system prompt.
    let compacted = chat
        .turns
        .iter()
        .any(|turn| matches!(turn.kind, TurnKind::Compaction { .. }));
    if !compacted
        && let Some(summary) = document["system_prompt"].as_str().and_then(summary_in)
        && !summary.is_empty()
    {
        chat.turns.insert(
            0,
            Turn {
                at: None,
                kind: TurnKind::Compaction {
                    summary: summary.to_string(),
                    tokens_before: 0,
                    kept: 0,
                },
            },
        );
    }
    Ok(chat)
}
