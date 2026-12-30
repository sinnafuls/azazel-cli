//! OpenClaw: `openclaw.json` and `.env` in its state directory, and the workspace with its
//! instruction files, memories and skills. It is not tied to projects, so a project holds nothing
//! of its own.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::convert::{
    Env, Providers, add_context_file, add_skills, env_lines, markdown_files, pi_providers, provider_id,
    provider_of_variable, read_text, redact_email, selectors,
};
use super::model::{
    Chat, ChatRef, Found, InPlace, Key, Kind, Login, MemoryItem, Role, Scope, Secret, Server, Source,
};

/// The workspace's files that are part of every turn.
const CONTEXT: [&str; 4] = ["AGENTS.md", "SOUL.md", "TOOLS.md", "IDENTITY.md"];
/// What of a server entry is carried over.
const SERVER_KEYS: [&str; 10] = [
    "enabled",
    "command",
    "args",
    "env",
    "cwd",
    "url",
    "transport",
    "headers",
    "requestTimeoutMs",
    "toolFilter",
];

pub fn root(env: &Env) -> PathBuf {
    if let Some(dir) = env.var("OPENCLAW_STATE_DIR") {
        return expand(env, dir);
    }
    let dir = env.home.join(".openclaw");
    let old = env.home.join(".clawdbot");
    match !dir.is_dir() && old.is_dir() {
        true => old,
        false => dir,
    }
}

fn expand(env: &Env, path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) => env.home.join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(path),
    }
}

pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    let file = env
        .var("OPENCLAW_CONFIG_PATH")
        .map_or_else(|| root.join("openclaw.json"), |path| expand(env, path));
    if !(root.is_dir() || file.is_file()) {
        return None;
    }
    let mut found = Found::new(Source::Openclaw, &root);
    let config = config(&mut found, &file);
    let variables = variables(&mut found, &root, &config);
    let known = providers(&mut found, &file, &config, &variables);
    let agents = object(config.get("agents"));
    let defaults = object(agents.get("defaults"));
    default_model(&mut found, &known, defaults.get("model"));
    let workspace = workspace(&mut found, env, &root, &defaults);
    from_workspace(&mut found, env, &workspace);
    add_skills(&mut found, &root.join("skills"), &Scope::Home);
    let personal = env.home.join(".agents").join("skills");
    if personal.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: personal,
        });
    }
    servers(&mut found, &config);
    sign_ins(&mut found, &config);
    left_out(&mut found, &root, &config, &agents, &defaults);
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// OpenClaw keeps nothing of its own inside a project.
pub fn scan_project(_env: &Env, _project: &Path, _found: &mut Found) {}

pub fn read_chat(_reference: &ChatRef) -> Result<Chat, String> {
    Err("chats of OpenClaw are not imported".to_string())
}

fn object(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// The configuration is JSON5; what OpenClaw writes itself, and hand edits with comments and
/// trailing commas, are read.
fn config(found: &mut Found, file: &Path) -> Map<String, Value> {
    let Some(text) = read_text(found, file) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&azazel_core::jsonc::strip(&text)) {
        Ok(Value::Object(config)) => config,
        Ok(_) => {
            found.problem(file, "not an object");
            Map::new()
        }
        Err(e) => {
            found.problem(
                file,
                format!("not read (JSON with comments and trailing commas is, other JSON5 is not): {e}"),
            );
            Map::new()
        }
    }
}

