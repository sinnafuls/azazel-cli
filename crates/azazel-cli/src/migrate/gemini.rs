//! Gemini CLI: `~/.gemini` (`settings.json`, `.env`, skills, TOML commands, agents, `GEMINI.md`,
//! and the chats and memories of each project under `tmp/`).
//!
//! What Qwen Code, which grew out of it, lays out the same way is here too: settings files with
//! comments, MCP servers, commands, context files and message parts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use azazel_ai::{Block, Usage};
use azazel_core::frontmatter;
use azazel_core::paths::canonical;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::convert::{
    Env, Providers, add_agents, add_context_file, add_skills, api_of_provider, env_lines, markdown_files,
    provider_of_variable, read_json, read_text, redact_email, time_of, title_of, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Login, MemoryItem, Role, Scope, Secret, Server,
    Source, Turn, TurnKind,
};
use super::pi;

/// Gemini CLI's home: `.gemini` in `GEMINI_CLI_HOME`, else in the user's home.
pub fn root(env: &Env) -> PathBuf {
    home_of(env).join(".gemini")
}

fn home_of(env: &Env) -> PathBuf {
    env.var("GEMINI_CLI_HOME")
        .map_or_else(|| env.home.clone(), PathBuf::from)
}

// ---------------------------------------------------------------- shared with Qwen Code

/// `text` without its `//` and `/* */` comments, which the settings files may have.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if quoted {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('/', Some('/')) => while chars.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut star = false;
                for c in chars.by_ref() {
                    if star && c == '/' {
                        break;
                    }
                    star = c == '*';
                }
            }
            _ => {
                quoted = c == '"';
                out.push(c);
            }
        }
    }
    out
}

/// A `settings.json` that may be absent or commented.
pub(super) fn settings_file(found: &mut Found, file: &Path) -> Value {
    let Some(text) = read_text(found, file) else {
        return Value::Null;
    };
    match serde_json::from_str(&strip_comments(&text)) {
        Ok(value) => value,
        Err(e) => {
            found.problem(file, format!("not valid JSON: {e}"));
            Value::Null
        }
    }
}

/// The value at `path` of a settings file, when it is a string that says something.
pub(super) fn text_at<'a>(settings: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter()
        .try_fold(settings, |value, key| value.get(key))?
        .as_str()
        .filter(|text| !text.is_empty())
}

/// `$NAME` as `${NAME}`, the one form azazel fills in.
fn braced(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let name = &rest[..len];
        if name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            out.push_str(&format!("${{{name}}}"));
            rest = &rest[len..];
        } else {
            out.push('$');
        }
    }
    out.push_str(rest);
    out
}

fn braced_values(value: &mut Value) {
    match value {
        Value::String(text) => *text = braced(text),
        Value::Array(items) => items.iter_mut().for_each(braced_values),
        Value::Object(map) => map.values_mut().for_each(braced_values),
        _ => {}
    }
}

/// The `mcpServers` of a settings file, in the shape the MCP import takes.
pub(super) fn add_servers(found: &mut Found, settings: &Value, scope: &Scope) {
    let excluded: Vec<&str> = settings["mcp"]["excluded"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let allowed: Vec<&str> = settings["mcp"]["allowed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    for (name, entry) in settings["mcpServers"].as_object().into_iter().flatten() {
        let mut entry = entry.clone();
        let mut timeout = None;
        if let Some(fields) = entry.as_object_mut() {
            // `httpUrl` wins over `url` there.
            if fields.contains_key("httpUrl") {
                fields.remove("url");
                fields.insert("type".to_string(), json!("http"));
            }
            // Milliseconds there, seconds here.
            timeout = fields
                .remove("timeout")
                .and_then(|value| value.as_u64())
                .filter(|millis| *millis > 0)
                .map(|millis| millis.div_ceil(1000));
            if excluded.contains(&name.as_str()) || (!allowed.is_empty() && !allowed.contains(&name.as_str()))
            {
                fields.insert("enabled".to_string(), json!(false));
            }
            if fields.get("trust").and_then(Value::as_bool) == Some(true) {
                found.lossy(
                    Kind::Mcp,
                    format!(
                        "server {name}: `trust` is not carried over; its calls follow azazel's permissions"
                    ),
                );
            }
            if fields.contains_key("oauth") || fields.contains_key("authProviderType") {
                found.lossy(
                    Kind::Mcp,
                    format!("server {name}: its sign-in is not carried over; sign in with `azazel mcp login {name}`"),
                );
            }
        }
        braced_values(&mut entry);
        found.servers.push(Server {
            scope: scope.clone(),
            name: name.clone(),
            entry,
            timeout,
        });
    }
}

/// A prompt of a command with `{{args}}` as azazel writes it. What has no counterpart stays as
/// written and is noted.
fn command_prompt(prompt: &str, notes: &mut Vec<String>) -> String {
    if prompt.contains("!{") {
        notes.push("`!{...}` shell lines are left as written: azazel does not run them".to_string());
    }
    if prompt.contains("@{") {
        notes.push("`@{...}` file inclusions are left as written".to_string());
    }
    let dollar = prompt.match_indices('$').any(|(at, _)| {
        let after = &prompt[at + 1..];
        after.starts_with(|c: char| c.is_ascii_digit() || c == '{' || c == '@')
            || after.starts_with("ARGUMENTS")
    });
    if dollar {
        notes.push("a `$` placeholder in the text is filled in by azazel; check it".to_string());
    }
    match prompt.contains("{{args}}") {
        true => prompt.replace("{{args}}", "$ARGUMENTS"),
        // Without a place for them, what is typed after the command follows the prompt.
        false => format!("{}\n\n$ARGUMENTS", prompt.trim_end()),
    }
}

/// The files with `extension` below `dir`.
fn files_below(dir: &Path, extension: &str, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if depth < 6 {
                files_below(&path, extension, depth + 1, out);
            }
        } else if path.extension().is_some_and(|ext| ext == extension) {
            out.push(path);
        }
    }
}

