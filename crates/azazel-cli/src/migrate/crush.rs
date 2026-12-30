//! Crush: `crush.json` in the configuration and data directories and in each project, its
//! commands, skills and context files, and the `crush.db` of every project it lists.
//!
//! `crushrc` files are shell programs; they are named and never run.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use azazel_ai::providers::presets;
use azazel_ai::{ModelOverride, ProviderSettings, ThinkingLevel, WireApi};
use azazel_core::permissions::Rule;
use serde_json::{Map, Value};

use super::convert::{Env, add_context_file, add_skills, markdown_files, provider_id, read_json, read_text};
use super::model::{
    Body, FileItem, Found, InPlace, Key, Kind, Login, Provider, Role, Scope, Secret, Server, Setting, Source,
};

pub fn root(env: &Env) -> PathBuf {
    match env.var("CRUSH_GLOBAL_CONFIG") {
        Some(dir) => PathBuf::from(dir),
        None => env.dir("XDG_CONFIG_HOME", ".config").join("crush"),
    }
}

/// The directory of the data `crush.json` and of `projects.json`.
fn data_root(env: &Env) -> PathBuf {
    if let Some(dir) = env.var("CRUSH_GLOBAL_DATA") {
        return PathBuf::from(dir);
    }
    if let Some(dir) = env.var("XDG_DATA_HOME") {
        return Path::new(dir).join("crush");
    }
    match cfg!(windows) {
        true => env
            .var("LOCALAPPDATA")
            .map_or_else(|| env.home.join("AppData").join("Local"), PathBuf::from)
            .join("crush"),
        false => env.home.join(".local").join("share").join("crush"),
    }
}

/// Everything Crush holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    let data = data_root(env);
    let installed = ["crush.json", "crushrc", "CRUSH.md", "commands", "skills"]
        .iter()
        .any(|name| root.join(name).exists())
        || ["crush.json", "projects.json"]
            .iter()
            .any(|name| data.join(name).is_file());
    if !installed {
        return None;
    }
    let mut found = Found::new(Source::Crush, &root);
    // What Crush wrote itself (its data file) goes over what the user wrote.
    let mut config = Map::new();
    for file in [root.join("crush.json"), data.join("crush.json")] {
        match read_json(&mut found, &file) {
            Some(Value::Object(layer)) => merge(&mut config, layer),
            Some(_) => found.problem(&file, "not a JSON object"),
            None => {}
        }
    }
    let file = root.join("crush.json");
    let ids = providers(&mut found, &config);
    models(&mut found, &config, &ids);
    servers(&mut found, &config, &Scope::Home);
    settings(&mut found, &config, &restrictions(env, project, &config));
    for (path, what) in [
        ("crushrc", "crushrc is a shell script: it is not run or read"),
        (
            "plugins",
            "plugins are shell scripts and are not run or carried over",
        ),
    ] {
        if root.join(path).exists() {
            found.lossy(Kind::Settings, what);
        }
    }

    for dir in [root.join("commands"), env.home.join(".crush").join("commands")] {
        add_commands(&mut found, &dir, &Scope::Home);
    }
    skills(&mut found, env, &config, &file);
    let named = paths_of(&config, "global_context_paths");
    let context = match named.is_empty() {
        true => vec![
            root.join("CRUSH.md"),
            root.parent().unwrap_or(&root).join("AGENTS.md"),
        ],
        false => named.iter().map(|path| expand(env, path)).collect(),
    };
    for path in context {
        context_path(&mut found, env, &path, &Scope::Home);
    }
    chats(&mut found, env, project);
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Crush holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let data_dir = data_dir_of(env, project);
    let config = project_config(found, project, &data_dir);
    servers(found, &config, &here);
    let mut elsewhere = unread(&config, &["mcp", "options", "permissions"]);
    for name in ["options", "permissions"] {
        for key in table(&config, name).into_iter().flat_map(Map::keys) {
            if key != "context_paths" {
                elsewhere.push(format!("{name}.{key}"));
            }
        }
    }
    if !elsewhere.is_empty() {
        found.lossy(
            Kind::Settings,
            format!(
                "{}: the project's {} are not carried over",
                project.display(),
                elsewhere.join(", ")
            ),
        );
    }
    for name in ["crushrc", ".crushrc"] {
        if project.join(name).is_file() {
            found.lossy(
                Kind::Settings,
                format!(
                    "{}: a shell script; it is not run or read",
                    project.join(name).display()
                ),
            );
        }
    }
    add_commands(found, &data_dir.join("commands"), &here);
    add_skills(found, &project.join(".crush").join("skills"), &here);
    add_skills(found, &project.join(".cursor").join("skills"), &here);
    for name in [".agents", ".claude"] {
        let skills = project.join(name).join("skills");
        if skills.is_dir() {
            found.in_place.push(InPlace {
                kind: Kind::Skills,
                path: skills,
            });
        }
    }
    project_context(found, env, project, &here);
    for path in paths_of(&config, "context_paths") {
        let path = expand(env, &path);
        context_path(found, env, &project.join(path), &here);
    }
}

