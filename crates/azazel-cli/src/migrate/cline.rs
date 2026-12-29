//! Cline: the data directory (`~/.cline/data`, `$CLINE_DATA_DIR`), the storage of its VS Code
//! extension, its rules, workflows, skills and agents, and its tasks and sessions.
//!
//! The parts Roo Code shares (the extension's storage, the MCP file, agent definitions and the
//! messages of a task) are here too.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use azazel_ai::providers::presets;
use azazel_ai::{Block, ModelOverride, ProviderSettings, Usage, WireApi};
use serde_json::{Map, Value, json};

use super::convert::{
    Env, add_commands, add_context_file, add_rules, add_skills, api_of_provider, provider_id, read_json,
    read_text, time_of, title_of, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Login, Provider, Role, Scope, Secret, Server,
    Source, Turn, TurnKind,
};

const EXTENSION: &str = "saoudrizwan.claude-dev";

/// The editors whose extension storage is looked through.
pub(super) const EDITORS: [&str; 5] = ["Code", "Code - Insiders", "Cursor", "VSCodium", "Windsurf"];

/// The storage directories of the extension `id` in every editor that has one.
pub(super) fn extension_dirs(env: &Env, id: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for editor in EDITORS {
        let storage = env.config.join(editor).join("User").join("globalStorage");
        let Ok(entries) = std::fs::read_dir(&storage) else {
            continue;
        };
        out.extend(
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().eq_ignore_ascii_case(id))
                .map(|entry| entry.path())
                .filter(|path| path.is_dir()),
        );
    }
    out
}

/// `~/.cline`, or `$CLINE_DIR`.
fn cline_dir(env: &Env) -> PathBuf {
    env.dir("CLINE_DIR", ".cline")
}

fn data_dir(env: &Env) -> PathBuf {
    env.var("CLINE_DATA_DIR")
        .map_or_else(|| cline_dir(env).join("data"), PathBuf::from)
}

/// A path the environment may name, else `default`.
fn path_or(env: &Env, variable: &str, default: PathBuf) -> PathBuf {
    env.var(variable).map_or(default, PathBuf::from)
}

pub fn root(env: &Env) -> PathBuf {
    let data = data_dir(env);
    match data.is_dir() {
        true => data,
        false => extension_dirs(env, EXTENSION).into_iter().next().unwrap_or(data),
    }
}

/// The `Documents` directories Cline keeps the user's rules and workflows under.
fn documents(env: &Env) -> Vec<PathBuf> {
    let mut out = vec![env.home.join("Documents").join("Cline"), env.home.join("Cline")];
    for variable in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Some(dir) = env.var(variable) {
            let dir = Path::new(dir).join("Documents").join("Cline");
            if !out.contains(&dir) {
                out.push(dir);
            }
        }
    }
    out
}

/// Everything Cline holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let data = data_dir(env);
    let home = cline_dir(env);
    let extensions = extension_dirs(env, EXTENSION);
    let documents = documents(env);
    let installed = [
        "globalState.json",
        "secrets.json",
        "settings",
        "state",
        "tasks",
        "sessions",
        "db",
    ]
    .iter()
    .any(|name| data.join(name).exists())
        || ["rules", "skills", "agents", "workflows"]
            .iter()
            .any(|name| home.join(name).is_dir())
        || documents
            .iter()
            .any(|dir| dir.join("Rules").is_dir() || dir.join("Workflows").is_dir())
        || !extensions.is_empty();
    if !installed {
        return None;
    }
    let mut out = Found::new(Source::Cline, &root(env));
    let found = &mut out;

    let state = read_object(found, &data.join("globalState.json"));
    let secrets = read_object(found, &data.join("secrets.json"));
    let providers = path_or(
        env,
        "CLINE_PROVIDER_SETTINGS_PATH",
        data.join("settings").join("providers.json"),
    );
    models(found, &providers, &state, &secrets);
    settings(found, &data, &state);

    let mcp = path_or(
        env,
        "CLINE_MCP_SETTINGS_PATH",
        data.join("settings").join("cline_mcp_settings.json"),
    );
    mcp_file(found, &mcp, &Scope::Home, Some("sse"));
    for dir in &extensions {
        let file = dir.join("settings").join("cline_mcp_settings.json");
        mcp_file(found, &file, &Scope::Home, Some("sse"));
    }

    for dir in documents.iter().map(|dir| dir.join("Rules")) {
        add_rules(found, &dir, &Scope::Home, "cline");
    }
    add_rules(found, &home.join("rules"), &Scope::Home, "cline");
    for dir in documents.iter().map(|dir| dir.join("Workflows")) {
        add_commands(found, &dir, &Scope::Home, false, &Default::default());
    }
    add_commands(
        found,
        &home.join("workflows"),
        &Scope::Home,
        false,
        &Default::default(),
    );
    drop_disabled(found, &disabled(&data, &state), 0);
    add_skills(found, &home.join("skills"), &Scope::Home);
    agents(found, &home.join("agents"), &Scope::Home);
    let shared = env.home.join(".agents").join("AGENTS.md");
    if shared.is_file() {
        add_context_file(found, &shared, &Scope::Home, "agents-shared.md", env);
    }
    for dir in [".claude", ".agents"] {
        let skills = env.home.join(dir).join("skills");
        if skills.is_dir() {
            found.in_place.push(InPlace {
                kind: Kind::Skills,
                path: skills,
            });
        }
    }
    for name in ["hooks", "plugins"] {
        if home.join(name).is_dir() {
            found.lossy(Kind::Settings, format!("Cline's {name} are not carried over"));
        }
    }

    if !extensions.is_empty() {
        found.lossy(
            Kind::Keys,
            "keys the VS Code extension keeps in the editor's secret storage cannot be read; add \
             them with `azazel login`",
        );
    }

    chats(env, found, &data, &extensions);
    super::scan_project(env, project, found);
    Some(out)
}