/// The custom commands below `dir`: TOML files, and Markdown files with `markdown` (Qwen Code).
/// A command in a subdirectory keeps its path, which names it in azazel too.
pub(super) fn add_toml_commands(found: &mut Found, dir: &Path, scope: &Scope, markdown: bool) {
    let mut files = Vec::new();
    files_below(dir, "toml", 0, &mut files);
    if markdown {
        files_below(dir, "md", 0, &mut files);
    }
    let mut taken = HashSet::new();
    for file in files {
        let Some(text) = read_text(found, &file) else {
            continue;
        };
        let Ok(relative) = file.strip_prefix(dir) else {
            continue;
        };
        let to = Path::new("commands").join(relative).with_extension("md");
        if !taken.insert(to.clone()) {
            found.lossy(
                Kind::Commands,
                format!(
                    "{}: another command has this name; it is left out",
                    file.display()
                ),
            );
            continue;
        }
        let (description, prompt) = if file.extension().is_some_and(|ext| ext == "md") {
            match frontmatter::split(&text) {
                Some((yaml, body)) => {
                    let meta = frontmatter::parse(yaml).unwrap_or_default();
                    let description = meta.get("description").and_then(Value::as_str);
                    (description.map(str::to_string), body.to_string())
                }
                None => (None, text.clone()),
            }
        } else {
            let table = match toml::from_str::<toml::Table>(&text) {
                Ok(table) => table,
                Err(e) => {
                    found.problem(&file, format!("not valid TOML: {}", e.message()));
                    continue;
                }
            };
            let field = |key: &str| table.get(key).and_then(toml::Value::as_str).map(str::to_string);
            let Some(prompt) = field("prompt") else {
                found.lossy(
                    Kind::Commands,
                    format!("{}: it has no `prompt`; it is left out", file.display()),
                );
                continue;
            };
            (field("description"), prompt)
        };
        let mut notes = Vec::new();
        let body = command_prompt(&prompt, &mut notes);
        let mut meta = Map::new();
        if let Some(description) = description {
            meta.insert("description".to_string(), Value::String(description));
        }
        found.files.push(FileItem {
            kind: Kind::Commands,
            scope: scope.clone(),
            from: file,
            to,
            body: Body::Text(with_frontmatter(&meta, &body)),
            notes,
        });
    }
}

/// The names the context files of a settings file go by: `context.fileName`, a name or a list.
pub(super) fn context_names(settings: &Value, default: &[&str]) -> Vec<String> {
    let named = &settings["context"]["fileName"];
    let names: Vec<&str> = match named {
        Value::String(name) => vec![name],
        Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
        _ => default.to_vec(),
    };
    // A name, not a path: it is joined to directories.
    names
        .into_iter()
        .filter(|name| !name.is_empty() && !name.contains(['/', '\\']) && *name != "..")
        .map(str::to_string)
        .collect()
}

/// The context files of `dir` called `names`: azazel reads those in `read` where they are, the
/// rest become rules.
pub(super) fn add_context_files(
    found: &mut Found,
    env: &Env,
    dir: &Path,
    scope: &Scope,
    names: &[String],
    read: &[&str],
) {
    for name in names {
        let file = dir.join(name);
        if !file.is_file() {
            continue;
        }
        if read.contains(&name.as_str()) {
            found.in_place.push(InPlace {
                kind: Kind::Rules,
                path: file,
            });
        } else {
            let prefix = found.source.name();
            let rule = format!("{prefix}-{}.md", name.trim_end_matches(".md").to_lowercase());
            add_context_file(found, &file, scope, &rule, env);
        }
    }
}