/// The higher of two files wins: `crush.json`, `.crush.json`, then the one in the data
/// directory.
fn project_config(found: &mut Found, project: &Path, data_dir: &Path) -> Map<String, Value> {
    let mut config = Map::new();
    for file in [
        project.join("crush.json"),
        project.join(".crush.json"),
        data_dir.join("crush.json"),
    ] {
        match read_json(found, &file) {
            Some(Value::Object(layer)) => merge(&mut config, layer),
            Some(_) => found.problem(&file, "not a JSON object"),
            None => {}
        }
    }
    config
}

/// The top-level keys of a configuration that are not among `read`.
fn unread(config: &Map<String, Value>, read: &[&str]) -> Vec<String> {
    config
        .keys()
        .filter(|key| *key != "$schema" && !read.contains(&key.as_str()))
        .cloned()
        .collect()
}

/// What keeps Crush from doing some things even in a mode that asks nothing. The mode is set for
/// every project, so the projects' own limits count too.
fn restrictions(env: &Env, project: &Path, home: &Map<String, Value>) -> BTreeSet<&'static str> {
    fn limits(config: &Map<String, Value>, out: &mut BTreeSet<&'static str>) {
        let filled = |table_name: &str, key: &str| {
            strings(table(config, table_name).and_then(|map| map.get(key)))
                .next()
                .is_some()
        };
        if filled("permissions", "blocked_commands") {
            out.insert("permissions.blocked_commands");
        }
        if filled("options", "disabled_tools") {
            out.insert("options.disabled_tools");
        }
        if table(config, "hooks").is_some_and(|hooks| !hooks.is_empty()) {
            out.insert("hooks");
        }
    }
    let mut out = BTreeSet::new();
    limits(home, &mut out);
    // `permissions block` in a crushrc adds to the dangerous commands, and it is not read.
    if root(env).join("crushrc").is_file() {
        out.insert("crushrc");
    }
    // Problems with these files are reported where the projects themselves are scanned.
    let mut quiet = Found::new(Source::Crush, project);
    let mut dirs: Vec<(PathBuf, PathBuf)> = projects(env).unwrap_or_default();
    dirs.push((project.to_path_buf(), data_dir_of(env, project)));
    for (dir, data) in dirs {
        limits(&project_config(&mut quiet, &dir, &data), &mut out);
        if ["crushrc", ".crushrc"]
            .iter()
            .any(|name| dir.join(name).is_file())
        {
            out.insert("crushrc");
        }
    }
    out
}

/// `over` written onto `base`, table by table.
fn merge(base: &mut Map<String, Value>, over: Map<String, Value>) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(Value::Object(into)), Value::Object(from)) => merge(into, from),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn table<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    map.get(key).and_then(Value::as_object)
}

fn strings(value: Option<&Value>) -> impl Iterator<Item = &str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn paths_of(config: &Map<String, Value>, key: &str) -> Vec<String> {
    strings(table(config, "options").and_then(|options| options.get(key)))
        .map(str::to_string)
        .collect()
}

fn expand(env: &Env, path: &str) -> PathBuf {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => env.home.join(rest),
        None => PathBuf::from(path),
    }
}

/// The variable a value that is nothing but `$NAME` or `${NAME}` names.
fn variable(value: &str) -> Option<&str> {
    let rest = value.strip_prefix('$')?;
    let name = rest
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(rest);
    let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    plain.then_some(name)
}

/// A shell-expanded value as azazel writes variables, `${NAME}`; `None` when it runs a command.
fn braced(value: &str) -> Option<String> {
    if value.contains("$(") || value.contains('`') {
        return None;
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at + 1]);
        rest = &rest[at + 1..];
        let length = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        if length > 0 && !rest.starts_with(|c: char| c.is_ascii_digit()) {
            out.push('{');
            out.push_str(&rest[..length]);
            out.push('}');
            rest = &rest[length..];
        }
    }
    out.push_str(rest);
    Some(out)
}

/// Crush's name for a provider as azazel's.
fn crush_id(theirs: &str) -> String {
    match theirs {
        "vertexai" => "vertex".to_string(),
        "copilot" => "github-copilot".to_string(),
        "gemini" => "google".to_string(),
        other => provider_id(other),
    }
}

/// The format a provider's `type` speaks, older spellings included.
fn api_of(kind: &str) -> WireApi {
    match kind {
        "anthropic" | "messages" | "bedrock" => WireApi::AnthropicMessages,
        "openai" | "responses" | "azure" => WireApi::OpenAiResponses,
        _ => WireApi::OpenAiChat,
    }
}