/// What Cline holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let before = found.files.len();
    let legacy = project.join(".clinerules");
    let ours = project.join(".cline");
    // A project that is the home directory would list the user's own things twice.
    let is_home = azazel_core::paths::canonical(&ours) == azazel_core::paths::canonical(&cline_dir(env));
    if legacy.exists() {
        // Azazel reads the file, or the Markdown files directly in the directory.
        found.in_place.push(InPlace {
            kind: Kind::Rules,
            path: legacy.clone(),
        });
        add_commands(
            found,
            &legacy.join("workflows"),
            &here,
            false,
            &Default::default(),
        );
        add_skills(found, &legacy.join("skills"), &here);
        nested_rules(found, &legacy, &here);
    }
    if !is_home {
        add_rules(found, &ours.join("rules"), &here, "cline");
        add_commands(found, &ours.join("workflows"), &here, false, &Default::default());
        add_skills(found, &ours.join("skills"), &here);
        agents(found, &ours.join("agents"), &here);
    }
    let data = data_dir(env);
    let state = std::fs::read_to_string(data.join("globalState.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let off = disabled(&data, &state);
    drop_disabled(found, &off, before);
    let kept = off
        .iter()
        .filter(|path| path.starts_with(&plain(&legacy)) && !path.contains("/workflows/"))
        .count();
    if kept > 0 {
        found.lossy(
            Kind::Rules,
            format!("{kept} rule files of .clinerules are turned off in Cline; azazel reads them in place"),
        );
    }
    for (dir, kind) in [(".claude", Kind::Skills), (".agents", Kind::Skills)] {
        let skills = project.join(dir).join("skills");
        if skills.is_dir() {
            found.in_place.push(InPlace { kind, path: skills });
        }
    }
    let instructions = project.join("AGENTS.md");
    if instructions.is_file() {
        found.in_place.push(InPlace {
            kind: Kind::Rules,
            path: instructions,
        });
    }
}

/// The rules in directories of `.clinerules`, which azazel does not look into.
fn nested_rules(found: &mut Found, dir: &Path, scope: &Scope) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() && !["workflows", "skills", "hooks"].contains(&name.as_str()) {
            add_rules(found, &entry.path(), scope, &format!("cline/{name}"));
        }
    }
}

/// A path as the keys of the toggle lists are compared.
fn plain(path: &Path) -> String {
    plain_text(&path.to_string_lossy())
}

fn plain_text(path: &str) -> String {
    let path = path.replace('\\', "/");
    match cfg!(windows) {
        true => path.to_lowercase(),
        false => path,
    }
}

/// The rule and workflow files the user turned off, from the global and workspace states.
fn disabled(data: &Path, state: &Map<String, Value>) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut collect = |state: &Map<String, Value>| {
        for (name, toggles) in state {
            if !name.ends_with("Toggles") {
                continue;
            }
            for (path, on) in toggles.as_object().into_iter().flatten() {
                if on == &Value::Bool(false) {
                    out.insert(plain_text(path));
                }
            }
        }
    };
    collect(state);
    for entry in std::fs::read_dir(data.join("workspaces"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if let Ok(text) = std::fs::read_to_string(entry.path().join("workspaceState.json"))
            && let Ok(state) = serde_json::from_str(&text)
        {
            collect(&state);
        }
    }
    out
}

/// Leaves out the files from `start` on that are turned off.
fn drop_disabled(found: &mut Found, off: &HashSet<String>, start: usize) {
    let later = found.files.split_off(start);
    for item in later {
        if off.contains(&plain(&item.from)) {
            found.lossy(
                item.kind,
                format!("{}: turned off in Cline; left out", item.from.display()),
            );
        } else {
            found.files.push(item);
        }
    }
}

