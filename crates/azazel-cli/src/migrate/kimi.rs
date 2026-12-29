//! Kimi CLI: `~/.kimi` (`config.toml`, `mcp.json`, skills, sign-ins, and the context files of
//! its sessions).

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use azazel_ai::{Block, ModelOverride, ProviderSettings, WireApi};
use azazel_core::paths::canonical;
use md5::{Digest, Md5};
use serde_json::{Value, json};

use super::convert::{
    Env, Providers, add_context_file, add_skills, image_block, json_of, read_json, read_toml, time_of,
    title_of,
};
use super::model::{
    Chat, ChatRef, Found, InPlace, Key, Kind, Login, Provider, Role, Scope, Secret, Source, Turn, TurnKind,
};
use super::pi;

/// Where Kimi CLI keeps its data: `KIMI_SHARE_DIR`, else `~/.kimi`.
pub fn root(env: &Env) -> PathBuf {
    env.dir("KIMI_SHARE_DIR", ".kimi")
}

/// The local directories `kimi.json` lists, by the name of their session directory.
fn work_dirs(root: &Path) -> Vec<(String, Option<PathBuf>)> {
    let list = read_json(&mut Found::new(Source::Kimi, root), &root.join("kimi.json"));
    let dirs = list.as_ref().and_then(|list| list["work_dirs"].as_array());
    dirs.into_iter()
        .flatten()
        .filter_map(|dir| {
            let path = dir["path"].as_str()?;
            let hash = format!("{:x}", Md5::digest(path.as_bytes()));
            Some(match dir["kaos"].as_str() {
                None | Some("local") => (hash, Some(PathBuf::from(path))),
                // A directory of another machine: no place here.
                Some(kaos) => (format!("{kaos}_{hash}"), None),
            })
        })
        .collect()
}

pub fn known_dirs(env: &Env) -> Vec<PathBuf> {
    work_dirs(&root(env))
        .into_iter()
        .filter_map(|(_, path)| path)
        .collect()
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

/// The providers, their models and the default model of `config.toml`.
fn models(found: &mut Found, config: &Value) {
    let mut known = Providers::default();
    // Kimi's name of a provider to azazel's.
    let mut ids: HashMap<&str, String> = HashMap::new();
    for (name, entry) in config["providers"].as_object().into_iter().flatten() {
        let text = |key: &str| entry[key].as_str().filter(|s| !s.is_empty());
        let what = format!("provider {name}");
        // A provider Kimi set up itself at sign-in is one azazel has built in.
        let managed = name.strip_prefix("managed:").and_then(|platform| match platform {
            "kimi-code" => Some("kimi-code"),
            "moonshot-ai" => Some("moonshot"),
            "moonshot-cn" => Some("moonshotai-cn"),
            _ => None,
        });
        let id = managed.map_or_else(|| plain_id(name), str::to_string);
        // Only the key of a provider that is carried over is saved.
        let key = text("api_key").map(|key| Key {
            provider: id.clone(),
            key: Secret::new(key),
            origin: format!("config.toml ({what})"),
        });
        if managed.is_some() {
            found.keys.extend(key);
            ids.insert(name, id);
            continue;
        }
        let api = match text("type") {
            Some("kimi" | "openai_legacy") => Some(WireApi::OpenAiChat),
            Some("openai_responses") => Some(WireApi::OpenAiResponses),
            Some("anthropic") => Some(WireApi::AnthropicMessages),
            Some("gemini" | "google_genai") => Some(WireApi::GoogleGenerative),
            _ => None,
        };
        let (Some(api), Some(base_url)) = (api, text("base_url")) else {
            found.lossy(
                Kind::Models,
                format!("{what}: it needs a `base_url` and a `type` azazel speaks; it is left out"),
            );
            continue;
        };
        found.keys.extend(key);
        let mut settings = ProviderSettings {
            api: Some(api),
            base_url: Some(base_url.to_string()),
            ..ProviderSettings::default()
        };
        for (header, value) in entry["custom_headers"].as_object().into_iter().flatten() {
            if let Some(value) = value.as_str() {
                settings.headers.insert(header.clone(), value.to_string());
            }
        }
        for dropped in ["env", "reasoning_key", "oauth"] {
            if entry.get(dropped).is_some_and(|value| !value.is_null()) {
                found.lossy(Kind::Models, format!("{what}: `{dropped}` has no equivalent"));
            }
        }
        known.add_custom(&id);
        ids.insert(name, id.clone());
        found.providers.push(Provider {
            id,
            settings,
            models: Vec::new(),
        });
    }

    // Kimi names a model by the key of its table; azazel by provider and model id.
    let mut aliases: HashMap<&str, String> = HashMap::new();
    for (alias, entry) in config["models"].as_object().into_iter().flatten() {
        let (Some(provider), Some(model)) = (entry["provider"].as_str(), entry["model"].as_str()) else {
            continue;
        };
        let Some(id) = ids.get(provider) else { continue };
        aliases.insert(alias, format!("{id}/{model}"));
        if let Some(provider) = found.providers.iter_mut().find(|provider| &provider.id == id) {
            let can = |what: &str| {
                entry["capabilities"]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|c| c == what))
            };
            let settings = ModelOverride {
                context_window: entry["max_context_size"].as_u64().filter(|size| *size > 0),
                vision: can("image_in").then_some(true),
                reasoning: (can("thinking") || can("always_thinking")).then_some(true),
                ..ModelOverride::default()
            };
            provider.models.push((model.to_string(), settings));
        }
    }
    let Some(alias) = config["default_model"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(selector) = aliases.get(alias) else {
        found.lossy(
            Kind::Models,
            format!("default_model {alias}: no model of that name has a provider azazel can use"),
        );
        return;
    };
    let chain = known.chain(found, "the default model", std::slice::from_ref(selector));
    if !chain.is_empty() {
        found.roles.push(Role {
            name: "default".to_string(),
            chain,
        });
    }
}

