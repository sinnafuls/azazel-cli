//! Qwen Code: `~/.qwen` (`settings.json`, `.env`, skills, commands, agents, rules, `QWEN.md`),
//! and the chats and memories of each project under `projects/`. It grew out of Gemini CLI;
//! what the two lay out the same way is read by [`super::gemini`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use azazel_ai::providers::presets;
use azazel_ai::{Block, Usage};
use azazel_core::paths::canonical;
use serde_json::{Map, Value, json};

use super::convert::{
    Env, Providers, add_agents, add_rules, add_skills, api_of_provider, env_lines, pi_providers, provider_id,
    provider_of_variable, read_text, time_of, title_of,
};
use super::gemini::{
    add_context_files, add_memories, add_servers, add_toml_commands, approval_mode, blocks_of, context_names,
    note_left_out, parts_of, resolved, response_of, settings_file, sha256_hex, text_at, text_of_parts,
};
use super::model::{
    Chat, ChatRef, Found, InPlace, Key, Kind, Login, Role, Scope, Secret, Source, Turn, TurnKind,
};
use super::pi;

const CONTEXT_FILES: [&str; 2] = ["QWEN.md", "AGENTS.md"];

/// Qwen Code's home: `QWEN_HOME`, else `~/.qwen`.
pub fn root(env: &Env) -> PathBuf {
    env.dir("QWEN_HOME", ".qwen")
}

/// `dir` with a leading `~` as the user's home.
fn expanded(env: &Env, dir: &str) -> PathBuf {
    match dir.strip_prefix("~/").or_else(|| dir.strip_prefix("~\\")) {
        Some(below) => env.home.join(below),
        None => PathBuf::from(dir),
    }
}

/// Where the chats and memories are: `QWEN_RUNTIME_DIR`, else `advanced.runtimeOutputDir`, else
/// the home.
fn runtime_dir(env: &Env, settings: &Value) -> PathBuf {
    env.var("QWEN_RUNTIME_DIR")
        .or_else(|| text_at(settings, &["advanced", "runtimeOutputDir"]))
        .map(|dir| expanded(env, dir))
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| root(env))
}