/// The object a JSON file holds; empty when there is none.
fn read_object(found: &mut Found, file: &Path) -> Map<String, Value> {
    match read_json(found, file) {
        Some(Value::Object(map)) => map,
        Some(_) => {
            found.problem(file, "not a JSON object");
            Map::new()
        }
        None => Map::new(),
    }
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

// ---------------------------------------------------------------- providers

/// Adds what one provider of Cline is reached with. Returns azazel's id for it, or `None`
/// when azazel has no such provider and no address to make one of.
fn connect(
    found: &mut Found,
    theirs: &str,
    base: Option<&str>,
    key: Option<&str>,
    model: Option<&str>,
    origin: &str,
) -> Option<String> {
    let id = match theirs {
        "openai-native" => "openai".to_string(),
        other => provider_id(other),
    };
    let builtin = presets::is_builtin(&id);
    if !builtin && base.is_none() {
        found.lossy(
            Kind::Models,
            format!("{origin}: azazel has no provider `{theirs}`; it is left out"),
        );
        return None;
    }
    if let Some(base) = base
        && !found.providers.iter().any(|known| known.id == id)
    {
        let mut base = base.trim_end_matches('/').to_string();
        if matches!(id.as_str(), "ollama" | "lmstudio") && !base.ends_with("/v1") {
            base.push_str("/v1");
        }
        let models = match model {
            Some(model) if !builtin => vec![(model.to_string(), ModelOverride::default())],
            _ => Vec::new(),
        };
        found.providers.push(Provider {
            id: id.clone(),
            settings: ProviderSettings {
                api: (!builtin).then_some(WireApi::OpenAiChat),
                base_url: Some(base),
                ..ProviderSettings::default()
            },
            models,
        });
    }
    if let Some(key) = key
        && !found.keys.iter().any(|known| known.provider == id)
    {
        found.keys.push(Key {
            provider: id.clone(),
            key: Secret::new(key),
            origin: origin.to_string(),
        });
    }
    Some(id)
}

fn role(found: &mut Found, name: &str, provider: &str, model: &str) {
    if !found.roles.iter().any(|role| role.name == name) {
        found.roles.push(Role {
            name: name.to_string(),
            chain: vec![format!("{provider}/{model}")],
        });
    }
}

fn login(found: &mut Found, provider: &str) {
    if !found.logins.iter().any(|known| known.provider == provider) {
        found.logins.push(Login {
            provider: provider.to_string(),
            who: None,
        });
    }
}

/// The names the older state gives a provider's secret, address and model id.
const STATE_PROVIDERS: [(&str, &str, &str, &str); 24] = [
    // (provider, secret, base URL, model id suffix)
    ("anthropic", "apiKey", "anthropicBaseUrl", "ApiModelId"),
    ("openrouter", "openRouterApiKey", "", "OpenRouterModelId"),
    ("openai-native", "openAiNativeApiKey", "", "ApiModelId"),
    ("openai", "openAiApiKey", "openAiBaseUrl", "OpenAiModelId"),
    ("gemini", "geminiApiKey", "geminiBaseUrl", "ApiModelId"),
    ("deepseek", "deepSeekApiKey", "", "ApiModelId"),
    ("groq", "groqApiKey", "", "GroqModelId"),
    ("xai", "xaiApiKey", "", "ApiModelId"),
    ("mistral", "mistralApiKey", "", "ApiModelId"),
    ("together", "togetherApiKey", "", "TogetherModelId"),
    ("fireworks", "fireworksApiKey", "", "FireworksModelId"),
    ("moonshot", "moonshotApiKey", "", "ApiModelId"),
    ("zai", "zaiApiKey", "", "ApiModelId"),
    ("cerebras", "cerebrasApiKey", "", "ApiModelId"),
    ("baseten", "basetenApiKey", "", "BasetenModelId"),
    ("sambanova", "sambanovaApiKey", "", "ApiModelId"),
    ("nebius", "nebiusApiKey", "", "ApiModelId"),
    ("huggingface", "huggingFaceApiKey", "", "HuggingFaceModelId"),
    (
        "vercel-ai-gateway",
        "vercelAiGatewayApiKey",
        "",
        "VercelAiGatewayModelId",
    ),
    ("requesty", "requestyApiKey", "requestyBaseUrl", "RequestyModelId"),
    ("litellm", "liteLlmApiKey", "liteLlmBaseUrl", "LiteLlmModelId"),
    ("minimax", "minimaxApiKey", "", "ApiModelId"),
    ("ollama", "ollamaApiKey", "ollamaBaseUrl", "OllamaModelId"),
    ("lmstudio", "", "lmStudioBaseUrl", "LmStudioModelId"),
];

/// `providers.json` of the current data directory, then the older state and secrets.
fn models(found: &mut Found, file: &Path, state: &Map<String, Value>, secrets: &Map<String, Value>) {
    let current = read_object(found, file);
    let last = text(&current, "lastUsedProvider").unwrap_or_default();
    for (name, entry) in current
        .get("providers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let Some(settings) = entry.get("settings").and_then(Value::as_object) else {
            found.problem(file, format!("provider {name}: no `settings`"));
            continue;
        };
        let auth = settings.get("auth").and_then(Value::as_object);
        let signed_in = auth
            .is_some_and(|auth| text(auth, "accessToken").is_some() || text(auth, "refreshToken").is_some());
        // Cline's own service is an account, not a provider azazel can reach.
        if name == "cline" {
            login(found, "cline");
            continue;
        }
        let key = text(settings, "apiKey").or_else(|| auth.and_then(|auth| text(auth, "apiKey")));
        let model = text(settings, "model");
        let origin = format!("providers.json ({name})");
        let id = connect(found, name, text(settings, "baseUrl"), key, model, &origin);
        if signed_in {
            login(found, &id.clone().unwrap_or_else(|| name.clone()));
        }
        if let (Some(id), Some(model)) = (&id, model)
            && name == last
        {
            role(found, "default", id, model);
        }
        let other: Vec<&str> = settings
            .keys()
            .map(String::as_str)
            .filter(|key| !["provider", "apiKey", "auth", "model", "baseUrl"].contains(key))
            .collect();
        if !other.is_empty() {
            found.lossy(
                Kind::Models,
                format!("provider {name}: {} not carried over", other.join(", ")),
            );
        }
    }

    for mode in ["act", "plan"] {
        let Some(theirs) = text(state, &format!("{mode}ModeApiProvider")) else {
            continue;
        };
        if theirs == "cline" {
            continue;
        }
        let row = STATE_PROVIDERS.iter().find(|row| row.0 == theirs);
        let suffix = row.map_or("ApiModelId", |row| row.3);
        let model = text(state, &format!("{mode}Mode{suffix}"))
            .or_else(|| text(state, &format!("{mode}ModeApiModelId")));
        // In the older state `openai` means any OpenAI-compatible server.
        let name = match theirs {
            "openai" => "openai-compatible",
            other => other,
        };
        let base = row.and_then(|row| text(state, row.2));
        let key = row.and_then(|row| text(secrets, row.1));
        let origin = format!("the {mode} mode's settings ({theirs})");
        let id = connect(found, name, base, key, model, &origin);
        if let (Some(id), Some(model)) = (id, model) {
            let name = if mode == "act" { "default" } else { "plan" };
            role(found, name, &id, model);
        }
    }

    // Keys of providers that neither mode uses now.
    for (theirs, secret, base, _) in STATE_PROVIDERS {
        let Some(key) = text(secrets, secret) else {
            continue;
        };
        let name = if theirs == "openai" {
            "openai-compatible"
        } else {
            theirs
        };
        connect(
            found,
            name,
            text(state, base),
            Some(key),
            None,
            &format!("secrets.json ({secret})"),
        );
    }
    let mut unknown = Vec::new();
    for name in secrets.keys() {
        if name.contains("clineAccountId") || name == "clineApiKey" {
            login(found, "cline");
        } else if name.starts_with("openai-codex") {
            login(found, "openai-codex");
        } else if !STATE_PROVIDERS.iter().any(|row| row.1 == name) {
            unknown.push(name.as_str());
        }
    }
    if !unknown.is_empty() {
        found.lossy(
            Kind::Keys,
            format!("secrets.json: {} not carried over", unknown.join(", ")),
        );
    }
}

