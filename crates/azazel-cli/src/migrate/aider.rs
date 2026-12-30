//! Aider: `.aider.conf.yml` in the home directory and the project, `~/.env`, `~/.aider` (its
//! OpenRouter sign-in) and the chat history each project keeps in one Markdown file.

use std::path::{Path, PathBuf};

use azazel_ai::Block;
use azazel_core::frontmatter;
use azazel_core::paths::canonical;
use serde_json::{Map, Value};

use super::convert::{
    Env, Providers, env_lines, provider_of_variable, read_text, read_yaml, title_of, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Login, Role, Scope, Secret, Source, Turn,
    TurnKind,
};

const CONFIG: &str = ".aider.conf.yml";
const HISTORY: &str = ".aider.chat.history.md";
const STARTED: &str = "# aider chat started at ";
/// The settings read here; every other one is named in the report.
const READ: [&str; 7] = [
    "model",
    "read",
    "api-key",
    "set-env",
    "openai-api-key",
    "anthropic-api-key",
    "chat-history-file",
];

pub fn root(env: &Env) -> PathBuf {
    env.home.join(".aider")
}

/// Everything Aider holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !(root.is_dir()
        || env.home.join(CONFIG).is_file()
        || project.join(CONFIG).is_file()
        || project.join(HISTORY).is_file())
    {
        return None;
    }
    let mut found = Found::new(Source::Aider, &root);
    let file = env.home.join(CONFIG);
    let config = config(&mut found, &file);
    if let Some(model) = config.get("model") {
        default_model(&mut found, model);
    }
    config_keys(&mut found, &config, CONFIG);
    unread(&mut found, &file, &config);
    if let Some(text) = read_text(&mut found, &env.home.join(".env")) {
        dotenv(&mut found, &text, "~/.env");
    }
    // Aider's own file: it is a sign-in, so it is not so much as opened.
    if root.join("oauth-keys.env").is_file() {
        found.logins.push(Login {
            provider: "openrouter".to_string(),
            who: None,
        });
    }
    model_files(&mut found, &env.home);
    // A file named by its full path is the user's; a relative one is looked for in the project.
    for name in names(config.get("read")) {
        let path = expand(env, &name);
        if path.is_absolute() {
            read_file(&mut found, &path, &Scope::Home);
        }
    }
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Aider holds inside `project`: its settings, the files it is told to read and its chats.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let is_home = canonical(project) == canonical(&env.home);
    // The user's settings name files and a history that are looked for in each project. They
    // are read again here, and what is wrong with them has been said already.
    let mut scratch = Found::new(found.source, &found.root);
    let users = config(&mut scratch, &env.home.join(CONFIG));
    let ours = match is_home {
        true => Map::new(),
        false => config(found, &project.join(CONFIG)),
    };

    for name in names(users.get("read")) {
        if !expand(env, &name).is_absolute() {
            project_file(found, env, project, &name, &here);
        }
    }
    for name in names(ours.get("read")) {
        project_file(found, env, project, &name, &here);
    }
    if !is_home {
        if ours.contains_key("model") {
            found.lossy(
                Kind::Models,
                format!("{CONFIG}: the project's `model` is not carried over; roles are the user's"),
            );
        }
        config_keys_left(found, &ours);
        unread(found, &project.join(CONFIG), &ours);
        // Keys are stored for every project, so one that a project brings along is not taken.
        if let Some(text) = read_text(found, &project.join(".env"))
            && env_lines(&text)
                .iter()
                .any(|(name, _)| name.starts_with("AIDER_"))
        {
            found.lossy(
                Kind::Keys,
                "the project's .env: its keys and variables for Aider are not carried over",
            );
        }
        model_files(found, project);
    }

    let moved = ours
        .get("chat-history-file")
        .or_else(|| users.get("chat-history-file"))
        .and_then(Value::as_str);
    let history = match moved {
        None => project.join(HISTORY),
        Some(name) => {
            let path = project.join(expand(env, name));
            if path.is_file() && !inside(&path, project) {
                found.lossy(
                    Kind::Chats,
                    "chat-history-file lies outside the project; its chats are not imported",
                );
                return;
            }
            path
        }
    };
    if history.is_file() {
        chats(found, &history, project);
    }
}