fn config(found: &mut Found, root: &Path) {
    let file = root.join("config.toml");
    let config = match file.is_file() {
        true => read_toml(found, &file).map(|table| json_of(&toml::Value::Table(table))),
        // What older versions wrote.
        false => read_json(found, &root.join("config.json")),
    };
    let Some(config) = config else { return };
    models(found, &config);
    if config["default_yolo"] == true {
        pi::setting(
            found,
            "default_yolo",
            &json!(true),
            &["permissions", "mode"],
            Some(toml::Value::String("auto".to_string())),
        );
    }
    let unmapped: Vec<&str> = [
        "default_thinking",
        "default_plan_mode",
        "theme",
        "hooks",
        "services",
        "loop_control",
        "background",
        "notifications",
        "extra_skill_dirs",
    ]
    .into_iter()
    .filter(|key| {
        config.get(*key).is_some_and(|value| match value {
            Value::Null => false,
            Value::Bool(on) => *on,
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
}

/// Skill directories, and a note on the skills written as a single file.
fn skills(found: &mut Found, dir: &Path, scope: &Scope) {
    add_skills(found, dir, scope);
    let flat = std::fs::read_dir(dir).into_iter().flatten().flatten();
    for path in flat.map(|entry| entry.path()) {
        if path.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md")) {
            found.lossy(
                Kind::Skills,
                format!(
                    "{}: a skill in one file; move it to `<name>/SKILL.md` to use it",
                    path.display()
                ),
            );
        }
    }
}

/// What Kimi CLI holds for `project` alone.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".kimi");
    // In the home directory these are the user's own, which `scan` has.
    if canonical(&ours) != canonical(&found.root) {
        skills(found, &ours.join("skills"), &here);
        add_context_file(found, &ours.join("AGENTS.md"), &here, "kimi-agents.md", env);
    }
    let agents = project.join("AGENTS.md");
    if agents.is_file() {
        found.in_place.push(InPlace {
            kind: Kind::Rules,
            path: agents,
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

/// Everything Kimi CLI holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if !root.is_dir() {
        return None;
    }
    let mut found = Found::new(Source::Kimi, &root);
    let home = Scope::Home;

    config(&mut found, &root);
    pi::mcp_servers(&mut found, &root.join("mcp.json"), &home, false);
    skills(&mut found, &root.join("skills"), &home);
    skills(
        &mut found,
        &env.home.join(".config").join("agents").join("skills"),
        &home,
    );
    let shared = env.home.join(".agents").join("skills");
    if shared.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: shared,
        });
    }
    // Only the names of the sign-ins: the files hold tokens.
    let mut logins: Vec<String> = std::fs::read_dir(root.join("credentials"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
        .collect();
    logins.sort();
    found.logins.extend(logins.into_iter().map(|name| Login {
        provider: plain_id(&name),
        who: None,
    }));

    found.chats = sessions(&root);
    super::scan_project(env, project, &mut found);
    Some(found)
}

// ---------------------------------------------------------------- sessions

/// `dir/<stem>.jsonl` and the files rotated out of it, oldest first.
fn rotations(current: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (current.parent(), current.file_stem().and_then(|s| s.to_str())) else {
        return vec![current.to_path_buf()];
    };
    let prefix = format!("{stem}_");
    let mut older: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let number = name
                .to_str()?
                .strip_prefix(&prefix)?
                .strip_suffix(".jsonl")?
                .parse()
                .ok()?;
            Some((number, entry.path()))
        })
        .collect();
    older.sort();
    let mut files: Vec<PathBuf> = older.into_iter().map(|(_, path)| path).collect();
    files.push(current.to_path_buf());
    files
}

fn parts(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) => vec![json!({ "type": "text", "text": text })],
        Value::Array(parts) => parts.clone(),
        _ => Vec::new(),
    }
}