/// Names every setting that stays behind.
fn settings(found: &mut Found, data: &Path, state: &Map<String, Value>) {
    let used = |key: &str| {
        key.starts_with("actMode")
            || key.starts_with("planMode")
            || key.ends_with("Toggles")
            || STATE_PROVIDERS.iter().any(|row| row.2 == key)
    };
    if state.contains_key("autoApprovalSettings") {
        found.lossy(
            Kind::Settings,
            "autoApprovalSettings is not carried over; azazel keeps asking",
        );
    }
    let left: Vec<&str> = state
        .keys()
        .map(String::as_str)
        .filter(|key| !used(key) && *key != "autoApprovalSettings")
        .collect();
    if !left.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("globalState.json: {} not carried over", left.join(", ")),
        );
    }
    let global = read_object(found, &data.join("settings").join("global-settings.json"));
    if !global.is_empty() {
        let names: Vec<&str> = global.keys().map(String::as_str).collect();
        found.lossy(
            Kind::Settings,
            format!("global-settings.json: {} not carried over", names.join(", ")),
        );
    }
}

// ---------------------------------------------------------------- MCP

/// A file with a `mcpServers` table. `url_kind` is the transport of an address that names none.
/// A server already listed for the scope stays as it is.
pub(super) fn mcp_file(found: &mut Found, file: &Path, scope: &Scope, url_kind: Option<&str>) {
    let Some(value) = read_json(found, file) else {
        return;
    };
    let Some(servers) = value.get("mcpServers").and_then(Value::as_object) else {
        found.problem(file, "no `mcpServers` table");
        return;
    };
    for (name, entry) in servers {
        let Some(mut entry) = entry.as_object().cloned() else {
            found.problem(file, format!("server {name}: not a table"));
            continue;
        };
        if found
            .servers
            .iter()
            .any(|known| &known.name == name && &known.scope == scope)
        {
            continue;
        }
        if let Some(Value::Object(transport)) = entry.remove("transport") {
            entry.extend(transport);
        }
        if !entry.contains_key("type")
            && let Some(kind) = entry.get("transportType").cloned()
        {
            entry.insert("type".to_string(), kind);
        }
        if let Some(kind) = url_kind
            && !entry.contains_key("type")
            && entry.contains_key("url")
        {
            entry.insert("type".to_string(), kind.into());
        }
        if let Some(tools) = entry.get("disabledTools").cloned() {
            entry.insert("excludeTools".to_string(), tools);
        }
        let timeout = entry
            .get("timeout")
            .and_then(Value::as_u64)
            .filter(|seconds| *seconds > 0);
        const KNOWN: [&str; 12] = [
            "command",
            "args",
            "env",
            "cwd",
            "url",
            "headers",
            "type",
            "transportType",
            "disabled",
            "timeout",
            "disabledTools",
            "excludeTools",
        ];
        let left: Vec<&str> = entry
            .iter()
            .filter(|(key, value)| {
                !KNOWN.contains(&key.as_str()) && value.as_array().is_none_or(|list| !list.is_empty())
            })
            .map(|(key, _)| key.as_str())
            .collect();
        if !left.is_empty() {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: {} not carried over", left.join(", ")),
            );
        }
        found.servers.push(Server {
            scope: scope.clone(),
            name: name.clone(),
            entry: entry.into(),
            timeout,
        });
    }
}

// ---------------------------------------------------------------- agents