fn config(found: &mut Found, file: &Path) -> Map<String, Value> {
    if !file.is_file() {
        return Map::new();
    }
    match read_yaml(found, file) {
        Some(Value::Object(config)) => config,
        // A file of nothing but comments.
        Some(Value::Null) | None => Map::new(),
        Some(_) => {
            found.problem(file, "not a mapping of settings");
            Map::new()
        }
    }
}

fn unread(found: &mut Found, file: &Path, config: &Map<String, Value>) {
    let names: Vec<&str> = config
        .keys()
        .map(String::as_str)
        .filter(|key| !READ.contains(key))
        .collect();
    if !names.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("{}: not carried over: {}", file.display(), names.join(", ")),
        );
    }
}

fn model_files(found: &mut Found, dir: &Path) {
    for name in [".aider.model.settings.yml", ".aider.model.metadata.json"] {
        if dir.join(name).is_file() {
            found.lossy(Kind::Models, format!("{name}: it is not carried over"));
        }
    }
}

/// The user's `model`, as the default role.
fn default_model(found: &mut Found, model: &Value) {
    let Some(name) = model.as_str().map(str::trim).filter(|name| !name.is_empty()) else {
        return;
    };
    // A name without a provider is OpenAI's or Anthropic's by what it starts with; Aider's short
    // names (`sonnet`, `4o`) move with its releases and are left to the user.
    let selector = match name {
        _ if name.contains('/') => name.to_string(),
        _ if name.starts_with("claude-") => format!("anthropic/{name}"),
        _ if ["gpt-", "o1", "o3", "o4"].iter().any(|p| name.starts_with(p)) => format!("openai/{name}"),
        _ => name.to_string(),
    };
    match Providers::default().spec(&selector) {
        Ok(spec) => found.roles.push(Role {
            name: "default".to_string(),
            chain: vec![spec],
        }),
        Err(why) => found.lossy(Kind::Models, format!("model `{name}` is left out: {why}")),
    }
}