fn blocks(content: &Value) -> Vec<Block> {
    parts(content)
        .iter()
        .filter_map(|part| match part["type"].as_str()? {
            "text" => part["text"].as_str().filter(|t| !t.is_empty()).map(Block::text),
            "think" => part["think"]
                .as_str()
                .filter(|t| !t.is_empty())
                .map(|text| Block::Thinking {
                    text: text.to_string(),
                    signature: None,
                    redacted: false,
                }),
            "image_url" => part["image_url"]["url"].as_str().map(image_block),
            _ => None,
        })
        .collect()
}

const COMPACTED: &str = "Previous context has been compacted.";

/// The summary, when `message` is the one a compacted context begins with.
fn summary_of(message: &Value) -> Option<String> {
    let parts = parts(&message["content"]);
    let mut texts = parts.iter().filter_map(|part| part["text"].as_str());
    texts.next()?.contains(COMPACTED).then(|| {
        let rest: Vec<&str> = texts.collect();
        rest.join("\n")
    })
}

/// Whether a text is something Kimi put into the conversation itself.
fn injected(text: &str) -> bool {
    let text = text.trim();
    text.starts_with("<system-reminder>") && text.ends_with("</system-reminder>")
        || text.starts_with("<system>CHECKPOINT ")
}

/// The user's own words in a message.
fn said(message: &Value) -> Vec<Block> {
    blocks(&message["content"])
        .into_iter()
        .filter(|block| !matches!(block, Block::Text { text } if injected(text)))
        .collect()
}

/// The messages of one context file: not the bookkeeping lines, and not what Kimi injected.
fn messages(file: &Path) -> Result<Vec<Value>, String> {
    let reader = std::fs::File::open(file)
        .map(BufReader::new)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let mut out = Vec::new();
    for line in reader.lines() {
        let line = line.map_err(|e| format!("{}: {e}", file.display()))?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match message["role"].as_str() {
            Some("assistant" | "tool") => out.push(message),
            Some("user") if !said(&message).is_empty() => out.push(message),
            _ => {}
        }
    }
    Ok(out)
}

/// When things happened, from the `wire.jsonl` beside a context.
#[derive(Default)]
struct Times {
    first: Option<jiff::Timestamp>,
    /// Of each prompt, by its text, in order.
    prompts: HashMap<String, VecDeque<jiff::Timestamp>>,
    /// Of each tool call and of its result, by the call's id.
    calls: HashMap<String, jiff::Timestamp>,
    results: HashMap<String, jiff::Timestamp>,
}

fn text_of(content: &Value) -> String {
    let parts = parts(content);
    let texts: Vec<&str> = parts.iter().filter_map(|part| part["text"].as_str()).collect();
    texts.join("\n")
}