/// Adds an agent definition. `tools` of `None` is every tool, so a source that limits them
/// must always pass a list.
pub(super) fn add_agent<'a>(
    found: &'a mut Found,
    file: &Path,
    scope: &Scope,
    name: &str,
    description: &str,
    tools: Option<Vec<&str>>,
    body: &str,
) -> Option<&'a mut FileItem> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        found.lossy(
            Kind::Agents,
            format!("{}: `{name}` is no agent name; left out", file.display()),
        );
        return None;
    }
    let mut meta = Map::new();
    meta.insert("name".to_string(), name.into());
    meta.insert("description".to_string(), description.into());
    if let Some(tools) = tools {
        meta.insert("tools".to_string(), json!(tools));
    }
    let text = with_frontmatter(&meta, body);
    if let Err(why) = azazel_core::agents::parse_def(file, &text, azazel_core::agents::DefSource::Home) {
        found.lossy(
            Kind::Agents,
            format!("agent {name}: not a definition azazel can use: {why}"),
        );
        return None;
    }
    found.files.push(FileItem {
        kind: Kind::Agents,
        scope: scope.clone(),
        from: file.to_path_buf(),
        to: Path::new("agents").join(format!("{name}.md")),
        body: Body::Text(text),
        notes: Vec::new(),
    });
    found.files.last_mut()
}

/// Cline's configured agents: YAML frontmatter and a system prompt in a `.yml` file.
fn agents(found: &mut Found, dir: &Path, scope: &Scope) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"))
        })
        .collect();
    files.sort();
    for file in files {
        let Some(content) = read_text(found, &file) else {
            continue;
        };
        let parsed = azazel_core::frontmatter::split(&content)
            .and_then(|(yaml, body)| Some((azazel_core::frontmatter::parse(yaml).ok()?, body)));
        let Some((meta, body)) = parsed else {
            found.problem(&file, "no readable frontmatter");
            continue;
        };
        let Some(name) = text(&meta, "name") else {
            found.problem(&file, "no `name`");
            continue;
        };
        let name = name.trim().replace(' ', "-").to_ascii_lowercase();
        let mut notes = Vec::new();
        let tools = match meta.get("tools") {
            None => None,
            // Only a list that is not there means every tool.
            Some(Value::Null) => {
                found.problem(&file, "`tools` is empty; the agent is left out");
                continue;
            }
            Some(tools) => {
                let written: Vec<&str> = match tools {
                    Value::String(list) => list.split(',').map(str::trim).collect(),
                    Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
                    _ => Vec::new(),
                };
                let mut mapped: Vec<&str> = Vec::new();
                let mut left = Vec::new();
                for tool in written {
                    let ours: &[&str] = match tool {
                        "read_files" => &["read"],
                        "search_codebase" => &["grep", "glob"],
                        "run_commands" => &["shell"],
                        "fetch_web_content" => &["web_fetch"],
                        "apply_patch" => &["patch"],
                        "editor" => &["write", "edit"],
                        "skills" => &["skill"],
                        "ask_question" => &["ask_user"],
                        other => {
                            left.push(other);
                            &[]
                        }
                    };
                    mapped.extend(ours);
                }
                if !left.is_empty() {
                    notes.push(format!("tools dropped: {}", left.join(", ")));
                }
                if mapped.is_empty() {
                    found.lossy(
                        Kind::Agents,
                        format!("agent {name}: azazel has none of its tools; left out"),
                    );
                    continue;
                }
                Some(mapped)
            }
        };
        let other: Vec<&str> = meta
            .keys()
            .map(String::as_str)
            .filter(|key| !["name", "description", "tools"].contains(key))
            .collect();
        if !other.is_empty() {
            notes.push(format!("frontmatter dropped: {}", other.join(", ")));
        }
        let description = text(&meta, "description").unwrap_or(&name).to_string();
        if let Some(item) = add_agent(found, &file, scope, &name, &description, tools, body) {
            item.notes = notes;
        }
    }
}

// ---------------------------------------------------------------- chats

/// Whether an id from a file is one file name, so that it cannot lead out of its directory.
pub(super) fn plain_id(id: &str) -> bool {
    let mut parts = Path::new(id).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None))
}

/// The conversations below `root`, each once however the links between them run.
pub(super) fn descendants(root: &str, mut children: impl FnMut(&str) -> Vec<String>) -> Vec<String> {
    let mut seen = HashSet::from([root.to_string()]);
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    let mut current = root.to_string();
    loop {
        out.extend(
            children(&current)
                .into_iter()
                .filter(|child| seen.insert(child.clone())),
        );
        let Some(next) = out.get(at) else {
            return out;
        };
        current = next.clone();
        at += 1;
    }
}

/// Which of `ids` are the user's own conversations; the others belong under one of those.
/// `children` links only conversations of `ids`. Conversations whose links form a circle are
/// not lost: one of them leads it.
pub(super) fn top_level<'a>(ids: &'a [String], children: &HashMap<String, Vec<String>>) -> HashSet<&'a str> {
    let below: HashSet<&str> = children.values().flatten().map(String::as_str).collect();
    let mut tops = HashSet::new();
    let mut reached: HashSet<String> = HashSet::new();
    let first = ids.iter().filter(|id| !below.contains(id.as_str()));
    for id in first.chain(ids.iter()) {
        if reached.contains(id) {
            continue;
        }
        tops.insert(id.as_str());
        reached.insert(id.clone());
        reached.extend(descendants(id, |id| {
            children.get(id).cloned().unwrap_or_default()
        }));
    }
    tops
}