/// `dir` as azazel writes a directory, when it is there.
pub(super) fn resolved(dir: &str) -> PathBuf {
    let dir = PathBuf::from(dir);
    match dir.is_dir() {
        true => canonical(&dir),
        false => dir,
    }
}

pub(super) fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The parts of a message's content: a string, a part, or a list of either.
pub(super) fn parts_of(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) => vec![json!({ "text": text })],
        Value::Array(items) => items.iter().flat_map(parts_of).collect(),
        Value::Object(_) => vec![content.clone()],
        _ => Vec::new(),
    }
}

/// The text and images of `parts`. Calls, results and thoughts are not among them.
pub(super) fn blocks_of(parts: &[Value]) -> Vec<Block> {
    parts
        .iter()
        .filter(|part| part["thought"].as_bool() != Some(true))
        .filter_map(|part| {
            if let Some(text) = part["text"].as_str() {
                return (!text.is_empty()).then(|| Block::Text {
                    text: text.to_string(),
                });
            }
            let data = part.get("inlineData")?;
            Some(Block::Image {
                mime: data["mimeType"].as_str()?.to_string(),
                data: data["data"].as_str()?.to_string(),
            })
        })
        .collect()
}

/// What a `functionResponse` gave back, and whether it says the call failed.
pub(super) fn response_of(response: &Value) -> (Vec<Block>, bool) {
    let body = &response["response"];
    let failed = body.get("error").is_some();
    let said = body.get("error").or_else(|| body.get("output")).unwrap_or(body);
    let text = match said {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let mut blocks = vec![Block::Text { text }];
    blocks.extend(blocks_of(&parts_of(&response["parts"])));
    (blocks, failed)
}

/// The memory files of one directory: each topic file is a memory; a lone `MEMORY.md` is read
/// item by item.
pub(super) fn add_memories(found: &mut Found, dir: &Path, scope: &Scope) {
    let (index, topics): (Vec<PathBuf>, Vec<PathBuf>) = markdown_files(dir, true)
        .into_iter()
        // What was put away is no longer remembered.
        .filter(|file| {
            !file
                .strip_prefix(dir)
                .is_ok_and(|below| below.starts_with("archive"))
        })
        .partition(|file| file.file_name().is_some_and(|name| name == "MEMORY.md"));
    for file in &topics {
        let Some(text) = read_text(found, file) else {
            continue;
        };
        let (meta, body) = match frontmatter::split(&text) {
            Some((yaml, body)) => (frontmatter::parse(yaml).unwrap_or_default(), body),
            None => (Map::new(), text.as_str()),
        };
        let kind = match meta.get("type").and_then(Value::as_str) {
            Some("user") => "preference",
            Some("feedback") => "convention",
            _ => "fact",
        };
        if !body.trim().is_empty() {
            found.memories.push(MemoryItem {
                scope: scope.clone(),
                kind,
                text: body.trim().to_string(),
            });
        }
    }
    if !topics.is_empty() {
        return;
    }
    for file in &index {
        let Some(text) = read_text(found, file) else {
            continue;
        };
        let mut prose = false;
        for line in text.lines().map(str::trim) {
            let item = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
            if let Some(item) = item.map(str::trim).filter(|item| !item.is_empty()) {
                found.memories.push(MemoryItem {
                    scope: scope.clone(),
                    kind: "fact",
                    text: item.to_string(),
                });
            } else {
                prose |= !line.is_empty() && !line.starts_with('#');
            }
        }
        if prose {
            found.lossy(
                Kind::Memory,
                format!(
                    "{}: only its list items become memories; the other text is left out",
                    file.display()
                ),
            );
        }
    }
}

/// Names what of a settings file azazel has no place for.
pub(super) fn note_left_out(found: &mut Found, settings: &Value, at: &str) {
    for (path, kind, what) in [
        (&["hooks"][..], Kind::Settings, "hooks"),
        (
            &["tools", "allowed"],
            Kind::Settings,
            "the tools allowed without asking",
        ),
        (&["tools", "exclude"], Kind::Settings, "the excluded tools"),
        (&["tools", "core"], Kind::Settings, "the list of core tools"),
        (&["permissions"], Kind::Settings, "the permission rules"),
    ] {
        let value = path.iter().try_fold(settings, |value, key| value.get(key));
        if value.is_some() {
            found.lossy(kind, format!("{at}: {what} are not converted"));
        }
    }
}

/// The approval mode a settings file asks for. One that asks nothing becomes `auto`.
pub(super) fn approval_mode(found: &mut Found, from: &str, mode: &str) {
    let mapped = match mode {
        "default" => Some("manual"),
        "auto_edit" | "auto-edit" => Some("accept-edits"),
        "plan" => Some("plan"),
        "auto" | "yolo" => Some("auto"),
        _ => None,
    };
    pi::setting(
        found,
        from,
        &json!(mode),
        &["permissions", "mode"],
        mapped.map(|mode| toml::Value::String(mode.to_string())),
    );
}

// ---------------------------------------------------------------- Gemini CLI

/// The directories of `tmp/`, each with the project it belongs to when that can be told.
fn project_dirs(root: &Path, also: &[&Path]) -> Vec<(PathBuf, Option<PathBuf>)> {
    let mut quiet = Found::new(Source::Gemini, root);
    let registry = read_json(&mut quiet, &root.join("projects.json")).unwrap_or(Value::Null);
    let mut by_id: HashMap<String, String> = HashMap::new();
    let mut known: Vec<String> = also
        .iter()
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect();
    for (path, id) in registry["projects"].as_object().into_iter().flatten() {
        known.push(path.clone());
        if let Some(id) = id.as_str() {
            by_id.insert(id.to_string(), path.clone());
        }
    }
    let trusted = read_json(&mut quiet, &root.join("trustedFolders.json")).unwrap_or(Value::Null);
    known.extend(
        trusted
            .as_object()
            .into_iter()
            .flatten()
            .map(|(path, _)| path.clone()),
    );

    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root.join("tmp"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    let marked: Vec<Option<String>> = dirs
        .iter()
        .map(|dir| {
            let text = std::fs::read_to_string(dir.join(".project_root")).ok()?;
            Some(text.trim().to_string()).filter(|text| !text.is_empty())
        })
        .collect();
    known.extend(marked.iter().flatten().cloned());
    // The lists keep Windows paths in lower case; the hash was of the path as it is on disk.
    let on_disk: Vec<String> = known
        .iter()
        .map(|path| resolved(path).to_string_lossy().into_owned())
        .collect();
    known.extend(on_disk);

    // Directories of older versions are named by the hash of the path.
    let mut by_hash: HashMap<String, String> = HashMap::new();
    for path in &known {
        by_hash.insert(sha256_hex(path), path.clone());
        // The drive letter is written either way.
        if path.get(1..2) == Some(":") {
            for other in [path[..1].to_uppercase(), path[..1].to_lowercase()] {
                let other = format!("{other}{}", &path[1..]);
                by_hash.insert(sha256_hex(&other), other);
            }
        }
    }
    dirs.into_iter()
        .zip(marked)
        .map(|(dir, marked)| {
            let name = dir.file_name().map(|name| name.to_string_lossy().into_owned());
            let name = name.unwrap_or_default();
            let cwd = marked
                .or_else(|| by_id.get(&name).cloned())
                .or_else(|| by_hash.get(&name).cloned());
            (dir, cwd.as_deref().map(resolved))
        })
        .collect()
}

/// The title the first lines of a chat give away.
fn title_in_head(file: &Path) -> Option<String> {
    // A legacy chat is one JSON object: its title comes when it is read.
    if file.extension().is_none_or(|ext| ext != "jsonl") {
        return None;
    }
    let reader = BufReader::new(std::fs::File::open(file).ok()?);
    reader
        .split(b'\n')
        .map_while(Result::ok)
        .take(40)
        .find_map(|line| {
            let record: Value = serde_json::from_slice(&line).ok()?;
            if record["type"] != "user" {
                return record["summary"].as_str().and_then(title_of);
            }
            let text = text_of_parts(&parts_of(&record["content"]));
            (!ignored_prompt(&text)).then(|| title_of(&text)).flatten()
        })
}

/// The chats of one project: `session-*.jsonl`, or `.json` of older versions.
fn chats_in(dir: &Path, cwd: Option<&Path>) -> Vec<ChatRef> {
    let mut by_stem: BTreeMap<String, PathBuf> = BTreeMap::new();
    for file in std::fs::read_dir(dir.join("chats"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
    {
        let extension = file.extension().and_then(|ext| ext.to_str());
        let Some(stem) = file.file_stem().map(|stem| stem.to_string_lossy().into_owned()) else {
            continue;
        };
        match extension {
            Some("jsonl") => {
                by_stem.insert(stem, file);
            }
            Some("json") if stem.starts_with("session-") => {
                by_stem.entry(stem).or_insert(file);
            }
            _ => {}
        }
    }
    by_stem
        .into_iter()
        .map(|(id, file)| ChatRef {
            title: title_in_head(&file),
            id,
            cwd: cwd.map(Path::to_path_buf),
            file,
        })
        .collect()
}

/// The provider the way of signing in stands for.
fn provider_of_auth(selected: Option<&str>) -> Option<&'static str> {
    match selected {
        Some("oauth-personal" | "compute-default-credentials") => Some("google-gemini-cli"),
        Some("vertex-ai") => None,
        _ => Some("google"),
    }
}

fn secrets(found: &mut Found, env: &Env, root: &Path, selected: Option<&str>) {
    // The first of the two that is there, as Gemini CLI reads them.
    let ours = root.join(".env");
    let (file, origin) = match ours.is_file() {
        true => (ours, ".gemini/.env"),
        false => (home_of(env).join(".env"), "~/.env"),
    };
    let mut others = Vec::new();
    for (name, value) in read_text(found, &file)
        .map(|text| env_lines(&text))
        .unwrap_or_default()
    {
        // The home's own `.env` is the user's: only Gemini's keys are taken from it.
        let gemini = matches!(name.as_str(), "GEMINI_API_KEY" | "GOOGLE_API_KEY");
        if origin == "~/.env" && !gemini {
            continue;
        }
        match provider_of_variable(&name) {
            Some(provider) if !found.keys.iter().any(|key| key.provider == provider) => {
                found.keys.push(Key {
                    provider,
                    key: Secret::new(value),
                    origin: format!("{origin} ({name})"),
                });
            }
            Some(_) => {}
            None => others.push(name),
        }
    }
    if !others.is_empty() {
        found.lossy(
            Kind::Settings,
            format!("these variables are not carried over: {}", others.join(", ")),
        );
    }
    if root.join("gemini-credentials.json").is_file() {
        found.lossy(
            Kind::Keys,
            "gemini-credentials.json is encrypted and not read; set the key again with `azazel login google --key`",
        );
    } else if selected == Some("gemini-api-key") && !found.keys.iter().any(|key| key.provider == "google") {
        found.lossy(
            Kind::Keys,
            "no key in a `.env` file: one kept in the system keychain is not read",
        );
    }
    // Only that the file is there is looked at, never what is in it.
    if root.join("oauth_creds.json").is_file() || selected == Some("oauth-personal") {
        let mut quiet = Found::new(Source::Gemini, root);
        let who = read_json(&mut quiet, &root.join("google_accounts.json"))
            .and_then(|accounts| accounts["active"].as_str().map(redact_email));
        found.logins.push(Login {
            provider: "google-gemini-cli".to_string(),
            who,
        });
    }
    if root.join("mcp-oauth-tokens.json").is_file() {
        found.lossy(
            Kind::Mcp,
            "the sign-ins of MCP servers are not copied; `azazel mcp login <server>` makes them again",
        );
    }
}

pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !root.is_dir() {
        return None;
    }
    let mut found = Found::new(Source::Gemini, &root);
    let home = Scope::Home;
    let settings = settings_file(&mut found, &root.join("settings.json"));
    let selected = text_at(&settings, &["security", "auth", "selectedType"]);
    secrets(&mut found, env, &root, selected);

    if let Some(model) = text_at(&settings, &["model", "name"]) {
        match provider_of_auth(selected) {
            Some(provider) => {
                let chain = Providers::default().chain(
                    &mut found,
                    "the default model",
                    &[format!("{provider}/{model}")],
                );
                if !chain.is_empty() {
                    found.roles.push(Role {
                        name: "default".to_string(),
                        chain,
                    });
                }
            }
            None => found.lossy(
                Kind::Models,
                format!("the default model {model}: azazel has no provider for Vertex AI sign-ins"),
            ),
        }
    }
    if let Some(theme) = text_at(&settings, &["ui", "theme"]) {
        pi::theme_setting(&mut found, "ui.theme", theme);
    }
    if let Some(mode) = text_at(&settings, &["general", "defaultApprovalMode"]) {
        approval_mode(&mut found, "general.defaultApprovalMode", mode);
    }
    note_left_out(&mut found, &settings, "settings.json");
    add_servers(&mut found, &settings, &home);

    add_skills(&mut found, &root.join("skills"), &home);
    let shared = home_of(env).join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
    add_toml_commands(&mut found, &root.join("commands"), &home, false);
    add_agents(&mut found, &root.join("agents"), &home, &Providers::default());
    let names = context_names(&settings, &["GEMINI.md"]);
    add_context_files(&mut found, env, &root, &home, &names, &[]);
    for (dir, what) in [("extensions", "extensions"), ("policies", "policy files")] {
        if std::fs::read_dir(root.join(dir)).is_ok_and(|mut entries| entries.next().is_some()) {
            found.lossy(Kind::Settings, format!("{what} under {dir}/ are not converted"));
        }
    }

    let mut unknown = 0usize;
    for (dir, cwd) in project_dirs(&root, &[project]) {
        let chats = chats_in(&dir, cwd.as_deref());
        let memory = dir.join("memory");
        if cwd.is_none() && (!chats.is_empty() || memory.is_dir()) {
            unknown += 1;
        }
        found.chats.extend(chats);
        if let Some(cwd) = cwd
            && memory.is_dir()
        {
            add_memories(&mut found, &memory, &Scope::Project(cwd));
        }
    }
    if unknown > 0 {
        found.lossy(
            Kind::Chats,
            format!(
                "{unknown} directories under tmp/ are named by a hash of a path that could not be recovered; \
                 their chats and memories are left out. Run the \
                 migration from such a project to recover it"
            ),
        );
    }
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Gemini CLI holds for `project` alone.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    // In the home directory these are the user's own, already read.
    if canonical(project) == canonical(&home_of(env)) {
        return;
    }
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".gemini");
    let settings = settings_file(found, &ours.join("settings.json"));
    add_servers(found, &settings, &here);
    note_left_out(found, &settings, ".gemini/settings.json");
    if settings.get("model").is_some() {
        found.lossy(
            Kind::Settings,
            ".gemini/settings.json: the project's model is not converted",
        );
    }
    if ours.join(".env").is_file() {
        found.lossy(Kind::Keys, ".gemini/.env of this project is not read");
    }
    add_skills(found, &ours.join("skills"), &here);
    let shared = project.join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
    add_toml_commands(found, &ours.join("commands"), &here, false);
    add_agents(found, &ours.join("agents"), &here, &Providers::default());
    let names = context_names(&settings, &["GEMINI.md"]);
    add_context_files(found, env, project, &here, &names, &["GEMINI.md", "AGENTS.md"]);
}

/// The projects Gemini CLI lists.
pub fn known_dirs(env: &Env) -> Vec<PathBuf> {
    project_dirs(&root(env), &[])
        .into_iter()
        .filter_map(|(_, cwd)| cwd)
        .collect()
}

// ---------------------------------------------------------------- chats

pub(super) fn text_of_parts(parts: &[Value]) -> String {
    parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A user message that is no prompt: what Gemini CLI adds itself, and its own commands.
fn ignored_prompt(text: &str) -> bool {
    let text = text.trim();
    ["<session_context>", "<hook_context>", "/", "?"]
        .iter()
        .any(|start| text.starts_with(start))
}

/// The reply Gemini CLI writes itself to a compaction's summary.
const SUMMARY_ACK: &str = "Got it. Thanks for the additional context";

fn said_in(message: &Value) -> String {
    text_of_parts(&parts_of(&message["content"]))
}

/// A user message with a snapshot in it; the model's scratchpad may come before it.
fn holds_snapshot(message: &Value) -> bool {
    message["type"] == "user" && said_in(message).contains("<state_snapshot>")
}

/// A compaction's summary, and not a prompt that quotes one.
fn is_summary(message: &Value, next: Option<&Value>) -> bool {
    if !holds_snapshot(message) {
        return false;
    }
    let text = said_in(message);
    let text = text.trim_start();
    text.starts_with("<state_snapshot>")
        || text.starts_with("<scratchpad>")
        || next.is_some_and(|next| said_in(next).starts_with(SUMMARY_ACK))
}

/// The messages of a chat as its records leave them.
#[derive(Default)]
struct History {
    /// Messages a compaction took out of the model's context.
    compacted: Vec<Value>,
    /// Messages taken out with no summary to stand for them.
    lost: usize,
    order: Vec<String>,
    messages: HashMap<String, Value>,
    meta: Map<String, Value>,
}

impl History {
    fn put(&mut self, message: &Value) {
        let Some(id) = message["id"].as_str() else { return };
        if self.messages.insert(id.to_string(), message.clone()).is_none() {
            self.order.push(id.to_string());
        }
    }

    fn patch(&mut self, patch: &Value) {
        let Some(message) = patch["id"].as_str().and_then(|id| self.messages.get_mut(id)) else {
            return;
        };
        if let Some(content) = patch.get("content") {
            message["content"] = content.clone();
        }
        let Some(calls) = message.get_mut("toolCalls").and_then(Value::as_array_mut) else {
            return;
        };
        for change in patch["toolCalls"].as_array().into_iter().flatten() {
            let (Some(id), Some(result)) = (change["id"].as_str(), change.get("result")) else {
                continue;
            };
            if let Some(call) = calls
                .iter_mut()
                .filter_map(Value::as_object_mut)
                .find(|call| call.get("id").and_then(Value::as_str) == Some(id))
            {
                call.insert("result".to_string(), result.clone());
            }
        }
    }

    fn apply(&mut self, record: &Value) {
        if let Some(to) = record["$rewindTo"].as_str() {
            let from = self.order.iter().position(|id| id == to).unwrap_or(0);
            for id in self.order.split_off(from) {
                self.messages.remove(&id);
            }
        } else if let Some(set) = record["$set"].as_object() {
            if let Some(messages) = set.get("messages").and_then(Value::as_array) {
                self.order.clear();
                self.messages.clear();
                messages.iter().for_each(|message| self.put(message));
            }
            self.meta.extend(set.clone());
        } else if let Some(patch) = record.get("$patch") {
            self.patch(patch);
            for update in patch["updates"].as_array().into_iter().flatten() {
                self.patch(update);
            }
            let removed: Vec<&str> = patch["removeIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if !removed.is_empty() {
                let gone: Vec<Value> = self
                    .order
                    .iter()
                    .filter(|id| removed.contains(&id.as_str()))
                    .filter_map(|id| self.messages.remove(id))
                    .collect();
                self.order.retain(|id| !removed.contains(&id.as_str()));
                // A compaction writes its summary and what it keeps anew and removes what was
                // there: the removed messages were said all the same.
                if self.messages.values().any(holds_snapshot) {
                    self.compacted.extend(gone);
                } else {
                    self.lost += gone
                        .iter()
                        .filter(|message| match message["type"].as_str() {
                            Some("user") => !ignored_prompt(&said_in(message)),
                            kind => kind == Some("gemini"),
                        })
                        .count();
                }
            }
            if let Some(order) = patch["orderIds"].as_array() {
                let ordered: Vec<String> = order
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| self.messages.contains_key(*id))
                    .map(str::to_string)
                    .collect();
                self.order.retain(|id| !ordered.contains(id));
                self.order.extend(ordered);
            }
        } else if record.get("id").is_some() {
            self.put(record);
        } else if let Some(meta) = record.as_object() {
            self.meta.extend(meta.clone());
            for message in record["messages"].as_array().into_iter().flatten() {
                self.put(message);
            }
        }
    }

    fn into_messages(mut self) -> (Vec<Value>, Map<String, Value>, usize) {
        let mut messages = self.compacted;
        messages.extend(self.order.iter().filter_map(|id| self.messages.remove(id)));
        (messages, self.meta, self.lost)
    }
}

/// The records of a chat file, and how many lines could not be read.
fn history_of(file: &Path) -> Result<(History, usize), String> {
    let mut history = History::default();
    let mut unread = 0usize;
    if file.extension().is_some_and(|ext| ext == "jsonl") {
        let reader = BufReader::new(std::fs::File::open(file).map_err(|e| e.to_string())?);
        for line in reader.split(b'\n') {
            let line = line.map_err(|e| e.to_string())?;
            let line = String::from_utf8_lossy(&line);
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(record) => history.apply(&record),
                Err(_) => unread += 1,
            }
        }
    } else {
        let text = std::fs::read(file).map_err(|e| e.to_string())?;
        let record: Value = serde_json::from_str(&String::from_utf8_lossy(&text))
            .map_err(|e| format!("not valid JSON: {e}"))?;
        history.apply(&record);
    }
    Ok((history, unread))
}