/// Adds the providers and returns, for each of the table, the id its models go by; `None` when
/// it was left out.
fn providers(found: &mut Found, config: &Map<String, Value>) -> HashMap<String, Option<String>> {
    let mut ids = HashMap::new();
    let Some(map) = table(config, "providers") else {
        return ids;
    };
    let preset = presets::presets_with(&|_| None);
    for (theirs, entry) in map {
        ids.insert(theirs.clone(), None);
        let what = format!("provider {theirs}");
        let Some(entry) = entry.as_object() else {
            found.lossy(Kind::Models, format!("{what}: not a table; it is left out"));
            continue;
        };
        if entry.get("disable") == Some(&Value::Bool(true)) {
            found.lossy(Kind::Models, format!("{what}: disabled; it is left out"));
            continue;
        }
        let id = crush_id(theirs);
        let builtin = presets::is_builtin(&id);
        let oauth = entry.get("oauth").is_some_and(Value::is_object);
        if oauth {
            found.logins.push(Login {
                provider: id.clone(),
                who: None,
            });
        }
        let mut settings = ProviderSettings::default();
        let base = text(entry, "base_url").map(|url| url.trim_end_matches('/'));
        let base = match base {
            Some(url) if variable(url).is_some() || url.contains('$') => {
                found.lossy(
                    Kind::Models,
                    format!("{what}: its `base_url` is filled in from the environment"),
                );
                None
            }
            other => other,
        };
        let kind = text(entry, "type").unwrap_or("completions");
        // A built-in provider at an address of the user's that speaks another format is not
        // that provider. These are picked by Crush by their name, whatever `type` says.
        let by_name = matches!(
            id.as_str(),
            "google" | "bedrock" | "vertex" | "azure" | "openrouter" | "vercel"
        );
        let own = builtin
            && !by_name
            && base.is_some()
            && text(entry, "type").is_some()
            && preset
                .iter()
                .any(|known| known.id == id && known.api != api_of(kind));
        let (id, builtin) = match own {
            true => (format!("crush-{id}"), false),
            false => (id, builtin),
        };
        ids.insert(theirs.clone(), Some(id.clone()));
        if !builtin {
            let Some(base) = base else {
                found.lossy(
                    Kind::Models,
                    format!("{what}: azazel has no such provider and it names no `base_url`; it is left out"),
                );
                ids.insert(theirs.clone(), None);
                continue;
            };
            settings.api = Some(api_of(kind));
            settings.base_url = Some(base.to_string());
            settings.name = text(entry, "name").map(str::to_string);
        } else if let Some(base) = base {
            settings.base_url = Some(base.to_string());
        }
        // azazel adds `/v1` to an Anthropic address itself.
        if (id == "anthropic" || settings.api == Some(WireApi::AnthropicMessages))
            && let Some(url) = &mut settings.base_url
            && let Some(cut) = url.strip_suffix("/v1")
        {
            *url = cut.to_string();
        }
        // With a sign-in, `api_key` holds its access token.
        if let Some(key) = text(entry, "api_key").filter(|_| !oauth) {
            if let Some(name) = variable(key) {
                settings.api_key_env = Some(name.to_string());
            } else if key.contains('$') {
                found.lossy(
                    Kind::Keys,
                    format!("{what}: its `api_key` is computed by the shell; set it in azazel"),
                );
            } else {
                found.keys.push(Key {
                    provider: id.clone(),
                    key: Secret::new(key),
                    origin: format!("crush.json ({theirs})"),
                });
            }
        }
        for key in [
            "extra_headers",
            "extra_body",
            "provider_options",
            "system_prompt_prefix",
        ] {
            if entry
                .get(key)
                .is_some_and(|value| !value.is_null() && value.as_object().is_none_or(|m| !m.is_empty()))
            {
                found.lossy(Kind::Models, format!("{what}: `{key}` is not carried over"));
            }
        }
        let listed: Vec<(String, ModelOverride)> = entry
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter_map(|model| {
                Some((
                    text(model, "id")?.to_string(),
                    ModelOverride {
                        context_window: model
                            .get("context_window")
                            .and_then(Value::as_u64)
                            .filter(|n| *n > 0),
                        ..ModelOverride::default()
                    },
                ))
            })
            .collect();
        if !listed.is_empty() || settings != ProviderSettings::default() {
            found.providers.push(Provider {
                id,
                settings,
                models: listed,
            });
        }
    }
    ids
}

/// `models.large` is the model of a session, `models.small` the one for small jobs.
fn models(found: &mut Found, config: &Map<String, Value>, ids: &HashMap<String, Option<String>>) {
    let Some(map) = table(config, "models") else {
        return;
    };
    for (theirs, name) in [("large", "default"), ("small", "smol")] {
        let Some(entry) = table(map, theirs) else {
            continue;
        };
        let (Some(provider), Some(model)) = (text(entry, "provider"), text(entry, "model")) else {
            continue;
        };
        let id = match ids.get(provider) {
            Some(id) => id.clone(),
            None => Some(crush_id(provider)).filter(|id| presets::is_builtin(id)),
        };
        let Some(id) = id else {
            found.lossy(
                Kind::Models,
                format!("models.{theirs}: its provider `{provider}` is not carried over; it is left out"),
            );
            continue;
        };
        let mut spec = format!("{id}/{model}");
        if let Some(effort) = text(entry, "reasoning_effort") {
            match effort.parse::<ThinkingLevel>() {
                Ok(level) => spec = format!("{spec}:{level}"),
                Err(_) => found.lossy(
                    Kind::Models,
                    format!("models.{theirs}: azazel has no such `reasoning_effort`; it is dropped"),
                ),
            }
        }
        found.roles.push(Role {
            name: name.to_string(),
            chain: vec![spec],
        });
    }
}