/// The sessions database first, then the task lists of the data directory and of the
/// extension's older storage; a task id is listed once.
fn chats(env: &Env, found: &mut Found, data: &Path, extensions: &[PathBuf]) {
    let mut seen = HashSet::new();
    let mut missing = HashSet::new();
    let database = path_or(env, "CLINE_DB_DATA_DIR", data.join("db")).join("sessions.db");
    let sessions = path_or(env, "CLINE_SESSION_DATA_DIR", data.join("sessions"));
    if database.is_file() {
        db::list(found, &database, &sessions, &mut seen, &mut missing);
    } else if sessions.is_dir() {
        found.lossy(
            Kind::Chats,
            "the sessions directory has no sessions.db beside it; its sessions are not read",
        );
    }
    for base in std::iter::once(data).chain(extensions.iter().map(PathBuf::as_path)) {
        let index = base.join("state").join("taskHistory.json");
        let Some(value) = read_json(found, &index) else {
            continue;
        };
        let Some(list) = value.as_array() else {
            found.problem(&index, "not a list of tasks");
            continue;
        };
        for (row, item) in list.iter().enumerate() {
            let Some(id) = item["id"].as_str().filter(|id| plain_id(id)) else {
                found.problem(&index, format!("entry {}: no usable `id`", row + 1));
                continue;
            };
            let file = base.join("tasks").join(id).join("api_conversation_history.json");
            if !file.is_file() {
                missing.insert(id.to_string());
                continue;
            }
            if !seen.insert(id.to_string()) {
                continue;
            }
            found.chats.push(ChatRef {
                file,
                id: id.to_string(),
                cwd: item["cwdOnTaskInitialization"]
                    .as_str()
                    .filter(|dir| !dir.is_empty())
                    .map(PathBuf::from),
                title: item["task"].as_str().and_then(title),
            });
        }
    }
    note_missing(found, &missing, &seen);
    let unlisted = std::iter::once(data)
        .chain(extensions.iter().map(PathBuf::as_path))
        .flat_map(|base| std::fs::read_dir(base.join("tasks")).into_iter().flatten())
        .flatten()
        .filter(|entry| entry.path().join("api_conversation_history.json").is_file())
        .filter(|entry| !seen.contains(&*entry.file_name().to_string_lossy()))
        .count();
    if unlisted > 0 {
        found.lossy(
            Kind::Chats,
            format!("{unlisted} tasks are in no task list, so their directory is not known; left out"),
        );
    }
}

/// Names how many listed chats have no transcript anywhere.
pub(super) fn note_missing(found: &mut Found, missing: &HashSet<String>, seen: &HashSet<String>) {
    let count = missing.difference(seen).count();
    if count > 0 {
        found.lossy(
            Kind::Chats,
            format!("{count} listed chats have no transcript file; left out"),
        );
    }
}

pub(super) fn title(written: &str) -> Option<String> {
    spoken(written).as_deref().and_then(title_of)
}

/// The inside of `text` when all of it is one `<tag>` element.
fn wrapped<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    text.strip_prefix(&format!("<{tag}>"))?
        .strip_suffix(&format!("</{tag}>"))
        .map(str::trim)
}

/// What Cline sends on its own after the user approves a plan.
const APPROVED: &str = "The user approved switching to act mode. Continue with the approved plan now.";

/// `text` without the wrappers around what the user typed.
fn unwrapped(written: &str) -> String {
    let mut text = written.trim().to_string();
    loop {
        if let Some(rest) = text.strip_prefix("<mode_notice>")
            && let Some((_, rest)) = rest.split_once("</mode_notice>")
        {
            text = rest.trim().to_string();
        } else if let Some((head, rest)) = text.split_once('>')
            && head.starts_with("<user_input mode=")
            && let Some((inner, after)) = rest.split_once("</user_input>")
        {
            text = format!("{inner}{after}").trim().to_string();
        } else {
            return text;
        }
    }
}

/// What the user said in a text block of theirs, without what the extension wrote around it.
/// `None` for a block that is all the extension's.
pub(super) fn spoken(written: &str) -> Option<String> {
    let text = unwrapped(written);
    let text = text.as_str();
    // What the user added when they resumed a task sits inside the extension's own text.
    let resumed = [
        "[TASK RESUMPTION]",
        "New instructions for task continuation:",
        "New message to respond to with plan_mode_respond",
    ]
    .iter()
    .any(|start| text.starts_with(start));
    if resumed {
        let said = text
            .split_once("<user_message>")
            .and_then(|(_, rest)| rest.rsplit_once("</user_message>"))
            .map(|(said, _)| said.trim().to_string());
        if said.is_some() || text.starts_with("[TASK RESUMPTION]") {
            return said.filter(|said| !said.is_empty());
        }
    }
    if text.is_empty()
        || text == APPROVED
        || text.starts_with("<hook_context")
        || wrapped(text, "environment_details").is_some()
        || wrapped(text, "system-reminder").is_some()
    {
        return None;
    }
    let inner = ["task", "user_message", "feedback"]
        .iter()
        .find_map(|tag| wrapped(text, tag));
    Some(inner.unwrap_or(text).to_string()).filter(|said| !said.is_empty())
}

/// A text, picture or attached file of a message.
fn part(part: &Value) -> Option<Block> {
    match part["type"].as_str()? {
        "text" => part["text"].as_str().map(Block::text),
        "image" => {
            let source = &part["source"];
            Some(Block::Image {
                mime: source["media_type"]
                    .as_str()
                    .or_else(|| part["mediaType"].as_str())?
                    .to_string(),
                data: source["data"]
                    .as_str()
                    .or_else(|| part["data"].as_str())?
                    .to_string(),
            })
        }
        "file" => Some(Block::text(format!(
            "<file_content path=\"{}\">\n{}\n</file_content>",
            part["path"].as_str()?,
            part["content"].as_str()?
        ))),
        _ => None,
    }
}