/// The turns of `messages`, added to `chat`.
fn add_turns(chat: &mut Chat, messages: &[Value], provider: &str) {
    // A result is in the call's record, or in a later message of its own.
    let mut results: HashMap<&str, (Vec<Block>, bool)> = HashMap::new();
    let listed: Vec<Vec<Value>> = messages
        .iter()
        .map(|message| parts_of(&message["content"]))
        .collect();
    for (message, parts) in messages.iter().zip(&listed) {
        for part in parts {
            let response = &part["functionResponse"];
            if let Some(id) = response["id"].as_str() {
                results.insert(id, response_of(response));
            }
        }
        for call in message["toolCalls"].as_array().into_iter().flatten() {
            let Some(id) = call["id"].as_str() else { continue };
            let failed = matches!(call["status"].as_str(), Some("error" | "cancelled"));
            let mut content = Vec::new();
            let mut said_failed = false;
            for part in parts_of(&call["result"]) {
                if let Some(response) = part.get("functionResponse") {
                    let (blocks, error) = response_of(response);
                    content.extend(blocks);
                    said_failed |= error;
                } else {
                    content.extend(blocks_of(std::slice::from_ref(&part)));
                }
            }
            if !content.is_empty() {
                results.insert(id, (content, failed || said_failed));
            }
        }
    }

    let mut called: HashSet<String> = HashSet::new();
    let mut after_summary = false;
    for (index, (message, parts)) in messages.iter().zip(&listed).enumerate() {
        let at = time_of(message.get("timestamp"));
        match message["type"].as_str() {
            Some("user") if is_summary(message, messages.get(index + 1)) => {
                // What was kept is written again after this, under the same call ids.
                called.clear();
                after_summary = true;
                chat.turns.push(Turn {
                    at,
                    kind: TurnKind::Compaction {
                        summary: text_of_parts(parts),
                        tokens_before: 0,
                        kept: 0,
                    },
                });
            }
            Some("user") => {
                let text = text_of_parts(parts);
                let blocks = blocks_of(parts);
                if !blocks.is_empty() && !ignored_prompt(&text) {
                    if chat.title.is_none() {
                        chat.title = title_of(&text);
                    }
                    chat.turns.push(Turn {
                        at,
                        kind: TurnKind::User(blocks),
                    });
                }
            }
            Some("gemini") => {
                // The reply Gemini CLI writes itself to the summary.
                if std::mem::take(&mut after_summary) && text_of_parts(parts).starts_with(SUMMARY_ACK) {
                    continue;
                }
                let mut blocks: Vec<Block> = message["thoughts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|thought| {
                        let text: Vec<&str> = ["subject", "description"]
                            .iter()
                            .filter_map(|key| thought[*key].as_str())
                            .collect();
                        (!text.is_empty()).then(|| Block::Thinking {
                            text: text.join("\n"),
                            signature: None,
                            redacted: false,
                        })
                    })
                    .collect();
                blocks.extend(blocks_of(parts));
                let records = message["toolCalls"].as_array().into_iter().flatten();
                let inline = parts.iter().filter_map(|part| part.get("functionCall"));
                let mut ids = Vec::new();
                for call in records.chain(inline) {
                    let (Some(id), Some(name)) = (call["id"].as_str(), call["name"].as_str()) else {
                        continue;
                    };
                    if !called.insert(id.to_string()) {
                        continue;
                    }
                    ids.push(id);
                    blocks.push(Block::ToolCall {
                        id: id.to_string(),
                        name: name.to_string(),
                        input: call.get("args").cloned().unwrap_or_else(|| json!({})),
                        signature: None,
                    });
                }
                if blocks.is_empty() {
                    continue;
                }
                let tokens = &message["tokens"];
                let count = |key: &str| tokens[key].as_u64().unwrap_or(0);
                let usage = Usage {
                    input: count("input").saturating_sub(count("cached")),
                    output: count("output") + count("thoughts"),
                    cache_read: count("cached"),
                    reasoning: count("thoughts"),
                    ..Usage::default()
                };
                chat.turns.push(Turn {
                    at,
                    kind: TurnKind::Assistant {
                        blocks,
                        model: message["model"]
                            .as_str()
                            .map(|model| (provider.to_string(), model.to_string())),
                        api: api_of_provider(provider),
                        usage,
                        failed: false,
                    },
                });
                for id in ids {
                    if let Some((content, is_error)) = results.get(id) {
                        chat.turns.push(Turn {
                            at,
                            kind: TurnKind::ToolResult {
                                call_id: id.to_string(),
                                content: content.clone(),
                                is_error: *is_error,
                            },
                        });
                    }
                }
            }
            // `info`, `warning` and `error` are lines of the screen.
            _ => {}
        }
    }
}