/// The name of a project's directory of chats.
fn sanitized(path: &str) -> String {
    let path = match cfg!(windows) {
        true => path.to_lowercase(),
        false => path.to_string(),
    };
    // One `-` for each UTF-16 unit, as the regex it comes from counts them.
    path.encode_utf16()
        .map(|unit| match char::from_u32(u32::from(unit)) {
            Some(c) if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect()
}

/// The name of a project's directory of memories: the chats' name and a hash of the path.
fn project_key(path: &str) -> String {
    let mut name: String = sanitized(path).chars().take(120).collect();
    if name.is_empty() {
        name.push_str("root");
    }
    let hashed = match cfg!(windows) {
        true => path.to_lowercase(),
        false => path.to_string(),
    };
    format!("{name}-{}", &sha256_hex(&hashed)[..16])
}

// ---------------------------------------------------------------- settings

/// The wire format a protocol of Qwen Code stands for, in the words of a pi `models.json`.
fn wire_name(protocol: &str) -> Option<&'static str> {
    match protocol {
        "openai" => Some("openai-completions"),
        "openai-responses" => Some("openai-responses"),
        "anthropic" => Some("anthropic-messages"),
        "gemini" => Some("google-generative-ai"),
        _ => None,
    }
}

fn is_variable(name: &str) -> bool {
    name.len() > 2
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The variables of `settings.json` (`env`) and of the `.env` file, with where each is from. The
/// `.env` file wins, as it does in Qwen Code.
fn variables(
    found: &mut Found,
    env: &Env,
    root: &Path,
    settings: &Value,
) -> BTreeMap<String, (String, &'static str)> {
    let mut out: BTreeMap<String, (String, &'static str)> = BTreeMap::new();
    for (name, value) in settings["env"].as_object().into_iter().flatten() {
        if let Some(value) = value.as_str().filter(|value| !value.is_empty()) {
            out.insert(name.clone(), (value.to_string(), "settings.json env"));
        }
    }
    let ours = root.join(".env");
    let (file, origin) = match ours.is_file() {
        true => (ours, ".qwen/.env"),
        false => (env.home.join(".env"), "~/.env"),
    };
    for (name, value) in read_text(found, &file)
        .map(|text| env_lines(&text))
        .unwrap_or_default()
    {
        // The home's own `.env` is the user's: only keys of Qwen Code's providers are taken.
        let named = settings["modelProviders"]
            .as_object()
            .into_iter()
            .flatten()
            .flat_map(|(_, models)| models.as_array().into_iter().flatten())
            .any(|model| model["envKey"] == name.as_str());
        if origin != "~/.env" || named {
            out.insert(name, (value, origin));
        }
    }
    out
}

/// The models of one provider of the source that share an address, a wire format and a key.
struct Group {
    /// The id in `modelProviders`.
    theirs: String,
    api: &'static str,
    base_url: Option<String>,
    env_key: Option<String>,
    key: Option<(Secret, String)>,
    models: Vec<Value>,
}

fn groups(
    found: &mut Found,
    settings: &Value,
    vars: &BTreeMap<String, (String, &'static str)>,
) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    // Headers may hold a key, so none is copied; each is named once.
    let mut headers: BTreeSet<String> = BTreeSet::new();
    for (id, models) in settings["modelProviders"].as_object().into_iter().flatten() {
        let protocol = settings["providerProtocol"][id].as_str().unwrap_or(id);
        for model in models.as_array().into_iter().flatten() {
            let Some(model_id) = model["id"].as_str() else {
                continue;
            };
            let protocol = match model["wireApi"].as_str() {
                Some("responses") => "openai-responses",
                Some("chat-completions") => "openai",
                _ => protocol,
            };
            let Some(api) = wire_name(protocol) else {
                found.lossy(
                    Kind::Models,
                    format!("provider {id}: model {model_id} is reached through `{protocol}`, which azazel does not speak"),
                );
                continue;
            };
            let base_url = model["baseUrl"].as_str().filter(|url| !url.is_empty());
            let env_key = model["envKey"].as_str().filter(|name| !name.is_empty());
            let key = match model["apiKey"].as_str().filter(|key| !key.is_empty()) {
                Some(key) => Some((Secret::new(key), format!("settings.json (provider {id})"))),
                None => env_key.and_then(|name| {
                    let (value, origin) = vars.get(name)?;
                    Some((Secret::new(value.clone()), format!("{origin} ({name})")))
                }),
            };
            let generation = &model["generationConfig"];
            let mut entry = Map::new();
            entry.insert("id".to_string(), json!(model_id));
            if let Some(name) = model.get("name") {
                entry.insert("name".to_string(), name.clone());
            }
            if let Some(window) = generation.get("contextWindowSize") {
                entry.insert("contextWindow".to_string(), window.clone());
            }
            if generation["modalities"]["image"] == true {
                entry.insert("input".to_string(), json!(["text", "image"]));
            }
            for name in generation["customHeaders"]
                .as_object()
                .into_iter()
                .flat_map(Map::keys)
            {
                headers.insert(format!(
                    "provider {id}: the header `{name}` is not carried over (a header may hold a key)"
                ));
            }
            let env_key = env_key.map(str::to_string);
            let base_url = base_url.map(str::to_string);
            let same = groups.iter_mut().find(|group| {
                group.theirs == *id
                    && group.api == api
                    && group.base_url == base_url
                    && group.env_key == env_key
            });
            match same {
                Some(group) => group.models.push(Value::Object(entry)),
                None => groups.push(Group {
                    theirs: id.clone(),
                    api,
                    base_url,
                    env_key,
                    key,
                    models: vec![Value::Object(entry)],
                }),
            }
        }
    }
    for note in headers {
        found.lossy(Kind::Models, note);
    }
    groups
}

/// Adds the providers of `groups` to `found`, and says which azazel provider each became.
fn add_providers(found: &mut Found, file: &Path, groups: &[Group]) -> (Providers, Vec<String>) {
    let mut taken: HashSet<String> = HashSet::new();
    let mut ids = Vec::new();
    let mut entries = Map::new();
    for group in groups {
        // An address of its own makes it another provider than the built-in of that name.
        // Under azazel's name for it, which is what the key and the default model go by.
        let mut base = provider_id(&group.theirs);
        if group.base_url.is_some() && presets::is_builtin(&base) {
            base = format!("qwen-{base}");
        }
        let mut id = base.clone();
        let mut number = 2;
        while !taken.insert(id.clone()) {
            id = format!("{base}-{number}");
            number += 1;
        }
        let mut entry = Map::new();
        // A built-in provider at its own address keeps the wire format azazel gives it.
        if group.base_url.is_some() || !presets::is_builtin(&id) {
            entry.insert("api".to_string(), json!(group.api));
        }
        entry.insert("models".to_string(), Value::Array(group.models.clone()));
        if let Some(url) = &group.base_url {
            entry.insert("baseUrl".to_string(), json!(url));
        }

        match &group.env_key {
            // The key is added below; only the name of a variable goes into the settings.
            Some(name) if group.key.is_none() && is_variable(name) => {
                entry.insert("apiKey".to_string(), json!(format!("${name}")));
            }
            _ => {}
        }
        entries.insert(id.clone(), Value::Object(entry));
        ids.push(id);
    }
    let known = pi_providers(found, &json!({ "providers": entries }), file, false);
    for (group, id) in groups.iter().zip(&ids) {
        if let Some((key, origin)) = &group.key
            && (presets::is_builtin(id) || found.providers.iter().any(|provider| provider.id == *id))
        {
            found.keys.push(Key {
                provider: id.clone(),
                key: key.clone(),
                origin: origin.clone(),
            });
        }
    }
    (known, ids)
}

/// Providers, keys, the sign-in and the default model.
fn models_and_keys(found: &mut Found, env: &Env, root: &Path, settings: &Value) {
    let file = root.join("settings.json");
    let vars = variables(found, env, root, settings);
    let selected = text_at(settings, &["security", "auth", "selectedType"]);
    let auth_key = text_at(settings, &["security", "auth", "apiKey"]);
    let auth_url = text_at(settings, &["security", "auth", "baseUrl"])
        .or_else(|| vars.get("OPENAI_BASE_URL").map(|(url, _)| url.as_str()));
    let model = text_at(settings, &["model", "name"]);

    let mut groups = groups(found, settings, &vars);
    // An OpenAI-compatible endpoint set up without `modelProviders`.
    let listed = groups.iter().any(|group| group.theirs == "openai");
    let endpoint = auth_url.filter(|_| !listed && matches!(selected, Some("openai") | None));
    if let Some(url) = endpoint {
        let name = model
            .map(str::to_string)
            .or_else(|| vars.get("OPENAI_MODEL").map(|(model, _)| model.clone()));
        let key = auth_key
            .map(|key| {
                (
                    Secret::new(key),
                    "settings.json (security.auth.apiKey)".to_string(),
                )
            })
            .or_else(|| {
                let (value, origin) = vars.get("OPENAI_API_KEY")?;
                Some((Secret::new(value.clone()), format!("{origin} (OPENAI_API_KEY)")))
            });
        groups.push(Group {
            theirs: "openai".to_string(),
            api: "openai-completions",
            base_url: Some(url.to_string()),
            env_key: Some("OPENAI_API_KEY".to_string()),
            key,

            models: name.into_iter().map(|name| json!({ "id": name })).collect(),
        });
    }
    let (known, ids) = add_providers(found, &file, &groups);

    // Variables that hold the key of a built-in provider and belong to no provider above.
    let used: HashSet<&str> = groups
        .iter()
        .filter_map(|group| group.env_key.as_deref())
        .collect();
    let mut others = Vec::new();
    for (name, (value, origin)) in &vars {
        if used.contains(name.as_str()) {
            continue;
        }
        match provider_of_variable(name) {
            Some(provider) if !found.keys.iter().any(|key| key.provider == provider) => {
                found.keys.push(Key {
                    provider,
                    key: Secret::new(value.clone()),
                    origin: format!("{origin} ({name})"),
                });
            }
            Some(_) => {}
            None if !name.starts_with("OPENAI_") => others.push(name.as_str()),
            None => {}
        }
    }
    if !others.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("these variables are not carried over: {}", others.join(", ")),
        );
    }
    let provider_of_auth = match selected {
        Some("openai" | "openai-responses") => Some("openai"),
        Some("anthropic") => Some("anthropic"),
        Some("gemini") => Some("google"),
        Some("qwen-oauth") => Some("qwen-portal"),
        _ => None,
    };
    if let (Some(key), None, Some(provider)) = (auth_key, endpoint, provider_of_auth)
        && !found.keys.iter().any(|known| known.provider == provider)
    {
        found.keys.push(Key {
            provider: provider.to_string(),
            key: Secret::new(key),
            origin: "settings.json (security.auth.apiKey)".to_string(),
        });
    }
    // Only that the file is there is looked at, never what is in it.
    if root.join("oauth_creds.json").is_file() || selected == Some("qwen-oauth") {
        found.logins.push(Login {
            provider: "qwen-portal".to_string(),
            who: None,
        });
    }

    let Some(model) = model else { return };
    let base_url = text_at(settings, &["model", "baseUrl"]);
    let holds = |group: &Group| group.models.iter().any(|entry| entry["id"] == model);
    let provider = groups
        .iter()
        .zip(&ids)
        .filter(|(group, _)| holds(group))
        .find(|(group, _)| base_url.is_none() || group.base_url.as_deref() == base_url)
        .map(|(_, id)| id.clone())
        .or_else(|| provider_of_auth.map(str::to_string));
    match provider {
        Some(provider) => {
            let chain = known.chain(found, "the default model", &[format!("{provider}/{model}")]);
            if !chain.is_empty() {
                found.roles.push(Role {
                    name: "default".to_string(),
                    chain,
                });
            }
        }
        None => found.lossy(
            Kind::Models,
            format!("the default model {model}: the settings do not say which provider it is of"),
        ),
    }
}

/// The settings with what Qwen Code means by a server's address spelled out.
fn servers_of(settings: &Value) -> Value {
    let mut settings = settings.clone();
    let none_allowed = settings["mcp"]["allowed"].as_array().is_some_and(Vec::is_empty);
    if let Some(servers) = settings.get_mut("mcpServers").and_then(Value::as_object_mut) {
        for entry in servers.values_mut().filter_map(Value::as_object_mut) {
            // A bare `url` is a server-sent events endpoint there.
            if entry.contains_key("url") && !entry.contains_key("httpUrl") && !entry.contains_key("type") {
                entry.insert("type".to_string(), json!("sse"));
            }
            if none_allowed {
                entry.insert("enabled".to_string(), json!(false));
            }
        }
    }
    settings
}

/// The skills, commands, agents and rules of one `.qwen` directory, and the shared skills beside
/// it.
fn resources(found: &mut Found, ours: &Path, beside: &Path, scope: &Scope) {
    add_skills(found, &ours.join("skills"), scope);
    let shared = beside.join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
    add_toml_commands(found, &ours.join("commands"), scope, true);
    add_agents(found, &ours.join("agents"), scope, &Providers::default());
    add_rules(found, &ours.join("rules"), scope, "qwen");
}

pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !root.is_dir() {
        return None;
    }
    let mut found = Found::new(Source::Qwen, &root);
    let home = Scope::Home;
    let settings = settings_file(&mut found, &root.join("settings.json"));
    models_and_keys(&mut found, env, &root, &settings);
    if let Some(theme) = text_at(&settings, &["ui", "theme"]) {
        pi::theme_setting(&mut found, "ui.theme", theme);
    }
    if let Some(mode) = text_at(&settings, &["tools", "approvalMode"]) {
        approval_mode(&mut found, "tools.approvalMode", mode);
    }
    note_left_out(&mut found, &settings, "settings.json");
    add_servers(&mut found, &servers_of(&settings), &home);
    resources(&mut found, &root, &env.home, &home);
    let names = context_names(&settings, &CONTEXT_FILES);
    add_context_files(&mut found, env, &root, &home, &names, &[]);
    if std::fs::read_dir(root.join("extensions")).is_ok_and(|mut entries| entries.next().is_some()) {
        found.lossy(Kind::Settings, "extensions under extensions/ are not converted");
    }

    let runtime = runtime_dir(env, &settings);
    found.chats = chats_under(&runtime);
    memories(&mut found, env, &runtime, project);
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Qwen Code holds for `project` alone.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    // In the home directory these are the user's own, already read.
    if canonical(project) == canonical(&env.home) {
        return;
    }
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".qwen");
    let settings = settings_file(found, &ours.join("settings.json"));
    add_servers(found, &servers_of(&settings), &here);
    note_left_out(found, &settings, ".qwen/settings.json");
    if settings.get("model").is_some() || settings.get("modelProviders").is_some() {
        found.lossy(
            Kind::Settings,
            ".qwen/settings.json: the project's models are not converted",
        );
    }
    if ours.join(".env").is_file() {
        found.lossy(Kind::Keys, ".qwen/.env of this project is not read");
    }
    if ours.join("team-memory").is_dir() {
        found.lossy(Kind::Memory, ".qwen/team-memory of this project is not read");
    }
    resources(found, &ours, project, &here);
    let mut names = context_names(&settings, &CONTEXT_FILES);
    names.push("QWEN.local.md".to_string());
    add_context_files(found, env, project, &here, &names, &["AGENTS.md", "GEMINI.md"]);
}