fn parts(content: &Value) -> Vec<Block> {
    match content {
        Value::String(text) => vec![Block::text(text.as_str())],
        Value::Array(list) => list.iter().filter_map(part).collect(),
        _ => Vec::new(),
    }
}

fn joined(content: &Value) -> String {
    parts(content)
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => spoken(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The turns of a list of messages in the Anthropic shape, as both programs keep them.
pub(super) fn read_messages(messages: &[Value], chat: &mut Chat) {
    let mut thinking: Vec<Block> = Vec::new();
    let mut unknown = 0;
    for message in messages {
        let at = time_of(message.get("ts"));
        chat.created = chat.created.or(at);
        let turn = |kind| Turn { at, kind };
        if message["isTruncationMarker"] == true {
            continue;
        }
        let summary = message["metadata"]["kind"] == "compaction_summary";
        if summary || message["isSummary"] == true {
            let summary = match message["metadata"]["summary"].as_str() {
                Some(text) => text.to_string(),
                None => joined(&message["content"]),
            };
            chat.turns.push(turn(TurnKind::Compaction {
                summary,
                tokens_before: 0,
                kept: 0,
            }));
            continue;
        }
        // Roo keeps the reasoning of some providers as an entry of its own.
        if message["type"] == "reasoning" {
            if let Some(text) = message["text"].as_str().filter(|text| !text.is_empty()) {
                thinking.push(Block::Thinking {
                    text: text.to_string(),
                    signature: None,
                    redacted: false,
                });
            }
            continue;
        }
        let content = &message["content"];
        match message["role"].as_str() {
            Some("user") => {
                // Reasoning that got no reply does not belong to a later one.
                thinking.clear();
                let mut said = Vec::new();
                for block in content.as_array().into_iter().flatten() {
                    if block["type"] == "tool_result"
                        && let Some(id) = block["tool_use_id"].as_str()
                    {
                        chat.turns.push(turn(TurnKind::ToolResult {
                            call_id: id.to_string(),
                            content: parts(&block["content"]),
                            is_error: block["is_error"] == true,
                        }));
                    } else if let Some(block) = part(block) {
                        said.push(block);
                    } else {
                        unknown += 1;
                    }
                }
                if let Some(text) = content.as_str() {
                    said.push(Block::text(text));
                }
                let said: Vec<Block> = said
                    .into_iter()
                    .filter_map(|block| match block {
                        Block::Text { text } => spoken(&text).map(Block::text),
                        other => Some(other),
                    })
                    .collect();
                if !said.is_empty() {
                    chat.turns.push(turn(TurnKind::User(said)));
                }
            }
            Some("assistant") => {
                let mut blocks = std::mem::take(&mut thinking);
                if let Some(text) = content.as_str() {
                    blocks.push(Block::text(text));
                }
                for block in content.as_array().into_iter().flatten() {
                    let field = |key: &str| block.get(key).and_then(Value::as_str);
                    let read = match field("type") {
                        Some("thinking") => Some(Block::Thinking {
                            text: field("thinking").unwrap_or_default().to_string(),
                            signature: field("signature").filter(|s| !s.is_empty()).map(str::to_string),
                            redacted: false,
                        }),
                        Some("reasoning") => match field("text").filter(|text| !text.is_empty()) {
                            Some(text) => Some(Block::Thinking {
                                text: text.to_string(),
                                signature: None,
                                redacted: false,
                            }),
                            None => continue,
                        },
                        Some("redacted_thinking") => field("data").map(|data| Block::Thinking {
                            text: String::new(),
                            signature: Some(data.to_string()),
                            redacted: true,
                        }),
                        Some("tool_use") => {
                            field("id").zip(field("name")).map(|(id, name)| Block::ToolCall {
                                id: id.to_string(),
                                name: name.to_string(),
                                input: block.get("input").cloned().unwrap_or_else(|| json!({})),
                                signature: None,
                            })
                        }
                        _ => part(block),
                    };
                    match read {
                        Some(block) => blocks.push(block),
                        None => unknown += 1,
                    }
                }
                let info = &message["modelInfo"];
                let named = |keys: [&str; 2]| keys.iter().find_map(|key| info[*key].as_str());
                let model = named(["providerId", "provider"])
                    .zip(named(["modelId", "id"]))
                    .map(|(provider, model)| (provider_id(provider), model.to_string()));
                let metrics = &message["metrics"];
                let count = |key: &str| metrics[key].as_u64().unwrap_or_default();
                chat.turns.push(turn(TurnKind::Assistant {
                    api: model.as_ref().and_then(|(provider, _)| api_of_provider(provider)),
                    model,
                    blocks,
                    usage: Usage {
                        input: count("inputTokens"),
                        output: count("outputTokens"),
                        cache_read: count("cacheReadTokens"),
                        cache_write: count("cacheWriteTokens"),
                        cost_usd: metrics["cost"].as_f64(),
                        ..Usage::default()
                    },
                    failed: false,
                }));
            }
            _ => unknown += 1,
        }
    }
    if unknown > 0 {
        chat.dropped
            .push(format!("{unknown} parts of a kind azazel does not read"));
    }
}

/// The messages of a transcript: a list, or an object that holds one under `messages`.
pub(super) fn transcript(file: &Path) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let mut value: Value = serde_json::from_str(&text).map_err(|e| format!("not valid JSON: {e}"))?;
    let list = match value.is_array() {
        true => value,
        false => value.get_mut("messages").map(Value::take).unwrap_or_default(),
    };
    match list {
        Value::Array(list) => Ok(list),
        _ => Err("it has no list of messages".to_string()),
    }
}

/// A listed chat and its sub-agents, each from its own transcript.
pub fn read_chat(found: &Found, reference: &ChatRef) -> Result<Chat, String> {
    let one = |reference: &ChatRef| -> Result<Chat, String> {
        let mut chat = Chat {
            id: reference.id.clone(),
            title: reference.title.clone(),
            cwd: reference.cwd.clone(),
            ..Chat::default()
        };
        read_messages(&transcript(&reference.file)?, &mut chat);
        Ok(chat)
    };
    let mut chat = one(reference)?;
    for agent in found.sub_chats.get(&reference.id).into_iter().flatten() {
        match one(agent) {
            Ok(read) => chat.agents.push((agent.id.clone(), read)),
            Err(why) => chat.dropped.push(format!("a sub-agent: {why}")),
        }
    }
    Ok(chat)
}

/// Lists the conversations of `all` that are the user's own, and under each the ones that
/// `children` puts below it.
pub(super) fn list_chats(found: &mut Found, all: Vec<ChatRef>, children: &HashMap<String, Vec<String>>) {
    let ids: Vec<String> = all.iter().map(|chat| chat.id.clone()).collect();
    let tops = top_level(&ids, children);
    let by_id: HashMap<&str, &ChatRef> = all.iter().map(|chat| (chat.id.as_str(), chat)).collect();
    for chat in all.iter().filter(|chat| tops.contains(chat.id.as_str())) {
        let below: Vec<ChatRef> = descendants(&chat.id, |id| children.get(id).cloned().unwrap_or_default())
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).map(|chat| (*chat).clone()))
            .collect();
        if !below.is_empty() {
            found.sub_chats.insert(chat.id.clone(), below);
        }
        found.chats.push(chat.clone());
    }
}