fn times(dir: &Path) -> Times {
    let mut times = Times::default();
    let Ok(file) = std::fs::File::open(dir.join("wire.jsonl")) else {
        return times;
    };
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(at) = time_of(record.get("timestamp")) else {
            continue;
        };
        times.first.get_or_insert(at);
        let payload = &record["message"]["payload"];
        match record["message"]["type"].as_str() {
            Some("TurnBegin") => times
                .prompts
                .entry(text_of(&payload["user_input"]))
                .or_default()
                .push_back(at),
            Some("ToolCall") => {
                if let Some(id) = payload["id"].as_str() {
                    times.calls.insert(id.to_string(), at);
                }
            }
            Some("ToolResult") => {
                if let Some(id) = payload["tool_call_id"].as_str() {
                    times.results.insert(id.to_string(), at);
                }
            }
            _ => {}
        }
    }
    times
}

/// Appends the turn `message` stands for.
fn push_turn(turns: &mut Vec<Turn>, times: &mut Times, message: &Value) {
    match message["role"].as_str() {
        Some("user") => {
            let at = times
                .prompts
                .get_mut(&text_of(&message["content"]))
                .and_then(VecDeque::pop_front);
            turns.push(Turn {
                at,
                kind: TurnKind::User(said(message)),
            });
        }
        Some("assistant") => {
            let mut said = blocks(&message["content"]);
            let mut at = None;
            for call in message["tool_calls"].as_array().into_iter().flatten() {
                let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str()) else {
                    continue;
                };
                at = at.or_else(|| times.calls.get(id).copied());
                let arguments = call["function"]["arguments"].as_str().unwrap_or("{}");
                let input = serde_json::from_str::<Value>(arguments)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({ "arguments": arguments }));
                said.push(Block::ToolCall {
                    id: id.to_string(),
                    name: name.to_string(),
                    input,
                    signature: None,
                });
            }
            if !said.is_empty() {
                turns.push(Turn {
                    at,
                    kind: TurnKind::Assistant {
                        blocks: said,
                        model: None,
                        api: None,
                        usage: Default::default(),
                        failed: false,
                    },
                });
            }
        }
        Some("tool") => {
            let Some(id) = message["tool_call_id"].as_str() else {
                return;
            };
            let content = blocks(&message["content"]);
            let is_error =
                matches!(content.first(), Some(Block::Text { text }) if text.starts_with("<system>ERROR:"));
            turns.push(Turn {
                at: times.results.get(id).copied(),
                kind: TurnKind::ToolResult {
                    call_id: id.to_string(),
                    content,
                    is_error,
                },
            });
        }
        _ => {}
    }
}

/// The conversation of a context file and the files rotated out of it. A rotation is made by a
/// compaction (the new file begins with the summary), by going back to a checkpoint (the new
/// file begins as the old one did) or by clearing (neither).
fn conversation(current: &Path, mut times: Times, chat: &mut Chat) -> Result<(), String> {
    // The messages of the file before, and the number of turns there were before each.
    let mut before: Vec<Value> = Vec::new();
    let mut marks: Vec<usize> = Vec::new();
    let mut undone = 0;
    for file in rotations(current) {
        let now = messages(&file)?;
        // An empty rotated file is a name that was only reserved.
        if now.is_empty() && file != current {
            continue;
        }
        let common = before.iter().zip(&now).take_while(|(a, b)| a == b).count();
        let mut start = 0;
        if common > 0 {
            if let Some(mark) = marks.get(common) {
                undone += chat.turns.len() - mark;
                chat.turns.truncate(*mark);
            }
            marks.truncate(common);
            start = common;
        } else if !before.is_empty() {
            let summary = now.first().and_then(summary_of);
            // The last messages of the file before that were kept as they were.
            let kept = summary.as_ref().map_or(0, |_| {
                (1..now.len().min(before.len() + 1))
                    .rev()
                    .find(|n| now[1..=*n] == before[before.len() - n..])
                    .unwrap_or(0)
            });
            let end = chat.turns.len();
            let kept_turns = match kept {
                0 => 0,
                n => end - marks[before.len() - n],
            };
            start = if summary.is_some() { 1 + kept } else { 0 };
            marks = vec![end; start];
            chat.turns.push(Turn {
                at: None,
                kind: TurnKind::Compaction {
                    summary: summary.unwrap_or_else(|| "The conversation was cleared here.".to_string()),
                    tokens_before: 0,
                    kept: kept_turns,
                },
            });
        }
        for message in &now[start..] {
            marks.push(chat.turns.len());
            push_turn(&mut chat.turns, &mut times, message);
        }
        before = now;
    }
    if undone > 0 {
        chat.dropped.push(format!("{undone} turns that were undone"));
    }
    Ok(())
}