fn servers(found: &mut Found, config: &Map<String, Value>, scope: &Scope) {
    let Some(map) = table(config, "mcp") else {
        return;
    };
    for (name, entry) in map {
        let Some(entry) = entry.as_object() else {
            found.lossy(Kind::Mcp, format!("server {name}: not a table; it is left out"));
            continue;
        };
        let mut computed = Vec::new();
        let mut value = |key: &str, written: &str| {
            let out = braced(written);
            if out.is_none() {
                computed.push(key.to_string());
            }
            out
        };
        let mut out = Map::new();
        for key in ["type", "command", "url"] {
            if let Some(written) = text(entry, key)
                && let Some(written) = value(key, written)
            {
                out.insert(key.to_string(), written.into());
            }
        }
        let args: Vec<Value> = strings(entry.get("args"))
            .filter_map(|arg| value("args", arg).map(Value::from))
            .collect();
        if !args.is_empty() {
            out.insert("args".to_string(), args.into());
        }
        // Without one of these the server would be run another way than the user set up.
        if computed
            .iter()
            .any(|key| matches!(key.as_str(), "command" | "args" | "url"))
        {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: a shell command computes how it is reached; it is left out"),
            );
            continue;
        }
        let mut value = |key: &str, written: &str| {
            let out = braced(written);
            if out.is_none() {
                computed.push(key.to_string());
            }
            out
        };
        for key in ["env", "headers"] {
            let pairs: Map<String, Value> = table(entry, key)
                .into_iter()
                .flatten()
                .filter_map(|(name, written)| Some((name.clone(), value(name, written.as_str()?)?.into())))
                .collect();
            if !pairs.is_empty() {
                out.insert(key.to_string(), pairs.into());
            }
        }
        if entry.get("disabled") == Some(&Value::Bool(true)) {
            out.insert("disabled".to_string(), true.into());
        }
        if !computed.is_empty() {
            found.lossy(
                Kind::Mcp,
                format!(
                    "server {name}: {} is computed by a shell command and is left out",
                    computed.join(", ")
                ),
            );
        }
        for (theirs, ours) in [
            ("enabled_tools", "includeTools"),
            ("disabled_tools", "excludeTools"),
        ] {
            let names: Vec<Value> = strings(entry.get(theirs)).map(Value::from).collect();
            if !names.is_empty() {
                out.insert(ours.to_string(), names.into());
            }
        }
        for key in ["oauth", "oauth_client_id"] {
            if entry.contains_key(key) {
                found.lossy(Kind::Mcp, format!("server {name}: `{key}` is not carried over"));
            }
        }
        found.servers.push(Server {
            scope: scope.clone(),
            name: name.clone(),
            entry: out.into(),
            timeout: entry
                .get("timeout")
                .and_then(Value::as_u64)
                .filter(|seconds| *seconds > 0),
        });
    }
}

/// A tool of Crush's permission list as an azazel rule. `tool:action` allows one action of a
/// tool, and each of these tools has one.
fn rule_of(entry: &str) -> Option<String> {
    let tool = entry.split(':').next().unwrap_or(entry);
    let name = match tool {
        "view" => "read",
        "ls" | "glob" => "glob",
        "grep" => "grep",
        "edit" | "multiedit" => "edit",
        "write" => "write",
        "bash" => "shell",
        "fetch" | "web_fetch" => "web_fetch",
        "web_search" => "web_search",
        "agent" => "task",
        "todos" => "todo",
        _ => return None,
    };
    name.parse::<Rule>().ok().map(|_| name.to_string())
}

fn settings(found: &mut Found, config: &Map<String, Value>, limits: &BTreeSet<&str>) {
    let permissions = table(config, "permissions");
    let mut allow: Vec<String> = Vec::new();
    for entry in strings(permissions.and_then(|map| map.get("allowed_tools"))) {
        match rule_of(entry) {
            Some(rule) if !allow.contains(&rule) => allow.push(rule),
            Some(_) => {}
            None => found.lossy(
                Kind::Settings,
                format!("permissions.allowed_tools: `{entry}` has no azazel rule"),
            ),
        }
    }
    if !allow.is_empty() {
        found.settings.push(Setting {
            key: vec!["permissions".to_string(), "allow".to_string()],
            from: format!("permissions.allowed_tools: {} rules", allow.len()),
            value: toml::Value::Array(allow.into_iter().map(toml::Value::String).collect()),
        });
    }
    let options = table(config, "options");
    if let Some(mode) = options.and_then(|options| text(options, "default_mode")) {
        let mapped = match mode {
            "yolo" | "sysadmin" => Some("auto"),
            "plan" => Some("plan"),
            _ => None,
        };
        match mapped {
            Some("auto") if !limits.is_empty() => found.lossy(
                Kind::Settings,
                format!(
                    "options.default_mode: {mode} is not carried over, so azazel keeps asking: {} \
                     limits what it approves and azazel would not keep that",
                    limits.iter().copied().collect::<Vec<_>>().join(", ")
                ),
            ),
            Some(mapped) => {
                found.settings.push(Setting {
                    key: vec!["permissions".to_string(), "mode".to_string()],
                    value: toml::Value::String(mapped.to_string()),
                    from: "options.default_mode".to_string(),
                });
                if mapped == "auto" {
                    found.lossy(
                        Kind::Settings,
                        format!(
                            "options.default_mode: {mode} becomes `auto`, which still asks before a destructive command"
                        ),
                    );
                }
            }
            None => found.lossy(
                Kind::Settings,
                "options.default_mode is not carried over; azazel keeps asking",
            ),
        }
    }
    let mut named = unread(config, &["models", "providers", "mcp", "permissions", "options"]);
    for key in permissions.into_iter().flat_map(Map::keys) {
        if key != "allowed_tools" {
            named.push(format!("permissions.{key}"));
        }
    }
    for key in options.into_iter().flat_map(Map::keys) {
        if !matches!(
            key.as_str(),
            "default_mode"
                | "context_paths"
                | "global_context_paths"
                | "skills_paths"
                | "global_skills_paths"
        ) {
            named.push(format!("options.{key}"));
        }
    }
    if !named.is_empty() {
        found.lossy(Kind::Settings, format!("not carried over: {}", named.join(", ")));
    }
}