fn read_file_chat(file: &Path, id: &str) -> Result<(Chat, Map<String, Value>), String> {
    let (history, unread) = history_of(file)?;
    let (messages, meta, lost) = history.into_messages();
    if messages.is_empty() && unread > 0 {
        return Err(format!("none of its {unread} lines could be read"));
    }
    let mut chat = Chat {
        id: id.to_string(),
        title: meta.get("summary").and_then(Value::as_str).and_then(title_of),
        created: time_of(meta.get("startTime")),
        ..Chat::default()
    };
    add_turns(&mut chat, &messages, "google");
    if lost > 0 {
        chat.dropped.push(format!(
            "{lost} messages taken out of the conversation without a summary are not imported"
        ));
    }
    if unread > 0 {
        chat.dropped.push(format!("{unread} lines could not be read"));
    }
    Ok((chat, meta))
}

/// A chat with the conversations of the sub-agents it started.
pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    let (mut chat, meta) = read_file_chat(&reference.file, &reference.id)?;
    chat.cwd = reference.cwd.clone();
    let Some(session) = meta
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return Ok(chat);
    };
    // The directory is named by the session's id with everything odd replaced.
    let session: String = session
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            true => c,
            false => '_',
        })
        .collect();
    let Some(folder) = reference.file.parent().map(|chats| chats.join(session)) else {
        return Ok(chat);
    };
    let mut files = Vec::new();
    files_below(&folder, "jsonl", 6, &mut files);
    for file in files {
        let stem = file.file_stem().map(|stem| stem.to_string_lossy().into_owned());
        let Some(stem) = stem else { continue };
        match read_file_chat(&file, &stem) {
            Ok((mut agent, meta)) if !agent.turns.is_empty() => {
                agent.cwd = chat.cwd.clone();
                let name = meta
                    .get("subagentMetadata")
                    .and_then(|sub| sub["agentName"].as_str())
                    .map_or_else(|| stem.clone(), |agent| format!("{agent}-{stem}"));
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