/// The first thing the user said, read no further than that.
fn first_prompt(context: &Path) -> Option<String> {
    let oldest = rotations(context).into_iter().next()?;
    let reader = BufReader::new(std::fs::File::open(oldest).ok()?);
    reader.lines().map_while(Result::ok).find_map(|line| {
        let message: Value = serde_json::from_str(&line).ok()?;
        if message["role"] != "user" || summary_of(&message).is_some() {
            return None;
        }
        said(&message).iter().find_map(|block| match block {
            Block::Text { text } => title_of(text),
            _ => None,
        })
    })
}

/// The sessions of every directory: `sessions/<hash>/<id>/context.jsonl`, and the older
/// `sessions/<hash>/<id>.jsonl`.
fn sessions(root: &Path) -> Vec<ChatRef> {
    let dirs: HashMap<String, Option<PathBuf>> = work_dirs(root).into_iter().collect();
    let entries = |dir: &Path| -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        paths.sort();
        paths
    };
    let mut chats = Vec::new();
    for dir in entries(&root.join("sessions")) {
        let cwd = dir
            .file_name()
            .and_then(|name| dirs.get(&*name.to_string_lossy()))
            .cloned()
            .flatten();
        for path in entries(&dir) {
            let (id, file) = if path.is_dir() {
                (path.file_name(), path.join("context.jsonl"))
            } else {
                let old = path.extension().is_some_and(|ext| ext == "jsonl");
                let stem = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or_default();
                // A rotated file of another, and a session that has its directory by now.
                let rotated = stem.rsplit_once('_').is_some_and(|(base, number)| {
                    number.parse::<u64>().is_ok() && dir.join(format!("{base}.jsonl")).is_file()
                });
                if !old || rotated || dir.join(stem).join("context.jsonl").is_file() {
                    continue;
                }
                (path.file_stem(), path.clone())
            };
            let Some(id) = id.map(|id| id.to_string_lossy().into_owned()) else {
                continue;
            };
            if !file.is_file() {
                continue;
            }
            let title = path
                .is_dir()
                .then(|| read_json(&mut Found::new(Source::Kimi, root), &path.join("state.json")))
                .flatten()
                .and_then(|state| state["custom_title"].as_str().and_then(title_of))
                .or_else(|| first_prompt(&file));
            chats.push(ChatRef {
                file,
                id,
                cwd: cwd.clone(),
                title,
            });
        }
    }
    chats
}

/// Reads a session, and the conversations of its sub-agents.
pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    let mut chat = Chat {
        id: reference.id.clone(),
        cwd: reference.cwd.clone(),
        title: reference.title.clone(),
        ..Chat::default()
    };
    let dir = reference
        .file
        .file_name()
        .is_some_and(|name| name == "context.jsonl")
        .then(|| reference.file.parent())
        .flatten();
    let times = dir.map(times).unwrap_or_default();
    chat.created = times.first;
    conversation(&reference.file, times, &mut chat)?;
    let Some(dir) = dir else { return Ok(chat) };
    let mut agents: Vec<PathBuf> = std::fs::read_dir(dir.join("subagents"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("context.jsonl").is_file())
        .collect();
    agents.sort();
    for agent in agents {
        let name = super::convert::file_name(&agent);
        let mut inner = Chat {
            id: name.clone(),
            cwd: reference.cwd.clone(),
            ..Chat::default()
        };
        match conversation(&agent.join("context.jsonl"), Times::default(), &mut inner) {
            Ok(()) => chat.agents.push((name, inner)),
            Err(_) => chat
                .dropped
                .push(format!("sub-agent {name}, which cannot be read")),
        }
    }
    Ok(chat)
}