/// Crush asks for each `$NAME` of a command; azazel has the arguments, in order.
fn command_text(body: &str, notes: &mut Vec<String>) -> String {
    let name_at = |rest: &str| -> usize {
        match rest.starts_with(|c: char| c.is_ascii_uppercase()) {
            true => rest
                .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(rest.len()),
            false => 0,
        }
    };
    let mut names: Vec<&str> = Vec::new();
    for (at, _) in body.match_indices('$') {
        let rest = &body[at + 1..];
        let name = &rest[..name_at(rest)];
        if !name.is_empty() && name != "ARGUMENTS" && !names.contains(&name) {
            names.push(name);
        }
    }
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let length = name_at(rest);
        match names.iter().position(|name| *name == &rest[..length]) {
            Some(_) if names.len() == 1 => out.push_str("$ARGUMENTS"),
            Some(index) if index < 9 => out.push_str(&format!("${}", index + 1)),
            _ => {
                out.push('$');
                continue;
            }
        }
        rest = &rest[length..];
    }
    out.push_str(rest);
    if names.len() > 1 {
        let listed: Vec<String> = names
            .iter()
            .take(9)
            .enumerate()
            .map(|(index, name)| format!("${name} is ${}", index + 1))
            .collect();
        notes.push(format!("its arguments are given in order: {}", listed.join(", ")));
    }
    if names.len() > 9 {
        notes.push("only nine arguments are filled in; the rest are left as written".to_string());
    }
    out
}

fn add_commands(found: &mut Found, dir: &Path, scope: &Scope) {
    for file in markdown_files(dir, true) {
        let Some(body) = read_text(found, &file) else {
            continue;
        };
        let Ok(relative) = file.strip_prefix(dir) else {
            continue;
        };
        let mut notes = Vec::new();
        let body = command_text(&body, &mut notes);
        found.files.push(FileItem {
            kind: Kind::Commands,
            scope: scope.clone(),
            to: Path::new("commands").join(relative).with_extension("md"),
            from: file,
            body: Body::Text(body),
            notes,
        });
    }
}

/// The user's skill directories. `~/.agents/skills` and `~/.claude/skills` are read where they
/// are.
fn skills(found: &mut Found, env: &Env, config: &Map<String, Value>, file: &Path) {
    let read: Vec<PathBuf> = [".agents", ".claude"]
        .iter()
        .map(|name| env.home.join(name).join("skills"))
        .collect();
    let named = paths_of(config, "global_skills_paths");
    let mut dirs: Vec<PathBuf> = match env.var("CRUSH_SKILLS_DIR") {
        Some(dir) => vec![PathBuf::from(dir)],
        None if !named.is_empty() => named.iter().map(|path| expand(env, path)).collect(),
        None => {
            let config = env.dir("XDG_CONFIG_HOME", ".config");
            let mut dirs = vec![root(env).join("skills"), config.join("agents").join("skills")];
            dirs.extend(read.iter().cloned());
            if cfg!(windows) {
                let local = env
                    .var("LOCALAPPDATA")
                    .map_or_else(|| env.home.join("AppData").join("Local"), PathBuf::from);
                dirs.push(local.join("crush").join("skills"));
                dirs.push(local.join("agents").join("skills"));
            }
            dirs
        }
    };
    for path in paths_of(config, "skills_paths") {
        let path = expand(env, &path);
        match path.is_absolute() {
            true => dirs.push(path),
            false => found.lossy(
                Kind::Skills,
                format!(
                    "{}: the relative skills path {} is not followed",
                    file.display(),
                    path.display()
                ),
            ),
        }
    }
    let mut seen = HashSet::new();
    for dir in dirs {
        if !dir.is_dir() || !seen.insert(azazel_core::paths::canonical(&dir)) {
            continue;
        }
        match read.contains(&dir) {
            true => found.in_place.push(InPlace {
                kind: Kind::Skills,
                path: dir,
            }),
            false => add_skills(found, &dir, &Scope::Home),
        }
    }
}

