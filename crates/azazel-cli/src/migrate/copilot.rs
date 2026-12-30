//! GitHub Copilot CLI: `~/.copilot` (MCP servers, agents, skills and instructions) and a
//! project's `.copilot/` and `.github/`.

use std::path::{Path, PathBuf};

use azazel_core::frontmatter;
use azazel_core::paths::canonical;
use serde_json::{Map, Value};

use super::convert::{Env, Providers, add_agents, add_context_file, add_skills, markdown_files, read_text};
use super::model::{Body, Chat, ChatRef, FileItem, Found, InPlace, Kind, Scope, Server, Source};

/// What of a server entry is carried over.
const SERVER_KEYS: [&str; 7] = ["type", "command", "args", "env", "url", "headers", "tools"];

pub fn root(env: &Env) -> PathBuf {
    env.dir("COPILOT_HOME", ".copilot")
}

pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !root.is_dir() {
        return None;
    }
    let mut found = Found::new(Source::Copilot, &root);
    let home = Scope::Home;
    servers(&mut found, &root.join("mcp-config.json"), &home);
    add_agents(&mut found, &root.join("agents"), &home, &Providers::default());
    add_skills(&mut found, &root.join("skills"), &home);
    let personal = env.home.join(".agents").join("skills");
    if personal.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: personal,
        });
    }
    let file = root.join("copilot-instructions.md");
    if file.is_file() {
        add_context_file(&mut found, &file, &home, "copilot-instructions.md", env);
    }
    instructions(&mut found, &root.join("instructions"));
    for name in ["config.json", "settings.json"] {
        settings(&mut found, &root.join(name));
    }
    if root.join("hooks").is_dir() {
        found.lossy(Kind::Settings, "hooks/: hooks are not carried over");
    }
    if ["session-state", "history-session-state"]
        .iter()
        .any(|dir| root.join(dir).is_dir())
    {
        found.lossy(Kind::Chats, "the chats of Copilot CLI are not imported");
    }
    found.lossy(
        Kind::Keys,
        "its sign-in is not copied; sign in with `azazel login github-copilot`",
    );
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Copilot CLI holds in `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    if canonical(project) == canonical(&env.home) {
        return;
    }
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".copilot");
    let github = project.join(".github");
    if canonical(&ours) != canonical(&root(env)) {
        servers(found, &ours.join("mcp-config.json"), &here);
        add_skills(found, &ours.join("skills"), &here);
    }
    add_skills(found, &github.join("skills"), &here);
    add_agents(found, &github.join("agents"), &here, &Providers::default());
    if github.join("hooks").is_dir() {
        found.lossy(Kind::Settings, ".github/hooks: hooks are not carried over");
    }
    for (path, kind) in [
        (project.join(".agents").join("skills"), Kind::Skills),
        (github.join("copilot-instructions.md"), Kind::Rules),
        (github.join("instructions"), Kind::Rules),
    ] {
        if path.exists() {
            found.in_place.push(InPlace { kind, path });
        }
    }
}

pub fn read_chat(_reference: &ChatRef) -> Result<Chat, String> {
    Err("chats of GitHub Copilot CLI are not imported".to_string())
}

/// The user's `*.instructions.md` files. Azazel reads their `applyTo` as it is.
fn instructions(found: &mut Found, dir: &Path) {
    for file in markdown_files(dir, true) {
        let Ok(relative) = file.strip_prefix(dir) else {
            continue;
        };
        let name = relative.to_string_lossy();
        let Some(stem) = name.strip_suffix(".instructions.md") else {
            continue;
        };
        let to = Path::new("rules").join("copilot").join(format!("{stem}.md"));
        let mut notes = Vec::new();
        if let Some(text) = read_text(found, &file)
            && let Some((yaml, _)) = frontmatter::split(&text)
        {
            match frontmatter::parse(yaml) {
                Ok(meta) if meta.contains_key("excludeAgent") => {
                    notes.push("`excludeAgent` has no equivalent".to_string());
                }
                Ok(_) => {}
                Err(_) => notes.push("its frontmatter is not valid YAML; correct it".to_string()),
            }
        }
        found.files.push(FileItem {
            kind: Kind::Rules,
            scope: Scope::Home,
            from: file,
            to,
            body: Body::Copy,
            notes,
        });
    }
}

fn object(found: &mut Found, file: &Path) -> Option<Map<String, Value>> {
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

fn servers(found: &mut Found, file: &Path, scope: &Scope) {
    let Some(mut config) = object(found, file) else {
        return;
    };
    let servers = config.remove("mcpServers");
    if !config.is_empty() {
        let names: Vec<&str> = config.keys().map(String::as_str).collect();
        found.lossy(
            Kind::Mcp,
            format!("mcp-config.json: not carried over: {}", names.join(", ")),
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
        // `["*"]` is every tool. Any other list limits them, and a limit that cannot be kept
        // leaves the server out.
        if let Some(tools) = entry.remove("tools") {
            let names = frontmatter::string_or_list(Some(&tools)).unwrap_or_default();
            if !names.iter().any(|tool| tool == "*") {
                if names.is_empty() {
                    found.lossy(
                        Kind::Mcp,
                        format!("server {name}: its `tools` offer none azazel can name; it is left out"),
                    );
                    continue;
                }
                entry.insert("includeTools".to_string(), names.into());
            }
        }
        // `$NAME` as azazel writes it.
        for field in ["env", "headers"] {
            let Some(Value::Object(values)) = entry.get_mut(field) else {
                continue;
            };
            for value in values.values_mut() {
                let variable = value.as_str().and_then(|text| text.strip_prefix('$'));
                if let Some(variable) = variable
                    && !variable.is_empty()
                    && variable.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    *value = Value::String(format!("${{{variable}}}"));
                }
            }
        }
        found.servers.push(Server {
            scope: scope.clone(),
            name,
            entry: Value::Object(entry),
            timeout: None,
        });
    }
}

fn settings(found: &mut Found, file: &Path) {
    let Some(settings) = object(found, file) else {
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