#[cfg(not(feature = "memory"))]
mod db {
    use super::*;

    pub fn list(found: &mut Found, _: &Path, _: &Path, _: &mut HashSet<String>, _: &mut HashSet<String>) {
        found.lossy(
            Kind::Chats,
            "sessions.db is not read: this build of azazel cannot open SQLite files",
        );
    }
}

#[cfg(feature = "memory")]
mod db {
    use super::super::sqlite::{column, columns, open_database};
    use super::*;

    struct Row {
        id: String,
        parent: Option<String>,
        cwd: Option<String>,
        title: Option<String>,
        messages: PathBuf,
    }

    /// Every row of `sessions`; a row that cannot be read is an error of its own. The
    /// transcript of a row that names none is looked for in `sessions`.
    fn rows(file: &Path, sessions: &Path) -> Result<Vec<Result<Row, String>>, String> {
        let conn = open_database(file)?;
        let known = columns(&conn, "sessions");
        let fields = [
            "session_id",
            "parent_session_id",
            "cwd",
            "workspace_root",
            "prompt",
            "metadata_json",
            "messages_path",
        ]
        .map(|name| column(&known, name))
        .join(", ");
        let order = match known.contains("started_at") {
            true => "started_at",
            false => "rowid",
        };
        let mut statement = conn
            .prepare(&format!("SELECT {fields} FROM sessions ORDER BY {order}"))
            .map_err(|e| e.to_string())?;
        let read = |row: &rusqlite::Row<'_>| -> rusqlite::Result<Row> {
            let id: String = row.get(0)?;
            let text = |at: usize| -> rusqlite::Result<Option<String>> {
                Ok(row.get::<_, Option<String>>(at)?.filter(|text| !text.is_empty()))
            };
            let metadata: Value = text(5)?
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            let messages = text(6)?
                .map(PathBuf::from)
                .filter(|path| path.is_file())
                .unwrap_or_else(|| sessions.join(&id).join(format!("{id}.messages.json")));
            Ok(Row {
                parent: text(1)?,
                cwd: text(2)?.or(text(3)?),
                title: metadata["title"].as_str().map(str::to_string).or(text(4)?),
                messages,
                id,
            })
        };
        let rows = statement
            .query_map([], |row| Ok(read(row)))
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .map(|row| row.map_err(|e| e.to_string()))
            .collect();
        Ok(rows)
    }

    pub fn list(
        found: &mut Found,
        file: &Path,
        sessions: &Path,
        seen: &mut HashSet<String>,
        missing: &mut HashSet<String>,
    ) {
        let read = match rows(file, sessions) {
            Ok(read) => read,
            Err(why) => return found.problem(file, why),
        };
        let mut rows = Vec::new();
        for row in read {
            match row {
                Ok(row) if !plain_id(&row.id) => found.problem(file, "a session with no usable id"),
                Ok(row) if !row.messages.is_file() => {
                    missing.insert(row.id);
                }
                Ok(row) => rows.push(row),
                Err(why) => found.problem(file, format!("a session: {why}")),
            }
        }
        seen.extend(rows.iter().map(|row| row.id.clone()));
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for row in &rows {
            if let Some(parent) = row.parent.as_ref().filter(|parent| seen.contains(*parent)) {
                children.entry(parent.clone()).or_default().push(row.id.clone());
            }
        }
        let all = rows
            .into_iter()
            .map(|row| ChatRef {
                title: row.title.as_deref().and_then(title),
                cwd: row.cwd.map(PathBuf::from),
                file: row.messages,
                id: row.id,
            })
            .collect();
        list_chats(found, all, &children);
    }
}