/// The memories: the user's, and those of each project whose directory can be told.
fn memories(found: &mut Found, env: &Env, runtime: &Path, project: &Path) {
    let base = env
        .var("QWEN_CODE_MEMORY_BASE_DIR")
        .map_or_else(|| runtime.to_path_buf(), |dir| expanded(env, dir));
    add_memories(found, &base.join("memories"), &Scope::Home);

    let mut by_name: HashMap<String, PathBuf> = HashMap::new();
    let cwds: Vec<PathBuf> = found.chats.iter().filter_map(|chat| chat.cwd.clone()).collect();
    for cwd in cwds.iter().map(PathBuf::as_path).chain([project]) {
        // Memories are kept by the root of the repository.
        let top = cwd
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .unwrap_or(cwd);
        for dir in [cwd, top] {
            let text = dir.to_string_lossy();
            by_name.insert(project_key(&text), dir.to_path_buf());
            by_name.insert(sanitized(&text), dir.to_path_buf());
        }
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(base.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("memory").is_dir())
        .collect();
    dirs.sort();
    let mut unknown = 0usize;
    for dir in dirs {
        let name = dir.file_name().map(|name| name.to_string_lossy().into_owned());
        let Some(cwd) = name.and_then(|name| by_name.get(&name)) else {
            unknown += 1;
            continue;
        };
        add_memories(found, &dir.join("memory"), &Scope::Project(cwd.clone()));
    }
    if unknown > 0 {
        found.lossy(
            Kind::Memory,
            format!(
                "the memories of {unknown} directories under projects/ belong to projects that could not be \
                 told; they are left out"
            ),
        );
    }
}

// ---------------------------------------------------------------- chats

/// The text of a message's parts without what Qwen Code adds itself.
fn said(record: &Value) -> Vec<Value> {
    parts_of(&record["message"]["parts"])
        .into_iter()
        .filter(|part| {
            !part["text"]
                .as_str()
                .is_some_and(|text| text.trim_start().starts_with("<system-reminder>"))
        })
        .collect()
}

/// A record of a prompt the user typed.
fn is_prompt(record: &Value) -> bool {
    record["type"] == "user" && matches!(record["subtype"].as_str(), None | Some("mid_turn_user_message"))
}

/// The directory and the title of a chat: from its first lines, and from its last ones, where
/// a title given later is.
fn head_and_tail(file: &Path) -> (Option<PathBuf>, Option<String>) {
    let mut cwd = None;
    let mut first = None;
    let mut given = None;
    let mut look = |line: &str| {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if cwd.is_none() {
            cwd = record["cwd"].as_str().filter(|cwd| !cwd.is_empty()).map(resolved);
        }
        if record["subtype"] == "custom_title" {
            given = record["systemPayload"]["customTitle"].as_str().and_then(title_of);
        } else if first.is_none() && is_prompt(&record) {
            first = title_of(&text_of_parts(&said(&record)));
        }
    };
    let Ok(mut handle) = std::fs::File::open(file) else {
        return (None, None);
    };
    for line in BufReader::new(&handle)
        .split(b'\n')
        .map_while(Result::ok)
        .take(40)
    {
        look(&String::from_utf8_lossy(&line));
    }
    let length = handle.metadata().map_or(0, |meta| meta.len());
    let mut tail = Vec::new();
    if handle
        .seek(SeekFrom::Start(length.saturating_sub(64 * 1024)))
        .is_ok()
        && handle.read_to_end(&mut tail).is_ok()
    {
        String::from_utf8_lossy(&tail).lines().for_each(&mut look);
    }
    (cwd, given.or(first))
}

/// The chats of every project, the archived ones too.
fn chats_under(runtime: &Path) -> Vec<ChatRef> {
    let mut files = Vec::new();
    for project in std::fs::read_dir(runtime.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let chats = project.path().join("chats");
        for dir in [chats.join("archive"), chats] {
            files.extend(
                std::fs::read_dir(dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl")),
            );
        }
    }
    files.sort();
    files
        .into_iter()
        .filter_map(|file| {
            let id = file.file_stem()?.to_string_lossy().into_owned();
            let (cwd, title) = head_and_tail(&file);
            Some(ChatRef { id, cwd, title, file })
        })
        .collect()
}

/// One record from the fragments written under one `uuid`.
fn merge(into: &mut Value, more: Value) {
    let parts = more["message"]["parts"].as_array().cloned();
    if let Some(parts) = parts {
        let known = into
            .get_mut("message")
            .and_then(|message| message.get_mut("parts"))
            .and_then(Value::as_array_mut);
        match known {
            Some(known) => known.extend(parts),
            None => into["message"] = more["message"].clone(),
        }
    }
    for key in ["usageMetadata", "model", "toolCallResult"] {
        if let Some(value) = more.get(key)
            && (key == "usageMetadata" || into.get(key).is_none())
        {
            into[key] = value.clone();
        }
    }
}

/// The records of the branch a chat ended on, how many records are on others, and how many
/// lines could not be read.
fn branch_of(file: &Path) -> Result<(Vec<Value>, usize, usize), String> {
    let reader = BufReader::new(std::fs::File::open(file).map_err(|e| e.to_string())?);
    let mut records: HashMap<String, Value> = HashMap::new();
    let mut leaf = None;
    let mut unread = 0usize;
    for line in reader.split(b'\n') {
        let line = line.map_err(|e| e.to_string())?;
        let line = String::from_utf8_lossy(&line);
        if line.trim().is_empty() {
            continue;
        }
        let record = serde_json::from_str::<Value>(&line).ok();
        let Some(record) = record.filter(|record| record["uuid"].is_string()) else {
            unread += 1;
            continue;
        };
        let uuid = record["uuid"].as_str().unwrap_or_default().to_string();
        leaf = Some(uuid.clone());
        match records.get_mut(&uuid) {
            Some(known) => merge(known, record),
            None => {
                records.insert(uuid, record);
            }
        }
    }
    if records.is_empty() && unread > 0 {
        return Err(format!("none of its {unread} lines could be read"));
    }
    let mut branch = Vec::new();
    while let Some(record) = leaf.and_then(|uuid| records.remove(&uuid)) {
        leaf = record["parentUuid"].as_str().map(str::to_string);
        branch.push(record);
    }
    branch.reverse();
    let left = records
        .values()
        .filter(|record| record["type"] != "system")
        .count();
    Ok((branch, left, unread))
}

/// The reply Qwen Code writes itself to a compaction's summary.
const SUMMARY_ACK: &str = "Got it. Thanks for the additional context!";

/// The summary of a `chat_compression` record, and whether the model's last turn was kept
/// beside it. A compaction that only cleared old results has no summary.
fn compressed(payload: &Value) -> Option<(String, bool)> {
    let history = payload["compressedHistory"].as_array()?;
    let text = |content: &Value| text_of_parts(&parts_of(&content["parts"]));
    let start = usize::from(
        history
            .first()
            .is_some_and(|content| text(content).trim_start().starts_with("<system-reminder>")),
    );
    let summary = history.get(start).filter(|content| content["role"] == "user")?;
    history.get(start + 1).filter(|content| {
        content["role"] == "model"
            && parts_of(&content["parts"])
                .first()
                .is_some_and(|part| part["text"] == SUMMARY_ACK)
    })?;
    // What is kept is the model's last turn and what answered it: a turn of its own after the
    // acknowledgement, or a call folded into it.
    let kept = history.iter().skip(start + 1).enumerate().any(|(at, content)| {
        (at > 0 && content["role"] == "model")
            || parts_of(&content["parts"])
                .iter()
                .any(|part| part.get("functionCall").is_some())
    });
    Some((text(summary), kept))
}

/// The prompts no reply has followed yet. Qwen Code records one before the compaction it sets
/// off, and sends it after the summary.
fn pending_prompts(turns: &[Turn]) -> usize {
    turns
        .iter()
        .rev()
        .take_while(|turn| matches!(turn.kind, TurnKind::User(_)))
        .count()
}

/// How many turns there are from the model's last one to the end.
fn since_last_reply(turns: &[Turn]) -> usize {
    turns
        .iter()
        .rposition(|turn| matches!(turn.kind, TurnKind::Assistant { .. }))
        .map_or(0, |at| turns.len() - at)
}

fn turns_of(chat: &mut Chat, records: &[Value]) {
    // The provider is named only where the chat says which one it was.
    let mut provider = "qwen";
    let mut unsummarised = 0usize;
    let mut called: HashSet<String> = HashSet::new();
    for record in records {
        let at = time_of(record.get("timestamp"));
        match record["type"].as_str() {
            Some("system") => match record["subtype"].as_str() {
                Some("chat_compression") => {
                    let payload = &record["systemPayload"];
                    match compressed(payload) {
                        Some((summary, kept)) => {
                            let kept = match kept {
                                true => since_last_reply(&chat.turns),
                                false => pending_prompts(&chat.turns),
                            };
                            chat.turns.push(Turn {
                                at,
                                kind: TurnKind::Compaction {
                                    summary,
                                    tokens_before: payload["info"]["originalTokenCount"]
                                        .as_u64()
                                        .unwrap_or(0),
                                    kept,
                                },
                            });
                        }
                        None => unsummarised += 1,
                    }
                }
                Some("session_model") => {
                    let chosen = &record["systemPayload"];
                    let own = chosen["baseUrl"].as_str().is_some_and(|url| !url.is_empty());
                    provider = match (chosen["authType"].as_str(), own) {
                        (Some("qwen-oauth"), _) => "qwen-portal",
                        (Some("anthropic"), false) => "anthropic",
                        (Some("gemini"), false) => "google",
                        _ => "qwen",
                    };
                }
                Some("custom_title") => {
                    if let Some(title) = record["systemPayload"]["customTitle"].as_str().and_then(title_of) {
                        chat.title = Some(title);
                    }
                }
                _ => {}
            },
            Some("user") if is_prompt(record) => {
                let blocks = blocks_of(&said(record));
                if !blocks.is_empty() {
                    chat.turns.push(Turn {
                        at,
                        kind: TurnKind::User(blocks),
                    });
                }
            }
            Some("assistant") => {
                let mut blocks = Vec::new();
                for part in parts_of(&record["message"]["parts"]) {
                    if part["thought"] == true {
                        if let Some(text) = part["text"].as_str().filter(|text| !text.is_empty()) {
                            blocks.push(Block::Thinking {
                                text: text.to_string(),
                                signature: None,
                                redacted: false,
                            });
                        }
                    } else if let Some(call) = part.get("functionCall") {
                        if let (Some(id), Some(name)) = (call["id"].as_str(), call["name"].as_str()) {
                            called.insert(id.to_string());
                            blocks.push(Block::ToolCall {
                                id: id.to_string(),
                                name: name.to_string(),
                                input: call.get("args").cloned().unwrap_or_else(|| json!({})),
                                signature: None,
                            });
                        }
                    } else {
                        blocks.extend(blocks_of(std::slice::from_ref(&part)));
                    }
                }
                if blocks.is_empty() {
                    continue;
                }
                let count = |key: &str| record["usageMetadata"][key].as_u64().unwrap_or(0);
                let cached = count("cachedContentTokenCount");
                // Some providers count thoughts in the candidates and some beside them;
                // the total says which, as Qwen Code reads it.
                let answer = count("candidatesTokenCount");
                let thoughts = count("thoughtsTokenCount");
                let total = count("totalTokenCount");
                let rest = total.saturating_sub(count("promptTokenCount"));
                let output = match total > 0 && (answer..=answer + thoughts).contains(&rest) {
                    true => rest,
                    false => answer + thoughts,
                };
                let usage = Usage {
                    input: count("promptTokenCount").saturating_sub(cached),
                    output,
                    cache_read: cached,
                    reasoning: count("thoughtsTokenCount"),
                    ..Usage::default()
                };
                chat.turns.push(Turn {
                    at,
                    kind: TurnKind::Assistant {
                        blocks,
                        model: record["model"]
                            .as_str()
                            .map(|model| (provider.to_string(), model.to_string())),
                        api: api_of_provider(provider),
                        usage,
                        failed: false,
                    },
                });
            }
            Some("tool_result") => {
                for part in parts_of(&record["message"]["parts"]) {
                    let response = &part["functionResponse"];
                    let Some(id) = response["id"].as_str().filter(|id| called.contains(*id)) else {
                        continue;
                    };
                    let (content, failed) = response_of(response);
                    chat.turns.push(Turn {
                        at,
                        kind: TurnKind::ToolResult {
                            call_id: id.to_string(),
                            content,
                            is_error: failed || record["toolCallResult"]["status"] == "error",
                        },
                    });
                }
            }
            _ => {}
        }
    }
    if unsummarised > 0 {
        chat.dropped.push(format!(
            "{unsummarised} compactions have no summary; the messages before them stay in the context"
        ));
    }
}

fn read_file_chat(file: &Path, id: &str) -> Result<(Chat, Option<String>), String> {
    let (records, left, unread) = branch_of(file)?;
    let mut chat = Chat {
        id: id.to_string(),
        created: records
            .first()
            .and_then(|record| time_of(record.get("timestamp"))),
        ..Chat::default()
    };
    turns_of(&mut chat, &records);
    if chat.title.is_none() {
        chat.title = chat.turns.iter().find_map(|turn| match &turn.kind {
            TurnKind::User(blocks) => blocks.iter().find_map(|block| match block {
                Block::Text { text } => title_of(text),
                _ => None,
            }),
            _ => None,
        });
    }
    if left > 0 {
        chat.dropped.push(format!(
            "{left} messages on branches that were left are not imported"
        ));
    }
    if unread > 0 {
        chat.dropped.push(format!("{unread} lines could not be read"));
    }
    let session = records
        .last()
        .and_then(|record| record["sessionId"].as_str())
        .map(str::to_string);
    Ok((chat, session))
}

/// A chat with the conversations of the sub-agents it started.
pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    let (mut chat, session) = read_file_chat(&reference.file, &reference.id)?;
    chat.cwd = reference.cwd.clone();
    let Some(session) = session.filter(|id| !id.is_empty()) else {
        return Ok(chat);
    };
    // `subagents/` is beside `chats/`; the session's id names a directory in it.
    let session: String = session
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            true => c,
            false => '_',
        })
        .collect();
    let Some(project) = reference
        .file
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "chats"))
        .and_then(Path::parent)
    else {
        return Ok(chat);
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(project.join("subagents").join(session))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    for file in files {
        let Some(stem) = file.file_stem().map(|stem| stem.to_string_lossy().into_owned()) else {
            continue;
        };
        match read_file_chat(&file, &stem) {
            Ok((mut agent, _)) if !agent.turns.is_empty() => {
                agent.cwd = chat.cwd.clone();
                let kind = std::fs::read_to_string(file.with_extension("meta.json"))
                    .ok()
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                    .and_then(|meta| meta["agentType"].as_str().map(str::to_string));
                let name = stem.strip_prefix("agent-").unwrap_or(&stem);
                let name = match kind {
                    Some(kind) => format!("{kind}-{name}"),
                    None => name.to_string(),
                };
                chat.agents.push((name, agent));
            }
            Ok(_) => {}
            Err(why) => chat.dropped.push(format!(
                "a sub-agent's transcript ({}) could not be read: {why}",
                file.display()
            )),
        }
    }
    Ok(chat)
}