/// The variables OpenClaw sets for itself, `.env` and `env` of the configuration. The keys of
/// providers azazel knows are taken from them.
fn variables(found: &mut Found, root: &Path, config: &Map<String, Value>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String, &str)> = Vec::new();
    let env = object(config.get("env"));
    for (name, value) in object(env.get("vars")).into_iter().chain(env.clone()) {
        if let Value::String(value) = value {
            out.push((name, value, "openclaw.json"));
        }
    }
    if let Some(text) = read_text(found, &root.join(".env")) {
        out.extend(env_lines(&text).into_iter().map(|(n, v)| (n, v, ".env")));
    }
    let mut left = 0usize;
    for (name, value, origin) in &out {
        let provider = name
            .ends_with("_API_KEY")
            .then(|| provider_of_variable(name))
            .flatten();
        match provider {
            Some(provider) if !value.is_empty() && !value.contains("${") => {
                if !found.keys.iter().any(|key| key.provider == provider) {
                    found.keys.push(Key {
                        provider,
                        key: Secret::new(value.as_str()),
                        origin: format!("{origin} ({name})"),
                    });
                }
            }
            _ => left += 1,
        }
    }
    if left > 0 {
        found.lossy(
            Kind::Keys,
            format!("{left} variables of .env and `env` are no key of a provider azazel knows"),
        );
    }
    out.into_iter().map(|(name, value, _)| (name, value)).collect()
}

/// `models.providers`, brought into the shape `pi_providers` reads: OpenClaw writes `${NAME}` for
/// a variable and an object for a secret kept elsewhere, and runs no `!` command.
fn providers(
    found: &mut Found,
    file: &Path,
    config: &Map<String, Value>,
    variables: &[(String, String)],
) -> Providers {
    let models = object(config.get("models"));
    for name in models.keys().filter(|name| *name != "providers") {
        found.lossy(Kind::Models, format!("models.{name}: it is not carried over"));
    }
    let mut providers = object(models.get("providers"));
    for (id, entry) in &mut providers {
        let Some(entry) = entry.as_object_mut() else {
            found.lossy(Kind::Models, format!("provider {id}: it is not an object"));
            continue;
        };
        if entry.get("api").and_then(Value::as_str) == Some("ollama") {
            entry.insert("api".to_string(), "ollama-chat".into());
        }
        if let Some(written) = entry.remove("apiKey") {
            match api_key(&written, variables) {
                Some(key) => {
                    entry.insert("apiKey".to_string(), key.into());
                }
                None => found.lossy(
                    Kind::Keys,
                    format!("provider {id}: its `apiKey` is a reference azazel cannot follow"),
                ),
            }
        }
        if let Some(Value::Object(headers)) = entry.get_mut("headers") {
            let before = headers.len();
            headers.retain(|_, value| value.as_str().is_some_and(|text| !text.contains("${")));
            if headers.len() < before {
                found.lossy(
                    Kind::Models,
                    format!("provider {id}: headers that name a variable or a secret are left out"),
                );
            }
        }
    }
    let providers = Map::from_iter([("providers".to_string(), Value::Object(providers))]);
    pi_providers(found, &Value::Object(providers), file, true)
}

/// A key as `pi_providers` takes it: itself, or `$NAME` for a variable of the environment.
fn api_key(written: &Value, variables: &[(String, String)]) -> Option<String> {
    let name = match written {
        Value::String(text) => match text.strip_prefix("${").and_then(|rest| rest.strip_suffix('}')) {
            Some(name) => name,
            None if text.starts_with('!') || text.contains("${") => return None,
            None => return Some(text.clone()),
        },
        Value::Object(reference) if reference.get("source").and_then(Value::as_str) == Some("env") => {
            reference.get("id").and_then(Value::as_str)?
        }
        _ => return None,
    };
    let own = variables.iter().find(|(variable, _)| variable == name);
    Some(match own {
        Some((_, value)) if !value.starts_with(['!', '$']) => value.clone(),
        _ => format!("${name}"),
    })
}

fn default_model(found: &mut Found, known: &Providers, model: Option<&Value>) {
    let chain = match model {
        Some(Value::Object(model)) => {
            let mut chain = model.get("primary").map(selectors).unwrap_or_default();
            chain.extend(model.get("fallbacks").map(selectors).unwrap_or_default());
            chain
        }
        Some(model) => selectors(model),
        None => return,
    };
    let chain = known.chain(found, "model", &chain);
    if !chain.is_empty() {
        found.roles.push(Role {
            name: "default".to_string(),
            chain,
        });
    }
}