/// Whether azazel reads a file of this name where it is.
fn read_in_place(name: &str) -> bool {
    matches!(
        name,
        "AGENTS.md" | "CLAUDE.md" | "GEMINI.md" | ".cursorrules" | "copilot-instructions.md"
    )
}

/// A context file, or a directory of them.
fn context_path(found: &mut Found, env: &Env, path: &Path, scope: &Scope) {
    if path.is_dir() {
        if path.ends_with(Path::new(".cursor").join("rules")) {
            found.in_place.push(InPlace {
                kind: Kind::Rules,
                path: path.to_path_buf(),
            });
            return;
        }
        for file in markdown_files(path, true) {
            context_path(found, env, &file, scope);
        }
        return;
    }
    if !path.is_file() {
        return;
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    // The user's own `~/.config/AGENTS.md` is read by nothing else.
    if read_in_place(&name) && matches!(scope, Scope::Project(_)) {
        if !found.in_place.iter().any(|item| item.path == path) {
            found.in_place.push(InPlace {
                kind: Kind::Rules,
                path: path.to_path_buf(),
            });
        }
        return;
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let base = format!("crush-{}", stem.to_ascii_lowercase().replace('.', "-"));
    let mut name = format!("{base}.md");
    let mut next = 2;
    while found
        .files
        .iter()
        .any(|item| item.kind == Kind::Rules && item.scope == *scope && item.to.ends_with(&name))
    {
        name = format!("{base}-{next}.md");
        next += 1;
    }
    add_context_file(found, path, scope, &name, env);
}

/// The context files Crush looks for in a project, under the names they really have.
fn project_context(found: &mut Found, env: &Env, project: &Path, scope: &Scope) {
    const NAMES: [&str; 16] = [
        ".cursorrules",
        "CLAUDE.md",
        "CLAUDE.local.md",
        "GEMINI.md",
        "gemini.md",
        "crush.md",
        "crush.local.md",
        "Crush.md",
        "Crush.local.md",
        "CRUSH.md",
        "CRUSH.local.md",
        "AGENTS.md",
        "agents.md",
        "Agents.md",
        "copilot-instructions.md",
        "rules",
    ];
    for dir in [
        project.to_path_buf(),
        project.join(".github"),
        project.join(".cursor"),
    ] {
        let mut present: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                NAMES.contains(&name.as_ref())
                    && match name.as_ref() {
                        "rules" => dir.ends_with(".cursor"),
                        "copilot-instructions.md" => dir.ends_with(".github"),
                        _ => dir == project,
                    }
            })
            .map(|entry| entry.path())
            .collect();
        present.sort();
        for path in present {
            context_path(found, env, &path, scope);
        }
    }
}

/// `projects.json`: every project Crush was opened in, with its data directory.
fn projects(env: &Env) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let file = data_root(env).join("projects.json");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot be read: {e}")),
    };
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("not valid JSON: {e}"))?;
    Ok(value["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = PathBuf::from(entry["path"].as_str().filter(|p| !p.is_empty())?);
            let data = entry["data_dir"].as_str().filter(|d| !d.is_empty());
            let data = path.join(data.unwrap_or(".crush"));
            Some((path, data))
        })
        .collect())
}

fn data_dir_of(env: &Env, project: &Path) -> PathBuf {
    let wanted = azazel_core::paths::canonical(project);
    projects(env)
        .unwrap_or_default()
        .into_iter()
        .find(|(path, _)| azazel_core::paths::canonical(path) == wanted)
        .map_or_else(|| project.join(".crush"), |(_, data)| data)
}

