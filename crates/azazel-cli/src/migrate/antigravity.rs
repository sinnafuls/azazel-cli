//! Antigravity CLI: its directories below `~/.gemini`, which it shares with Gemini CLI, and a
//! project's `.agents/` and `.agent/`. Gemini CLI's own files are that reader's.

use std::path::{Path, PathBuf};

use azazel_core::frontmatter;
use azazel_core::paths::canonical;
use serde_json::{Map, Value};

use super::convert::{Env, add_context_file, add_skills, markdown_files, read_text, with_frontmatter};
use super::model::{Body, Chat, ChatRef, FileItem, Found, InPlace, Kind, Scope, Server, Source};

/// What of a server entry is carried over.
const SERVER_KEYS: [&str; 13] = [
    "command",
    "args",
    "env",
    "cwd",
    "url",
    "serverUrl",
    "type",
    "headers",
    "disabled",
    "enabled",
    "enabledTools",
    "disabledTools",
    "timeoutSeconds",
];

pub fn root(env: &Env) -> PathBuf {
    env.home.join(".gemini").join("antigravity-cli")
}

/// `~/.gemini/config`, which holds what Antigravity's programs share.
fn shared(env: &Env) -> PathBuf {
    env.home.join(".gemini").join("config")
}

pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    let config = shared(env);
    // `~/.gemini` alone is Gemini CLI's.
    if !(root.is_dir() || config.is_dir()) {
        return None;
    }
    let mut found = Found::new(Source::Antigravity, &root);
    context_files(&mut found, env, &config);
    rules(&mut found, &config.join("rules"), &Scope::Home, "antigravity");
    add_skills(&mut found, &config.join("skills"), &Scope::Home);
    add_skills(&mut found, &root.join("skills"), &Scope::Home);
    let personal = env.home.join(".agents").join("skills");
    if personal.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: personal,
        });
    }
    servers(&mut found, &config.join("mcp_config.json"));
    if root.join("mcp_config.json").is_file() {
        found.lossy(
            Kind::Mcp,
            "antigravity-cli/mcp_config.json is the old place and is not read",
        );
    }
    for file in [config.join("config.json"), root.join("settings.json")] {
        settings(&mut found, &file);
    }
    for dir in [&config, &root] {
        left_out(&mut found, dir);
    }
    if root.join("conversations").is_dir() {
        found.lossy(
            Kind::Chats,
            "the conversations of Antigravity CLI are not imported",
        );
    }
    found.lossy(
        Kind::Keys,
        "its sign-in is in the system keyring and stays there; sign in with `azazel login`",
    );
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Antigravity holds in `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    if canonical(project) == canonical(&env.home) {
        return;
    }
    let here = Scope::Project(project.to_path_buf());
    for (name, prefix) in [(".agents", "antigravity"), (".agent", "antigravity-agent")] {
        let ours = project.join(name);
        rules(found, &ours.join("rules"), &here, prefix);
        if name == ".agent" {
            add_skills(found, &ours.join("skills"), &here);
        }
        if ours.join("mcp_config.json").is_file() {
            found.lossy(
                Kind::Mcp,
                format!("{name}/mcp_config.json: it is not carried over"),
            );
        }
        left_out(found, &ours);
    }
    let skills = project.join(".agents").join("skills");
    if skills.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: skills,
        });
    }
}

pub fn read_chat(_reference: &ChatRef) -> Result<Chat, String> {
    Err("chats of Antigravity CLI are not imported".to_string())
}

/// The user's instruction files. `~/.gemini/GEMINI.md`, and a file that is the same as one
/// already taken, would come over twice.
fn context_files(found: &mut Found, env: &Env, config: &Path) {
    let gemini = env.home.join(".gemini");
    let theirs = std::fs::read_to_string(gemini.join("GEMINI.md")).ok();
    if theirs.is_some() {
        found.lossy(
            Kind::Rules,
            "~/.gemini/GEMINI.md is shared with Gemini CLI and comes with `--from gemini`",
        );
    }
    // Gemini CLI takes `AGENTS.md` too when its settings name it.
    let settings = std::fs::read_to_string(gemini.join("settings.json")).unwrap_or_default();
    let mut taken: Vec<String> = theirs.into_iter().collect();
    for (file, to) in [
        (config.join("AGENTS.md"), "antigravity-agents.md"),
        (config.join("GEMINI.md"), "antigravity-gemini.md"),
        (gemini.join("AGENTS.md"), "antigravity-home-agents.md"),
    ] {
        if to == "antigravity-home-agents.md" && settings.contains("AGENTS.md") {
            continue;
        }
        let Some(text) = read_text(found, &file) else {
            continue;
        };
        if taken.contains(&text) {
            continue;
        }
        add_context_file(found, &file, &Scope::Home, to, env);
        taken.push(text);
    }
}

/// Rule files. A `trigger` of another program is a regular expression to azazel, so a rule that
/// has one is read on request instead.
fn rules(found: &mut Found, dir: &Path, scope: &Scope, prefix: &str) {
    for file in markdown_files(dir, true) {
        let Ok(relative) = file.strip_prefix(dir) else {
            continue;
        };
        let Some(text) = read_text(found, &file) else {
            continue;
        };
        let mut body = Body::Copy;
        let mut notes = Vec::new();
        if let Some((yaml, rest)) = frontmatter::split(&text) {
            let meta = frontmatter::parse(yaml).unwrap_or_default();
            // A block that is no YAML may still hold a `trigger`.
            if meta.contains_key("trigger") || yaml.contains("trigger:") {
                let description = meta
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                    .map_or_else(
                        || {
                            let stem = relative.with_extension("");
                            format!("Antigravity rule {}", stem.to_string_lossy())
                        },
                        str::to_string,
                    );
                let mut kept = Map::new();
                kept.insert("description".to_string(), Value::String(description));
                body = Body::Text(with_frontmatter(&kept, rest));
                notes.push("its `trigger` is not carried over; it is read on request".to_string());
            }
        }
        found.files.push(FileItem {
            kind: Kind::Rules,
            scope: scope.clone(),
            to: Path::new("rules")
                .join(prefix)
                .join(relative)
                .with_extension("md"),
            from: file,
            body,
            notes,
        });
    }
}

/// A JSON file that may hold comments and trailing commas.
fn json(found: &mut Found, file: &Path) -> Option<Map<String, Value>> {
    let text = read_text(found, file)?;
    if text.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(&azazel_core::jsonc::strip(&text)) {
        Ok(Value::Object(object)) => Some(object),
        Ok(_) => {
            found.problem(file, "not an object");
            None
        }
        Err(e) => {
            found.problem(file, format!("not valid JSON: {e}"));
            None
        }
    }
}

fn servers(found: &mut Found, file: &Path) {
    let Some(mut config) = json(found, file) else {
        return;
    };
    let servers = config.remove("mcpServers");
    if !config.is_empty() {
        let names: Vec<&str> = config.keys().map(String::as_str).collect();
        found.lossy(
            Kind::Mcp,
            format!("mcp_config.json: not carried over: {}", names.join(", ")),
        );
    }
    let Some(Value::Object(servers)) = servers else {
        return;
    };
    for (name, entry) in servers {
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
        // A limit azazel cannot read would offer every tool.
        let unreadable = ["enabledTools", "disabledTools"].into_iter().find(|key| {
            entry.get(*key).is_some_and(|tools| {
                tools.as_array().is_none_or(|list| {
                    !list.iter().all(Value::is_string) || (*key == "enabledTools" && list.is_empty())
                })
            })
        });
        if let Some(key) = unreadable {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: its `{key}` is not a list of tool names; it is left out"),
            );
            continue;
        }
        for (theirs, ours) in [
            ("enabledTools", "includeTools"),
            ("disabledTools", "excludeTools"),
        ] {
            if let Some(tools) = entry.remove(theirs) {
                entry.insert(ours.to_string(), tools);
            }
        }
        let timeout = entry
            .get("timeoutSeconds")
            .and_then(Value::as_u64)
            .filter(|secs| *secs > 0);
        found.servers.push(Server {
            scope: Scope::Home,
            name,
            entry: Value::Object(entry),
            timeout,
        });
    }
}

/// Settings files are not converted: their permission rules and modes have no documented form.
fn settings(found: &mut Found, file: &Path) {
    let Some(settings) = json(found, file) else {
        return;
    };
    if settings.is_empty() {
        return;
    }
    let names: Vec<&str> = settings.keys().map(String::as_str).collect();
    let file = file.file_name().unwrap_or_default().to_string_lossy();
    found.lossy(
        Kind::Settings,
        format!("{file}: not carried over: {}", names.join(", ")),
    );
}

fn left_out(found: &mut Found, dir: &Path) {
    let there = |name: &str| dir.join(name).exists();
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    for (entry, kind, what) in [
        ("agents", Kind::Agents, "agents"),
        ("agents.json", Kind::Agents, "agents it lists"),
        ("skills.json", Kind::Skills, "skills it lists"),
        ("rules.json", Kind::Rules, "rules it lists"),
        ("workflows", Kind::Commands, "workflows"),
        ("global_workflows", Kind::Commands, "workflows"),
        ("hooks.json", Kind::Settings, "hooks"),
        ("plugins", Kind::Settings, "plugins"),
        ("plugins.json", Kind::Settings, "plugins it lists"),
    ] {
        if there(entry) {
            found.lossy(kind, format!("{name}/{entry}: the {what} are not carried over"));
        }
    }
}