fn workspace(found: &mut Found, env: &Env, root: &Path, defaults: &Map<String, Value>) -> PathBuf {
    let usual = || {
        env.var("OPENCLAW_WORKSPACE_DIR")
            .map_or_else(|| root.join("workspace"), |dir| expand(env, dir))
    };
    match defaults.get("workspace").and_then(Value::as_str) {
        Some(dir) if expand(env, dir).is_absolute() => expand(env, dir),
        Some(_) => {
            found.lossy(
                Kind::Settings,
                "agents.defaults.workspace is not an absolute path; the usual workspace is read",
            );
            usual()
        }
        None => usual(),
    }
}

fn from_workspace(found: &mut Found, env: &Env, workspace: &Path) {
    for name in CONTEXT {
        let file = workspace.join(name);
        if file.is_file() {
            let to = format!("openclaw-{}", name.to_ascii_lowercase());
            add_context_file(found, &file, &Scope::Home, &to, env);
        }
    }
    memories(found, &workspace.join("USER.md"), "preference");
    memories(found, &workspace.join("MEMORY.md"), "fact");
    for file in markdown_files(&workspace.join("memory"), true) {
        memories(found, &file, "fact");
    }
    add_skills(found, &workspace.join("skills"), &Scope::Home);
    add_skills(found, &workspace.join(".agents").join("skills"), &Scope::Home);
    for name in ["HEARTBEAT.md", "BOOT.md", "BOOTSTRAP.md"] {
        if workspace.join(name).is_file() {
            found.lossy(Kind::Rules, format!("{name}: azazel has no such step"));
        }
    }
}

/// One memory for each list item and each paragraph of a Markdown file. Headings, comments and
/// the unfilled fields of a form (`- **Name:**`) say nothing.
fn memories(found: &mut Found, file: &Path, kind: &'static str) {
    if !file.is_file() {
        return;
    }
    let Some(text) = read_text(found, file) else {
        return;
    };
    let mut said = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("<!--") {
        said.push_str(&rest[..start]);
        rest = rest[start..].split_once("-->").map_or("", |(_, after)| after);
    }
    said.push_str(rest);
    let mut entries: Vec<String> = Vec::new();
    let mut open = false;
    for line in said.lines() {
        let line = line.trim_end();
        let item = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
        if line.is_empty() || line.starts_with('#') || line == "---" {
            open = false;
        } else if let Some(item) = item {
            entries.push(item.to_string());
            open = true;
        } else if let Some(last) = entries.last_mut().filter(|_| open) {
            last.push('\n');
            last.push_str(line);
        } else {
            entries.push(line.to_string());
            open = true;
        }
    }
    for text in entries {
        let text = text.trim();
        if !text.is_empty() && !text.ends_with(':') && !text.ends_with(":**") {
            found.memories.push(MemoryItem {
                scope: Scope::Home,
                kind,
                text: text.to_string(),
            });
        }
    }
}