pub fn known_dirs(env: &Env) -> Vec<PathBuf> {
    projects(env)
        .unwrap_or_default()
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

/// The sessions of every listed project and of the one migrate runs in.
fn chats(found: &mut Found, env: &Env, project: &Path) {
    let mut listed = projects(env).unwrap_or_else(|why| {
        found.problem(&data_root(env).join("projects.json"), why);
        Vec::new()
    });
    listed.push((project.to_path_buf(), data_dir_of(env, project)));
    let mut seen = HashSet::new();
    for (path, data) in listed {
        let file = data.join("crush.db");
        if file.is_file() && seen.insert(azazel_core::paths::canonical(&file)) {
            db::list(found, &file, &path);
        }
    }
}

#[cfg(feature = "memory")]
pub use db::read_chat;

#[cfg(not(feature = "memory"))]
pub fn read_chat(_reference: &super::model::ChatRef) -> Result<super::model::Chat, String> {
    Err("this build of azazel cannot open SQLite files".to_string())
}

#[cfg(not(feature = "memory"))]
mod db {
    use super::*;

    pub fn list(found: &mut Found, file: &Path, _project: &Path) {
        found.lossy(
            Kind::Chats,
            format!(
                "the conversations in {} are not read: this build of azazel cannot open SQLite files",
                file.display()
            ),
        );
    }
}

#[cfg(feature = "memory")]
mod db {
    use azazel_ai::{Block, Usage};
    use rusqlite::Connection;

    use super::super::convert::{provider_id, time_of, title_of};
    use super::super::model::{Chat, ChatRef, Found, Turn, TurnKind};
    use super::super::sqlite::{column, columns, open_database};
    use super::*;

    /// The id and title of a session.
    type Listed = (String, Option<String>);

    pub fn list(found: &mut Found, file: &Path, project: &Path) {
        let read = || -> Result<(Vec<Listed>, usize), String> {
            let conn = open_database(file)?;
            let have = columns(&conn, "sessions");
            let sql = format!(
                "SELECT id, {}, {} FROM sessions ORDER BY rowid",
                column(&have, "parent_session_id"),
                column(&have, "title"),
            );
            let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let mapped = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            let mut rows = Vec::new();
            let mut unread = 0;
            for row in mapped {
                match row {
                    Ok(row) => rows.push(row),
                    Err(_) => unread += 1,
                }
            }
            let order: HashMap<&str, usize> = rows
                .iter()
                .enumerate()
                .map(|(at, row)| (row.0.as_str(), at))
                .collect();
            let parent_of = |id: &str| {
                let parent = rows[order[id]].1.as_deref()?;
                order.contains_key(parent).then_some(parent)
            };
            // A sub-agent's session belongs to its parent, and the one that names a
            // conversation to that. Parents that form a loop belong to no one: the first
            // of the loop stands for it.
            let stands = |id: &str| {
                let mut path = vec![id];
                let mut at = id;
                while let Some(parent) = parent_of(at) {
                    if let Some(from) = path.iter().position(|seen| *seen == parent) {
                        return from == 0 && path.iter().all(|other| order[other] >= order[id]);
                    }
                    path.push(parent);
                    at = parent;
                }
                path.len() == 1
            };
            let listed = rows
                .iter()
                .filter(|row| !row.0.starts_with("title-") && stands(&row.0))
                .map(|row| (row.0.clone(), row.2.clone()))
                .collect();
            Ok((listed, unread))
        };
        match read() {
            Ok((sessions, unread)) => {
                if unread > 0 {
                    found.problem(file, format!("{unread} sessions that could not be read"));
                }
                for (id, title) in sessions {
                    found.chats.push(ChatRef {
                        file: file.to_path_buf(),
                        id,
                        cwd: Some(project.to_path_buf()),
                        title: title.as_deref().and_then(title_of),
                    });
                }
            }
            Err(why) => found.problem(file, why),
        }
    }

    struct Session {
        id: String,
        parent: String,
        title: Option<String>,
    }

    pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
        let conn = open_database(&reference.file)?;
        let mut chat = session(&conn, &reference.id)?;
        chat.title = reference.title.clone();
        chat.cwd = reference.cwd.clone();
        let have = columns(&conn, "sessions");
        if !have.contains("parent_session_id") {
            return Ok(chat);
        }
        let mut statement = conn
            .prepare(&format!(
                "SELECT id, parent_session_id, {} FROM sessions \
                 WHERE parent_session_id IS NOT NULL ORDER BY rowid",
                column(&have, "title")
            ))
            .map_err(|e| e.to_string())?;
        let children: Vec<Session> = statement
            .query_map([], |row| {
                Ok(Session {
                    id: row.get(0)?,
                    parent: row.get(1)?,
                    title: row.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        let mut family = vec![reference.id.clone()];
        let mut at = 0;
        while at < family.len() {
            let parent = family[at].clone();
            at += 1;
            for child in children.iter().filter(|child| child.parent == parent) {
                if child.id.starts_with("title-") || family.contains(&child.id) {
                    continue;
                }
                family.push(child.id.clone());
                match session(&conn, &child.id) {
                    Ok(agent) if !agent.turns.is_empty() => {
                        let name = child.title.clone().unwrap_or_else(|| "subagent".to_string());
                        chat.agents.push((name, agent));
                    }
                    Ok(_) => {}
                    Err(why) => chat.dropped.push(format!("a sub-agent: {why}")),
                }
            }
        }
        Ok(chat)
    }

    /// One session's messages.
    fn session(conn: &Connection, id: &str) -> Result<Chat, String> {
        let have = columns(conn, "sessions");
        let (created, summary, cut): (Option<i64>, Option<String>, Option<String>) = conn
            .query_row(
                &format!(
                    "SELECT {}, {}, {} FROM sessions WHERE id = ?1",
                    column(&have, "created_at"),
                    column(&have, "summary_message_id"),
                    column(&have, "summary_cut_message_id"),
                ),
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| e.to_string())?;
        let summary = summary.filter(|id| !id.is_empty());
        let mut chat = Chat {
            id: id.to_string(),
            created: created.and_then(|at| time_of(Some(&at.into()))),
            ..Chat::default()
        };
        let have = columns(conn, "messages");
        let sql = format!(
            "SELECT id, role, parts, {}, {}, {}, {} FROM messages WHERE session_id = ?1 \
             ORDER BY created_at, rowid",
            column(&have, "model"),
            column(&have, "provider"),
            column(&have, "created_at"),
            column(&have, "is_summary_message"),
        );
        let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut rows = statement.query([id]).map_err(|e| e.to_string())?;
        // How many turns there were before each message, for the ones a compaction kept.
        let mut before: HashMap<String, usize> = HashMap::new();
        let mut unread = 0usize;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let read = || -> rusqlite::Result<_> {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                ))
            };
            let Ok((message, role, parts, model, provider, at, is_summary)) = read() else {
                unread += 1;
                continue;
            };
            let Ok(Value::Array(parts)) = serde_json::from_str::<Value>(&parts) else {
                unread += 1;
                continue;
            };
            let at = at.and_then(|at| time_of(Some(&at.into())));
            before.insert(message.clone(), chat.turns.len());
            // Crush sends only the checkpoint the session names; other summary rows are
            // previews and superseded ones.
            let current = summary.as_deref() == Some(message.as_str());
            // A cut that names no earlier message must not erase the history: Crush then sends
            // all of it, the summary as one message among the rest.
            let dangling = current
                && cut
                    .as_deref()
                    .is_some_and(|cut| !cut.is_empty() && !before.contains_key(cut));
            if (current && !dangling) || (!current && is_summary.unwrap_or(0) != 0) {
                if !current {
                    continue;
                }
                let kept = cut
                    .as_deref()
                    .and_then(|cut| before.get(cut))
                    .map_or(0, |from| chat.turns.len() - from);
                let text: Vec<&str> = parts
                    .iter()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| part["data"]["text"].as_str())
                    .collect();
                chat.turns.push(Turn {
                    at,
                    kind: TurnKind::Compaction {
                        summary: text.join("\n"),
                        tokens_before: 0,
                        kept,
                    },
                });
                continue;
            }
            let model = model
                .filter(|model| !model.is_empty())
                .map(|model| (provider_id(provider.as_deref().unwrap_or_default()), model));
            turns(&mut chat, &role, &parts, at, model);
        }
        if unread > 0 {
            chat.dropped
                .push(format!("{unread} messages that could not be read"));
        }
        Ok(chat)
    }

    fn image(url: &str) -> Option<Block> {
        let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
        Some(Block::Image {
            mime: mime.to_string(),
            data: data.to_string(),
        })
    }

    fn turns(
        chat: &mut Chat,
        role: &str,
        parts: &[Value],
        at: Option<jiff::Timestamp>,
        model: Option<(String, String)>,
    ) {
        let mut blocks = Vec::new();
        let mut results = Vec::new();
        let mut failed = false;
        for part in parts {
            let data = &part["data"];
            let field = |key: &str| data[key].as_str().unwrap_or_default();
            match part["type"].as_str().unwrap_or_default() {
                "text" if data["hidden"] != true && !field("text").is_empty() => {
                    blocks.push(Block::text(field("text")));
                }
                "reasoning" if !field("thinking").is_empty() => blocks.push(Block::Thinking {
                    text: field("thinking").to_string(),
                    signature: None,
                    redacted: false,
                }),
                "image_url" => blocks.extend(image(field("url"))),
                "binary" if field("MIMEType").starts_with("image/") => blocks.push(Block::Image {
                    mime: field("MIMEType").to_string(),
                    data: field("Data").to_string(),
                }),
                "binary" => blocks.push(Block::text(format!("[attached file {}]", field("Path")))),
                "shell_command" => blocks.push(Block::text(format!(
                    "Ran `{}` (exit code {}):\n{}",
                    field("command"),
                    data["exit_code"].as_i64().unwrap_or(0),
                    field("output"),
                ))),
                "sub_agent_report" => blocks.push(Block::text(format!(
                    "Report of {}:\n{}",
                    field("label"),
                    field("output")
                ))),
                "tool_call" if !field("id").is_empty() => {
                    let input = match field("input") {
                        "" => Value::Object(Map::new()),
                        text => serde_json::from_str(text)
                            .unwrap_or_else(|_| serde_json::json!({ "arguments": text })),
                    };
                    blocks.push(Block::ToolCall {
                        id: field("id").to_string(),
                        name: field("name").to_string(),
                        input,
                        signature: None,
                    });
                }
                "tool_result" => {
                    let mime = field("mime_type");
                    let mut content = vec![Block::text(field("content"))];
                    if mime.starts_with("image/") && !field("data").is_empty() {
                        content.push(Block::Image {
                            mime: mime.to_string(),
                            data: field("data").to_string(),
                        });
                    }
                    results.push(Turn {
                        at,
                        kind: TurnKind::ToolResult {
                            call_id: field("tool_call_id").to_string(),
                            content,
                            is_error: data["is_error"] == true,
                        },
                    });
                }
                "finish" => failed = field("reason") == "error",
                _ => {}
            }
        }
        let kind = match role {
            "assistant" => TurnKind::Assistant {
                blocks,
                model,
                api: None,
                usage: Usage::default(),
                failed,
            },
            "user" => TurnKind::User(blocks),
            _ => {
                chat.turns.append(&mut results);
                return;
            }
        };
        if !matches!(&kind, TurnKind::User(blocks) | TurnKind::Assistant { blocks, .. } if blocks.is_empty())
        {
            chat.turns.push(Turn { at, kind });
        }
        chat.turns.append(&mut results);
    }
}