/// A string, or a list of them.
fn names(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// `(variable, value)` for every key the settings file gives, as Aider would set it.
fn variables(config: &Map<String, Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for setting in names(config.get("api-key")) {
        if let Some((provider, key)) = setting.split_once('=') {
            let variable = format!("{}_API_KEY", provider.trim().to_ascii_uppercase());
            out.push((variable, key.trim().to_string()));
        }
    }
    for (setting, variable) in [
        ("openai-api-key", "OPENAI_API_KEY"),
        ("anthropic-api-key", "ANTHROPIC_API_KEY"),
    ] {
        if let Some(key) = config.get(setting).and_then(Value::as_str) {
            out.push((variable.to_string(), key.trim().to_string()));
        }
    }
    for setting in names(config.get("set-env")) {
        if let Some((name, value)) = setting.split_once('=') {
            out.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    out
}

/// Takes `name`'s value as a key when it is one; says whether it was.
fn key(found: &mut Found, name: &str, value: &str, origin: &str) -> bool {
    if !name.ends_with("_API_KEY") || value.is_empty() {
        return false;
    }
    let Some(provider) = provider_of_variable(name) else {
        return false;
    };
    if !found.keys.iter().any(|key| key.provider == provider) {
        found.keys.push(Key {
            provider,
            key: Secret::new(value),
            origin: format!("{origin} ({name})"),
        });
    }
    true
}

fn config_keys(found: &mut Found, config: &Map<String, Value>, origin: &str) {
    let mut other = 0usize;
    for (name, value) in variables(config) {
        if !key(found, &name, &value, origin) {
            other += 1;
        }
    }
    if other > 0 {
        found.lossy(
            Kind::Keys,
            format!("{origin}: {other} values of `api-key` and `set-env` that are no provider's key are not carried over"),
        );
    }
}

/// A project's settings may set keys; those stay with the project.
fn config_keys_left(found: &mut Found, config: &Map<String, Value>) {
    if !variables(config).is_empty() {
        found.lossy(
            Kind::Keys,
            format!("{CONFIG}: the project's keys and variables are not carried over"),
        );
    }
}

/// The user's `.env`, which other programs share: only provider keys are taken.
fn dotenv(found: &mut Found, text: &str, origin: &str) {
    let mut left = 0usize;
    let mut lines = env_lines(text);
    // The variables named for Aider win over the general ones.
    lines.sort_by_key(|(name, _)| !name.starts_with("AIDER_"));
    for (name, value) in lines {
        let name = name.strip_prefix("AIDER_").unwrap_or(&name);
        if !key(found, name, &value, origin) {
            left += 1;
        }
    }
    if left > 0 {
        found.lossy(
            Kind::Keys,
            format!("{origin}: {left} variables are not carried over"),
        );
    }
}

fn expand(env: &Env, name: &str) -> PathBuf {
    match name.strip_prefix("~/").or_else(|| name.strip_prefix("~\\")) {
        Some(rest) => env.home.join(rest),
        None => PathBuf::from(name),
    }
}

fn inside(path: &Path, dir: &Path) -> bool {
    canonical(path).starts_with(canonical(dir))
}

/// A file a project reads. A project's settings are not the user's: they get no file from
/// outside the project.
fn project_file(found: &mut Found, env: &Env, project: &Path, name: &str, scope: &Scope) {
    let path = project.join(expand(env, name));
    if !path.is_file() {
        return;
    }
    if !inside(&path, project) {
        found.lossy(
            Kind::Rules,
            format!("read: {name} lies outside the project; it is left out"),
        );
        return;
    }
    read_file(found, &path, scope);
}

/// One file of `read:`, which Aider puts in front of the model: a rule that always applies.
fn read_file(found: &mut Found, path: &Path, scope: &Scope) {
    if !path.is_file() {
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if name.starts_with(".env") || name.ends_with(".pem") || name.ends_with(".key") {
        found.lossy(
            Kind::Rules,
            format!("read: {name} may hold secrets; it is left out"),
        );
        return;
    }
    // Azazel reads a project's own instruction files where they are.
    if let Scope::Project(dir) = scope
        && (name == "AGENTS.md" || name == "CLAUDE.md")
        && path
            .parent()
            .is_some_and(|parent| canonical(parent) == canonical(dir))
    {
        let item = InPlace {
            kind: Kind::Rules,
            path: path.to_path_buf(),
        };
        if !found.in_place.contains(&item) {
            found.in_place.push(item);
        }
        return;
    }
    if found.files.iter().any(|item| item.from == path) {
        return;
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let taken = |to: &str| {
        found
            .files
            .iter()
            .any(|item| item.scope == *scope && item.to == Path::new("rules").join(to))
    };
    let mut to = format!("aider-{stem}.md");
    let mut number = 2;
    while taken(&to) {
        to = format!("aider-{stem}-{number}.md");
        number += 1;
    }
    let Some(text) = read_text(found, path) else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }
    // Aider follows no `@path` lines, so none are followed here either.
    let body = match frontmatter::split(&text) {
        Some(_) => text,
        None => {
            let mut meta = Map::new();
            meta.insert(
                "description".to_string(),
                Value::String(format!("Instructions from Aider ({name})")),
            );
            meta.insert("always".to_string(), Value::Bool(true));
            with_frontmatter(&meta, &text)
        }
    };
    found.files.push(FileItem {
        kind: Kind::Rules,
        scope: scope.clone(),
        from: path.to_path_buf(),
        to: Path::new("rules").join(to),
        body: Body::Text(body),
        notes: Vec::new(),
    });
}

// ---------------------------------------------------------------- chats

/// One run of Aider in the history file.
struct Session<'a> {
    /// When it started, with a number when another started in the same second. A history only
    /// grows at its end, so this stays the same.
    id: String,
    started: &'a str,
    lines: Vec<&'a str>,
}

fn sessions(text: &str) -> Vec<Session<'_>> {
    let mut out: Vec<Session> = Vec::new();
    for line in text.lines() {
        if let Some(started) = line.strip_prefix(STARTED) {
            let started = started.trim();
            let before = out.iter().filter(|session| session.started == started).count();
            let id = match before {
                0 => started.to_string(),
                n => format!("{started} #{}", n + 1),
            };
            out.push(Session {
                id,
                started,
                lines: Vec::new(),
            });
        } else if let Some(session) = out.last_mut() {
            session.lines.push(line);
        }
    }
    out
}

/// What the user typed. Aider ends these lines with two spaces, which tells them from a
/// heading of a reply.
fn typed(line: &str) -> Option<&str> {
    line.strip_prefix("#### ")
        .filter(|_| line.ends_with("  "))
        .map(str::trim_end)
}

/// Aider's own output, written the same way with `> `.
fn printed(line: &str) -> Option<&str> {
    line.strip_prefix("> ")
        .filter(|_| line.ends_with("  "))
        .map(str::trim_end)
}

fn chats(found: &mut Found, file: &Path, project: &Path) {
    let Some(text) = read_text(found, file) else {
        return;
    };
    for session in sessions(&text) {
        // Every start of Aider writes a header; one nobody typed in is no conversation.
        let Some(first) = session.lines.iter().find_map(|line| typed(line)) else {
            continue;
        };
        found.chats.push(ChatRef {
            file: file.to_path_buf(),
            id: session.id,
            cwd: Some(project.to_path_buf()),
            title: title_of(first),
        });
    }
}

pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    let text = std::fs::read_to_string(&reference.file).map_err(|e| e.to_string())?;
    let session = sessions(&text)
        .into_iter()
        .find(|session| session.id == reference.id)
        .ok_or("the history no longer holds this session")?;
    // Aider writes local time.
    let created = session
        .started
        .parse::<jiff::civil::DateTime>()
        .ok()
        .and_then(|at| at.to_zoned(jiff::tz::TimeZone::system()).ok())
        .map(|at| at.timestamp());

    #[derive(Clone, Copy, PartialEq)]
    enum Who {
        User,
        Aider,
        Model,
    }
    let mut turns = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut who = Who::Model;
    let mut close = |who: Who, block: &mut Vec<&str>| {
        let said = block.join("\n").trim().to_string();
        block.clear();
        if said.is_empty() {
            return;
        }
        let kind = match who {
            Who::User => TurnKind::User(vec![Block::text(said)]),
            Who::Aider => TurnKind::Note {
                name: "aider_output".to_string(),
                data: Value::String(said),
            },
            Who::Model => TurnKind::Assistant {
                blocks: vec![Block::text(said)],
                model: None,
                api: None,
                usage: Default::default(),
                failed: false,
            },
        };
        turns.push(Turn { at: created, kind });
    };
    for line in session.lines {
        let (next, line) = match (typed(line), printed(line)) {
            (Some(said), _) => (Who::User, said),
            (_, Some(said)) => (Who::Aider, said),
            // An empty line belongs to what surrounds it.
            _ if line.trim().is_empty() => (who, ""),
            _ => (Who::Model, line),
        };
        if next != who {
            close(who, &mut block);
            who = next;
        }
        block.push(line);
    }
    close(who, &mut block);
    Ok(Chat {
        id: reference.id.clone(),
        title: reference.title.clone(),
        cwd: reference.cwd.clone(),
        created,
        turns,
        ..Chat::default()
    })
}