fn servers(found: &mut Found, config: &Map<String, Value>) {
    let mcp = object(config.get("mcp"));
    for name in mcp.keys().filter(|name| *name != "servers") {
        found.lossy(Kind::Mcp, format!("mcp.{name}: it is not carried over"));
    }
    for (name, entry) in object(mcp.get("servers")) {
        let Value::Object(mut entry) = entry else {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: it is not an object; it is left out"),
            );
            continue;
        };
        let dropped: Vec<&str> = entry
            .keys()
            .map(String::as_str)
            .filter(|key| !SERVER_KEYS.contains(key))
            .collect();
        if !dropped.is_empty() {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: not carried over: {}", dropped.join(", ")),
            );
        }
        for field in ["env", "headers"] {
            if entry
                .get(field)
                .and_then(Value::as_object)
                .is_some_and(|values| values.values().any(Value::is_object))
            {
                found.lossy(
                    Kind::Mcp,
                    format!("server {name}: values of `{field}` kept as secret references are left out"),
                );
            }
        }
        let filter = object(entry.remove("toolFilter").as_ref());
        // OpenClaw also excludes a tool by the `server__tool` name it gives it, which azazel
        // would not match: the tool would be offered again.
        let prefixed = filter
            .get("exclude")
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .any(|tool| tool.contains("__"))
            });
        if prefixed {
            found.lossy(
                Kind::Mcp,
                format!(
                    "server {name}: its `toolFilter.exclude` names tools as `server__tool`; it is left out"
                ),
            );
            continue;
        }
        let patterns = |key: &str| -> Vec<&str> {
            filter
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .collect()
        };
        // Only `*` is special to OpenClaw; azazel's patterns know more.
        if ["include", "exclude"]
            .iter()
            .flat_map(|key| patterns(key))
            .any(|pattern| pattern.contains(['?', '[', ']', '{', '}', '\\', '!']))
        {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: its `toolFilter` means something else to azazel; it is left out"),
            );
            continue;
        }
        for (theirs, ours) in [("include", "includeTools"), ("exclude", "excludeTools")] {
            let patterns = patterns(theirs);
            if !patterns.is_empty() {
                entry.insert(ours.to_string(), patterns.into());
            }
        }
        let timeout = entry
            .get("requestTimeoutMs")
            .and_then(Value::as_u64)
            .filter(|ms| *ms > 0)
            .map(|ms| ms.div_ceil(1000));
        found.servers.push(Server {
            scope: Scope::Home,
            name,
            entry: Value::Object(entry),
            timeout,
        });
    }
}

/// The accounts `auth.profiles` names; the tokens themselves are in SQLite files, which are not
/// opened.
fn sign_ins(found: &mut Found, config: &Map<String, Value>) {
    let auth = object(config.get("auth"));
    for profile in object(auth.get("profiles")).values() {
        let Some(provider) = profile.get("provider").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(
            profile.get("mode").and_then(Value::as_str),
            Some("oauth" | "token")
        ) {
            continue;
        }
        let login = Login {
            provider: provider_id(provider),
            who: profile.get("email").and_then(Value::as_str).map(redact_email),
        };
        if !found.logins.contains(&login) {
            found.logins.push(login);
        }
    }
}

fn left_out(
    found: &mut Found,
    root: &Path,
    config: &Map<String, Value>,
    agents: &Map<String, Value>,
    defaults: &Map<String, Value>,
) {
    let named = |map: &Map<String, Value>, read: &[&str]| -> Vec<String> {
        map.keys()
            .filter(|key| !read.contains(&key.as_str()))
            .cloned()
            .collect()
    };
    for (at, names) in [
        (
            "openclaw.json",
            named(config, &["models", "mcp", "agents", "env", "auth", "$include"]),
        ),
        ("agents.defaults", named(defaults, &["model", "workspace"])),
    ] {
        if !names.is_empty() {
            found.lossy(
                Kind::Settings,
                format!("{at}: not carried over: {}", names.join(", ")),
            );
        }
    }
    if config.contains_key("$include") {
        found.lossy(
            Kind::Settings,
            "openclaw.json: the files `$include` names are not read",
        );
    }
    let mut others: Vec<String> = object(agents.get("entries")).keys().cloned().collect();
    let listed = agents.get("list").and_then(Value::as_array).into_iter().flatten();
    others.extend(listed.filter_map(|agent| Some(agent.get("id")?.as_str()?.to_string())));
    if !others.is_empty() {
        found.lossy(
            Kind::Agents,
            format!(
                "its agents ({}) and their own workspaces are not carried over",
                others.join(", ")
            ),
        );
    }
    if root.join("agents").is_dir() {
        found.lossy(
            Kind::Keys,
            "keys and sign-ins kept in each agent's SQLite file (auth_profile_store) are not read",
        );
        found.lossy(Kind::Chats, "the chats of OpenClaw are not imported");
    }
}
