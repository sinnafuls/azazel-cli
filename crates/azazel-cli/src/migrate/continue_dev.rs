//! Continue's `~/.continue` (or `$CONTINUE_GLOBAL_DIR`): `config.yaml` or the older
//! `config.json`, the block files beside it, `.env`, prompts, rules, skills and the sessions.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use azazel_ai::providers::presets;
use azazel_ai::{Block, ModelOverride, ProviderSettings, Usage, WireApi};
use azazel_core::frontmatter;
use serde_json::{Map, Value};

use super::convert::{
    Env, add_agents, add_context_file, add_skills, env_lines, markdown_files, provider_id,
    provider_of_variable, read_json, read_text, read_yaml, time_of, title_of, with_frontmatter,
};
use super::model::{
    Body, Chat, ChatRef, FileItem, Found, InPlace, Key, Kind, Provider, Role, Scope, Secret, Server, Source,
    Turn, TurnKind,
};

pub fn root(env: &Env) -> PathBuf {
    env.dir("CONTINUE_GLOBAL_DIR", ".continue")
}

/// Everything Continue holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    if ![
        "config.yaml",
        "config.json",
        "sessions",
        "rules",
        "prompts",
        ".env",
    ]
    .iter()
    .any(|name| root.join(name).exists())
    {
        return None;
    }
    let mut found = Found::new(Source::Continue, &root);
    let dotenv: HashMap<String, String> = read_text(&mut found, &root.join(".env"))
        .map(|text| env_lines(&text).into_iter().collect())
        .unwrap_or_default();
    let mut used = HashSet::new();

    // The YAML file replaces the JSON one.
    let yaml = root.join("config.yaml");
    let json = root.join("config.json");
    if yaml.is_file() {
        if let Some(Value::Object(config)) = read_yaml(&mut found, &yaml) {
            let mut models = Models::new(&dotenv, &mut used);
            fragment(&mut found, &config, &yaml, &Scope::Home, Some(&mut models));
            unread(&mut found, &yaml, &config, &[]);
        }
        if json.is_file() {
            found.lossy(Kind::Settings, "config.json is not read: config.yaml replaces it");
        }
    } else if json.is_file()
        && let Some(text) = read_text(&mut found, &json)
    {
        match serde_json::from_str::<Value>(&azazel_core::jsonc::strip(&text)) {
            Ok(Value::Object(config)) => {
                let mut models = Models::new(&dotenv, &mut used);
                fragment(&mut found, &config, &json, &Scope::Home, Some(&mut models));
                legacy(&mut found, &config, &json);
                unread(
                    &mut found,
                    &json,
                    &config,
                    &["systemMessage", "customCommands", "experimental"],
                );
            }
            Ok(_) => found.problem(&json, "not a JSON object"),
            Err(e) => found.problem(&json, format!("not valid JSON: {e}")),
        }
    }
    {
        let mut models = Models::new(&dotenv, &mut used);
        directory(&mut found, &root, &Scope::Home, Some(&mut models));
    }
    env_keys(&mut found, &dotenv, &used);
    for (name, what) in [
        ("config.ts", "the program in config.ts is not run or carried over"),
        (
            "permissions.yaml",
            "permissions.yaml: the tool permissions are not carried over; set them in azazel's configuration",
        ),
        (
            "auth.json",
            "auth.json: the sign-in to Continue's service is not copied",
        ),
    ] {
        if root.join(name).is_file() {
            found.lossy(Kind::Settings, what);
        }
    }
    chats(&mut found, &root.join("sessions"));
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Continue holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let ours = project.join(".continue");
    // A project that is the home directory would list the user's own things twice.
    if azazel_core::paths::canonical(&ours) != azazel_core::paths::canonical(&root(env)) {
        directory(found, &ours, &here, None);
    }
    for file in markdown_files_and(&project.join(".prompts"), "prompt") {
        command_file(found, &file, &here);
    }
    let dotfile = project.join(".continuerules");
    if dotfile.is_file() {
        add_context_file(found, &dotfile, &here, "continuerules.md", env);
    }
    // Continue reads the first of the three.
    if let Some(name) = ["AGENTS.md", "AGENT.md", "CLAUDE.md"]
        .into_iter()
        .find(|name| project.join(name).is_file())
    {
        let path = project.join(name);
        match name {
            "AGENT.md" => add_context_file(found, &path, &here, "agent-md.md", env),
            _ => found.in_place.push(InPlace {
                kind: Kind::Rules,
                path,
            }),
        }
    }
    let claude = project.join(".claude").join("skills");
    if claude.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: claude,
        });
    }
}

/// What a `.continue` directory holds besides its main configuration. `models` is `None` for a
/// project's, whose models are not carried over.
fn directory(found: &mut Found, dir: &Path, scope: &Scope, mut models: Option<&mut Models>) {
    for kind in [
        "models",
        "mcpServers",
        "rules",
        "prompts",
        "context",
        "data",
        "docs",
    ] {
        for file in files(&dir.join(kind), &["yaml", "yml"]) {
            if let Some(Value::Object(block)) = read_yaml(found, &file) {
                fragment(found, &block, &file, scope, models.as_deref_mut());
                unread(found, &file, &block, &[]);
            }
        }
    }
    for file in files(&dir.join("mcpServers"), &["json"]) {
        mcp_file(found, &file, scope);
    }
    for file in markdown_files(&dir.join("rules"), true) {
        rule_file(found, &dir.join("rules"), &file, scope, "continue");
    }
    for file in markdown_files_and(&dir.join("prompts"), "prompt") {
        command_file(found, &file, scope);
    }
    add_skills(found, &dir.join("skills"), scope);
    let mut bundles = 0usize;
    for name in ["agents", "assistants", "configs"] {
        bundles += files(&dir.join(name), &["yaml", "yml"]).len();
        // The Markdown form is one agent: a prompt under frontmatter.
        add_agents(found, &dir.join(name), scope, &Default::default());
    }
    if bundles > 0 {
        found.lossy(
            Kind::Agents,
            format!(
                "{}: {bundles} YAML files under agents/, assistants/ and configs/ are whole alternative \
                 configurations, not agents; they are not imported",
                dir.display()
            ),
        );
    }
}

/// The files below `dir` with one of the extensions, in order.
fn files(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = pending.pop() {
        for path in std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
        {
            if path.is_dir() {
                if depth < 4 {
                    pending.push((path, depth + 1));
                }
            } else if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| extensions.iter().any(|wanted| ext.eq_ignore_ascii_case(wanted)))
            {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn markdown_files_and(dir: &Path, extension: &str) -> Vec<PathBuf> {
    files(dir, &["md", extension])
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// A name from a file as a file name: lowercase words joined by hyphens.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        match c.is_ascii_alphanumeric() {
            true => out.push(c.to_ascii_lowercase()),
            false if !out.ends_with('-') && !out.is_empty() => out.push('-'),
            false => {}
        }
    }
    out.truncate(48);
    out.trim_end_matches('-').to_string()
}

/// The `NAME` of `${{ secrets.NAME }}`.
fn secret_name(value: &str) -> Option<&str> {
    let inner = value.trim().strip_prefix("${{")?.strip_suffix("}}")?.trim();
    inner.strip_prefix("secrets.").map(str::trim)
}

/// `${{ secrets.NAME }}` and `${{ inputs.NAME }}` as azazel writes a variable, `${NAME}`.
fn templates(value: &str, named: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find("${{") {
        let Some(end) = rest[at..].find("}}") else {
            break;
        };
        let inner = rest[at + 3..at + end].trim();
        let name = inner.rsplit('.').next().unwrap_or(inner).to_string();
        out.push_str(&rest[..at]);
        out.push_str(&format!("${{{name}}}"));
        if !named.contains(&name) {
            named.push(name);
        }
        rest = &rest[at + end + 2..];
    }
    out.push_str(rest);
    out
}

/// What reading the models of the configuration needs.
struct Models<'a> {
    dotenv: &'a HashMap<String, String>,
    /// The variables of `.env` a model took its key from.
    used: &'a mut HashSet<String>,
}

impl<'a> Models<'a> {
    fn new(dotenv: &'a HashMap<String, String>, used: &'a mut HashSet<String>) -> Models<'a> {
        Models { dotenv, used }
    }
}

/// One configuration or block file: its models, MCP servers, rules and prompts.
fn fragment(
    found: &mut Found,
    config: &Map<String, Value>,
    file: &Path,
    scope: &Scope,
    models: Option<&mut Models>,
) {
    let list = |key: &str| config.get(key).and_then(Value::as_array).into_iter().flatten();
    let mut hub = 0usize;
    let entries: Vec<&Map<String, Value>> = list("models").filter_map(Value::as_object).collect();
    match models {
        Some(context) => {
            for entry in &entries {
                match entry.contains_key("uses") {
                    true => hub += 1,
                    false => model(found, entry, file, context),
                }
            }
        }
        None if !entries.is_empty() => found.lossy(
            Kind::Models,
            format!("{}: a project's models are not carried over", file.display()),
        ),
        None => {}
    }
    for entry in list("mcpServers").filter_map(Value::as_object) {
        match text(entry, "name") {
            _ if entry.contains_key("uses") => hub += 1,
            Some(name) => server(found, name, entry, scope),
            None => found.problem(file, "an MCP server without a name"),
        }
    }
    for entry in list("rules") {
        match entry {
            Value::String(rule) if rule.contains("://") || rule.starts_with("uses:") => hub += 1,
            Value::String(rule) => written_rule(found, file, scope, None, rule, Map::new()),
            Value::Object(rule) if rule.contains_key("uses") => hub += 1,
            Value::Object(rule) => {
                let Some(body) = text(rule, "rule") else {
                    continue;
                };
                let meta: Map<String, Value> = rule
                    .iter()
                    .filter(|(key, _)| matches!(key.as_str(), "description" | "globs" | "alwaysApply"))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                if rule.contains_key("regex") {
                    found.lossy(Kind::Rules, "a rule's `regex` condition has no equivalent");
                }
                written_rule(found, file, scope, text(rule, "name"), body, meta);
            }
            _ => {}
        }
    }
    for entry in list("prompts").filter_map(Value::as_object) {
        if entry.contains_key("uses") {
            hub += 1;
        } else {
            written_command(found, entry, file, scope);
        }
    }
    if hub > 0 {
        found.lossy(
            Kind::Settings,
            format!(
                "{}: {hub} blocks from Continue's hub (`uses:`) are not downloaded",
                file.display()
            ),
        );
    }
    for (key, what) in [
        ("context", "context providers"),
        ("data", "data destinations"),
        ("docs", "indexed documentation sites"),
    ] {
        if list(key).next().is_some() {
            found.lossy(Kind::Settings, format!("`{key}`: {what} are not carried over"));
        }
    }
}

/// Names the top-level keys of a configuration or block file that nothing reads; `also` are
/// those read besides the ones every such file has.
fn unread(found: &mut Found, file: &Path, config: &Map<String, Value>, also: &[&str]) {
    const READ: [&str; 11] = [
        "name",
        "version",
        "schema",
        "$schema",
        "models",
        "mcpServers",
        "rules",
        "prompts",
        // These three are named where they are met.
        "context",
        "data",
        "docs",
    ];
    let mut named: Vec<String> = config
        .keys()
        .filter(|key| !READ.contains(&key.as_str()) && !also.contains(&key.as_str()))
        .cloned()
        .collect();
    if also.contains(&"experimental")
        && let Some(experimental) = config.get("experimental").and_then(Value::as_object)
    {
        named.extend(
            experimental
                .keys()
                .filter(|key| *key != "modelContextProtocolServers")
                .map(|key| format!("experimental.{key}")),
        );
    }
    if !named.is_empty() {
        found.lossy(
            Kind::Settings,
            format!(
                "{}: not carried over: {}",
                super::convert::file_name(file),
                named.join(", ")
            ),
        );
    }
}

/// The keys only `config.json` has.
fn legacy(found: &mut Found, config: &Map<String, Value>, file: &Path) {
    if let Some(message) = text(config, "systemMessage") {
        written_rule(
            found,
            file,
            &Scope::Home,
            Some("system-message"),
            message,
            Map::new(),
        );
    }
    for entry in config
        .get("customCommands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        written_command(found, entry, file, &Scope::Home);
    }
    for entry in config
        .get("experimental")
        .and_then(|experimental| experimental.get("modelContextProtocolServers"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(transport) = entry.get("transport").and_then(Value::as_object) else {
            continue;
        };
        let name = text(transport, "command")
            .or_else(|| text(transport, "url"))
            .map(|program| slug(program.rsplit(['/', '\\']).next().unwrap_or(program)))
            .unwrap_or_default();
        if !name.is_empty() {
            // Two servers run by the same program (`npx`, say) are two servers.
            let mut unique = name.clone();
            let mut next = 2;
            while found
                .servers
                .iter()
                .any(|known| known.scope == Scope::Home && known.name == unique)
            {
                unique = format!("{name}-{next}");
                next += 1;
            }
            server(found, &unique, transport, &Scope::Home);
        }
    }
}

fn model(found: &mut Found, entry: &Map<String, Value>, file: &Path, context: &mut Models) {
    let (Some(theirs), Some(model)) = (text(entry, "provider"), text(entry, "model")) else {
        found.problem(file, "a model without a `provider` and a `model`");
        return;
    };
    let name = text(entry, "name")
        .or_else(|| text(entry, "title"))
        .unwrap_or(model);
    let what = format!("model {name}");
    let roles: Vec<&str> = entry
        .get("roles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let chats = roles.is_empty() || roles.contains(&"chat");
    let lower = theirs.to_ascii_lowercase();
    let mut id = match lower.as_str() {
        "vertexai" => "vertex".to_string(),
        other => provider_id(other),
    };
    let base = text(entry, "apiBase").map(|url| url.trim_end_matches('/').to_string());
    let own_endpoint =
        lower == "openai" && base.as_deref().is_some_and(|url| !url.contains("api.openai.com"));
    let builtin = presets::is_builtin(&id) && !own_endpoint;
    let mut settings = ProviderSettings::default();
    if !builtin {
        let Some(base) = &base else {
            found.lossy(
                Kind::Models,
                format!(
                    "{what}: azazel has no provider `{theirs}` and it names no `apiBase`; it is left out"
                ),
            );
            return;
        };
        // Continue speaks the OpenAI format to an address of the user's own.
        let stem = match own_endpoint {
            true => "continue-openai".to_string(),
            false => format!("continue-{}", slug(theirs)),
        };
        id = stem.clone();
        let mut next = 2;
        while found
            .providers
            .iter()
            .any(|known| known.id == id && known.settings.base_url.as_ref() != Some(base))
        {
            id = format!("{stem}-{next}");
            next += 1;
        }
        settings.api = Some(WireApi::OpenAiChat);
        settings.base_url = Some(base.clone());
    } else if let Some(base) = &base {
        // azazel adds `/v1` to an Anthropic address itself.
        let base = match id.as_str() {
            "anthropic" => base.strip_suffix("/v1").unwrap_or(base),
            _ => base,
        };
        settings.base_url = Some(base.to_string());
    }
    if let Some(key) = text(entry, "apiKey") {
        let held = match secret_name(key) {
            Some(variable) => match context.dotenv.get(variable) {
                Some(value) => {
                    context.used.insert(variable.to_string());
                    Some((value.clone(), format!(".env ({variable})")))
                }
                None => {
                    settings.api_key_env = Some(variable.to_string());
                    None
                }
            },
            None if key.starts_with("${{") => {
                found.lossy(
                    Kind::Keys,
                    format!("{what}: its `apiKey` is a template azazel does not fill in"),
                );
                None
            }
            None => Some((
                key.to_string(),
                format!("{} ({what})", super::convert::file_name(file)),
            )),
        };
        if let Some((key, origin)) = held
            && !found.keys.iter().any(|known| known.provider == id)
        {
            found.keys.push(Key {
                provider: id.clone(),
                key: Secret::new(key),
                origin,
            });
        }
    }
    if entry.contains_key("requestOptions") {
        found.lossy(
            Kind::Models,
            format!("{what}: `requestOptions` are not carried over"),
        );
    }
    let window = entry
        .get("contextLength")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0);
    let listed = (!builtin || window.is_some()).then(|| {
        (
            model.to_string(),
            ModelOverride {
                context_window: window,
                ..ModelOverride::default()
            },
        )
    });
    if listed.is_some() || settings != ProviderSettings::default() {
        match found.providers.iter_mut().find(|known| known.id == id) {
            Some(known) => {
                if let Some(listed) = listed
                    && !known.models.iter().any(|(model, _)| *model == listed.0)
                {
                    known.models.push(listed);
                }
            }
            None => found.providers.push(Provider {
                id: id.clone(),
                settings,
                models: listed.into_iter().collect(),
            }),
        }
    }
    let spec = format!("{id}/{model}");
    if chats && !found.roles.iter().any(|role| role.name == "default") {
        found.roles.push(Role {
            name: "default".to_string(),
            chain: vec![spec],
        });
    }
    let other: Vec<&str> = roles.into_iter().filter(|role| *role != "chat").collect();
    if !other.is_empty() {
        found.lossy(
            Kind::Models,
            format!("{what}: its roles ({}) are not carried over", other.join(", ")),
        );
    }
}

fn server(found: &mut Found, name: &str, entry: &Map<String, Value>, scope: &Scope) {
    let mut named = Vec::new();
    let mut out = Map::new();
    for key in ["command", "url", "cwd", "type"] {
        if let Some(value) = text(entry, key) {
            out.insert(key.to_string(), templates(value, &mut named).into());
        }
    }
    if let Some(args) = entry.get("args").and_then(Value::as_array) {
        let args: Vec<Value> = args
            .iter()
            .filter_map(Value::as_str)
            .map(|arg| templates(arg, &mut named).into())
            .collect();
        out.insert("args".to_string(), args.into());
    }
    let mut pairs = |map: Option<&Value>| -> Map<String, Value> {
        map.and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), templates(value.as_str()?, &mut named).into())))
            .collect()
    };
    let env = pairs(entry.get("env"));
    let mut headers = pairs(
        entry
            .get("requestOptions")
            .and_then(|options| options.get("headers")),
    );
    headers.extend(pairs(entry.get("headers")));
    if let Some(key) = text(entry, "apiKey") {
        let key = templates(key, &mut named);
        headers.insert("Authorization".to_string(), format!("Bearer {key}").into());
    }
    if !env.is_empty() {
        out.insert("env".to_string(), env.into());
    }
    if !headers.is_empty() {
        out.insert("headers".to_string(), headers.into());
    }
    if !named.is_empty() {
        found.lossy(
            Kind::Mcp,
            format!(
                "server {name}: Continue fills in {} from its own secrets; set them in the environment",
                named.join(", ")
            ),
        );
    }
    found.servers.push(Server {
        scope: scope.clone(),
        name: name.to_string(),
        entry: out.into(),
        timeout: entry
            .get("connectionTimeout")
            .and_then(Value::as_u64)
            .map(|millis| millis.div_ceil(1000))
            .filter(|seconds| *seconds > 0),
    });
}

/// A file of `mcpServers/`: a `mcpServers` table as other programs write it, or one server
/// named by the file.
fn mcp_file(found: &mut Found, file: &Path, scope: &Scope) {
    let Some(value) = read_json(found, file) else {
        return;
    };
    let Some(map) = value.as_object() else {
        found.problem(file, "not a JSON object");
        return;
    };
    match map.get("mcpServers").and_then(Value::as_object) {
        Some(servers) => {
            for (name, entry) in servers {
                if let Some(entry) = entry.as_object() {
                    server(found, name, entry, scope);
                }
            }
        }
        None => {
            let name = file
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            server(found, &name, map, scope);
        }
    }
}

/// Adds a rule written in a configuration file as a rule file of its own.
fn written_rule(
    found: &mut Found,
    file: &Path,
    scope: &Scope,
    name: Option<&str>,
    body: &str,
    mut meta: Map<String, Value>,
) {
    let count = found.files.iter().filter(|item| item.kind == Kind::Rules).count();
    let name = name
        .map(slug)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("rule-{}", count + 1));
    let conditional = ["globs", "alwaysApply"].iter().any(|key| meta.contains_key(*key));
    if !conditional {
        meta.insert("always".to_string(), Value::Bool(true));
    }
    found.files.push(FileItem {
        kind: Kind::Rules,
        scope: scope.clone(),
        from: file.to_path_buf(),
        to: Path::new("rules").join("continue").join(format!("{name}.md")),
        body: Body::Text(with_frontmatter(&meta, body)),
        notes: Vec::new(),
    });
}

/// The frontmatter of a Markdown or `.prompt` file and what follows it.
fn split_preamble(text: &str) -> (Map<String, Value>, String) {
    let text = text.replace("\r\n", "\n");
    if let Some((yaml, body)) = frontmatter::split(&text) {
        return (frontmatter::parse(yaml).unwrap_or_default(), body.to_string());
    }
    // A `.prompt` file may end its preamble with `---` without opening it.
    if let Some((head, body)) = text.split_once("\n---\n")
        && let Ok(meta) = frontmatter::parse(head)
    {
        return (meta, body.to_string());
    }
    (Map::new(), text)
}

fn rule_file(found: &mut Found, dir: &Path, file: &Path, scope: &Scope, prefix: &str) {
    let Some(content) = read_text(found, file) else {
        return;
    };
    let (meta, _) = split_preamble(&content);
    if meta.get("invokable").and_then(Value::as_bool) == Some(true) {
        command_file(found, file, scope);
        return;
    }
    let Ok(relative) = file.strip_prefix(dir) else {
        return;
    };
    let notes = match meta.contains_key("regex") {
        true => vec!["its `regex` condition has no equivalent".to_string()],
        false => Vec::new(),
    };
    found.files.push(FileItem {
        kind: Kind::Rules,
        scope: scope.clone(),
        from: file.to_path_buf(),
        to: Path::new("rules")
            .join(prefix)
            .join(relative)
            .with_extension("md"),
        body: Body::Copy,
        notes,
    });
}

/// A prompt as an azazel command. Continue fills Handlebars names; azazel has the arguments.
fn command(found: &mut Found, name: &str, description: Option<&str>, body: &str, file: &Path, scope: &Scope) {
    let name = slug(name);
    if name.is_empty() {
        found.problem(file, "a prompt without a usable name");
        return;
    }
    let mut body = body.to_string();
    for input in ["{{{ input }}}", "{{{input}}}", "{{ input }}", "{{input}}"] {
        body = body.replace(input, "$ARGUMENTS");
    }
    let mut notes = Vec::new();
    if body.contains("{{") {
        notes.push("its `{{ … }}` references are left as written: azazel does not fill them in".to_string());
    }
    let body = body.replace("<system>", "").replace("</system>", "");
    let mut meta = Map::new();
    if let Some(description) = description {
        meta.insert("description".to_string(), description.into());
    }
    found.files.push(FileItem {
        kind: Kind::Commands,
        scope: scope.clone(),
        from: file.to_path_buf(),
        to: Path::new("commands").join(format!("{name}.md")),
        body: Body::Text(with_frontmatter(&meta, body.trim_start_matches('\n'))),
        notes,
    });
}

fn written_command(found: &mut Found, entry: &Map<String, Value>, file: &Path, scope: &Scope) {
    if let (Some(name), Some(prompt)) = (text(entry, "name"), text(entry, "prompt")) {
        command(found, name, text(entry, "description"), prompt, file, scope);
    }
}

fn command_file(found: &mut Found, file: &Path, scope: &Scope) {
    let Some(content) = read_text(found, file) else {
        return;
    };
    let (meta, body) = split_preamble(&content);
    let stem = file
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let name = text(&meta, "name").unwrap_or(&stem).to_string();
    let before = found.files.len();
    command(found, &name, text(&meta, "description"), &body, file, scope);
    let also_a_rule = file.extension().is_some_and(|ext| ext == "md")
        && meta.get("invokable").and_then(Value::as_bool) != Some(true)
        && file.parent().is_some_and(|dir| dir.ends_with("prompts"));
    if also_a_rule && let Some(item) = found.files.get_mut(before) {
        item.notes.push(
            "it is not `invokable`, so Continue also applied it as a rule; here it is a command only"
                .to_string(),
        );
    }
}

/// The keys of `.env` that are some provider's and that no model named.
fn env_keys(found: &mut Found, dotenv: &HashMap<String, String>, used: &HashSet<String>) {
    let mut names: Vec<&String> = dotenv.keys().filter(|name| !used.contains(*name)).collect();
    names.sort();
    let mut other = 0usize;
    for name in names {
        match provider_of_variable(name) {
            Some(provider) if !found.keys.iter().any(|key| key.provider == provider) => {
                found.keys.push(Key {
                    provider,
                    key: Secret::new(&dotenv[name]),
                    origin: format!(".env ({name})"),
                });
            }
            Some(_) => {}
            None => other += 1,
        }
    }
    if other > 0 {
        found.lossy(
            Kind::Keys,
            format!(".env: {other} variables that are no provider's key are not carried over"),
        );
    }
}

/// A directory as a session names it: a path, or the `file:` URI of an editor's folder.
fn directory_of(written: &str) -> Option<PathBuf> {
    let Some(rest) = written.strip_prefix("file://") else {
        return (!written.is_empty() && !written.contains("://")).then(|| PathBuf::from(written));
    };
    let mut bytes = Vec::with_capacity(rest.len());
    let mut at = rest.bytes();
    while let Some(byte) = at.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let hex = [at.next()?, at.next()?];
        bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
    }
    let path = String::from_utf8(bytes).ok()?;
    let path = path.strip_prefix("localhost").unwrap_or(&path);
    // `/c:/work` is how a URI writes a drive.
    let drive = path.as_bytes().get(2) == Some(&b':') && path.starts_with('/');
    let path = match drive {
        true => &path[1..],
        false => path,
    };
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Whether a session id is one file name, so that it cannot lead out of the directory.
fn plain_id(id: &str) -> bool {
    let mut parts = Path::new(id).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None))
}

/// The sessions of the index; their files are read when a conversation is brought over.
fn chats(found: &mut Found, dir: &Path) {
    let index = dir.join("sessions.json");
    let Some(value) = read_json(found, &index) else {
        return;
    };
    let Some(list) = value.as_array() else {
        found.problem(&index, "not a list of sessions");
        return;
    };
    for (row, entry) in list.iter().enumerate() {
        let Some(id) = entry
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| plain_id(id))
        else {
            found.problem(&index, format!("entry {}: no usable `sessionId`", row + 1));
            continue;
        };
        let file = dir.join(format!("{id}.json"));
        if !file.is_file() {
            continue;
        }
        found.chats.push(ChatRef {
            file,
            id: id.to_string(),
            cwd: entry
                .get("workspaceDirectory")
                .and_then(Value::as_str)
                .and_then(directory_of),
            title: entry.get("title").and_then(Value::as_str).and_then(title_of),
        });
    }
}

/// The text and pictures of a message's content.
fn blocks_of(content: &Value) -> Vec<Block> {
    match content {
        Value::String(text) if !text.is_empty() => vec![Block::text(text.as_str())],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| match part["type"].as_str() {
                Some("text") => part["text"].as_str().map(Block::text),
                Some("imageUrl") => {
                    let url = part["imageUrl"]["url"].as_str()?;
                    let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
                    Some(Block::Image {
                        mime: mime.to_string(),
                        data: data.to_string(),
                    })
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The text of the context items a call produced or a message carried.
fn items_text(items: &Value) -> String {
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["content"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn call(call: &Value) -> Option<Block> {
    let id = call["id"].as_str()?;
    let name = call["function"]["name"].as_str()?;
    let arguments = &call["function"]["arguments"];
    let input = match arguments.as_str() {
        Some("") => Value::Object(Map::new()),
        Some(text) => serde_json::from_str(text).unwrap_or_else(|_| serde_json::json!({ "arguments": text })),
        None => arguments.clone(),
    };
    Some(Block::ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        input,
        signature: None,
    })
}

pub fn read_chat(reference: &ChatRef) -> Result<Chat, String> {
    let text = std::fs::read_to_string(&reference.file).map_err(|e| e.to_string())?;
    let session: Value = serde_json::from_str(&text).map_err(|e| format!("not valid JSON: {e}"))?;
    let history = session["history"].as_array().ok_or("it has no `history`")?;
    let created = reference
        .file
        .parent()
        .map(|dir| dir.join("sessions.json"))
        .and_then(|index| std::fs::read_to_string(index).ok())
        .and_then(|index| serde_json::from_str::<Value>(&index).ok())
        .and_then(|index| {
            let entry = index
                .as_array()?
                .iter()
                .find(|entry| entry["sessionId"] == reference.id.as_str())?;
            // Milliseconds, written as a string.
            let written = &entry["dateCreated"];
            match written.as_str().and_then(|text| text.parse::<i64>().ok()) {
                Some(millis) => jiff::Timestamp::from_millisecond(millis).ok(),
                None => time_of(Some(written)),
            }
        });
    let mut chat = Chat {
        id: reference.id.clone(),
        title: reference.title.clone(),
        cwd: reference.cwd.clone(),
        created,
        ..Chat::default()
    };
    // The editor writes a result as a message of its own, the command line only on the call.
    let answered: HashSet<&str> = history
        .iter()
        .filter_map(|item| item["message"]["toolCallId"].as_str())
        .collect();
    let mut failed: HashSet<&str> = HashSet::new();
    let turn = |kind| Turn { at: None, kind };
    let mut thinking: Vec<Block> = Vec::new();
    let mut summary: Option<String> = None;
    for item in history {
        let message = &item["message"];
        let role = message["role"].as_str().unwrap_or_default();
        if role != "tool"
            && let Some(summary) = summary.take()
        {
            chat.turns.push(turn(TurnKind::Compaction {
                summary,
                tokens_before: 0,
                kept: 0,
            }));
        }
        let states = item["toolCallStates"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        failed.extend(
            states
                .iter()
                .filter(|state| matches!(state["status"].as_str(), Some("errored" | "canceled")))
                .filter_map(|state| state["toolCallId"].as_str()),
        );
        let covered = item["conversationSummary"].as_str();
        match role {
            "user" => {
                let mut blocks = Vec::new();
                let attached = items_text(&item["contextItems"]);
                if !attached.is_empty() {
                    blocks.push(Block::text(attached));
                }
                blocks.extend(blocks_of(&message["content"]));
                if !blocks.is_empty() {
                    chat.turns.push(turn(TurnKind::User(blocks)));
                }
            }
            "thinking" => {
                for block in blocks_of(&message["content"]) {
                    if let Block::Text { text } = block {
                        thinking.push(Block::Thinking {
                            text,
                            signature: None,
                            redacted: false,
                        });
                    }
                }
            }
            "assistant" => {
                let mut blocks = std::mem::take(&mut thinking);
                if let Some(text) = item["reasoning"]["text"].as_str().filter(|t| !t.is_empty())
                    && blocks.is_empty()
                {
                    blocks.push(Block::Thinking {
                        text: text.to_string(),
                        signature: None,
                        redacted: false,
                    });
                }
                // A summary written as a message of its own stands in the compaction.
                if covered.is_none_or(|summary| message["content"].as_str() != Some(summary)) {
                    blocks.extend(blocks_of(&message["content"]));
                }
                let mut calls: Vec<Block> = message["toolCalls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(call)
                    .collect();
                if calls.is_empty() {
                    calls = states
                        .iter()
                        .filter_map(|state| call(&state["toolCall"]))
                        .collect();
                }
                blocks.append(&mut calls);
                if blocks.is_empty() {
                    // The message that only held a compaction's summary.
                    if let Some(covered) = covered {
                        summary = Some(covered.to_string());
                    }
                    continue;
                }
                let usage = &message["usage"];
                let count = |value: &Value| value.as_u64().unwrap_or(0);
                let cached = count(&usage["promptTokensDetails"]["cachedTokens"]);
                chat.turns.push(turn(TurnKind::Assistant {
                    blocks,
                    model: None,
                    api: None,
                    usage: Usage {
                        input: count(&usage["promptTokens"]).saturating_sub(cached),
                        output: count(&usage["completionTokens"]),
                        cache_read: cached,
                        ..Usage::default()
                    },
                    failed: false,
                }));
                for state in states {
                    let Some(id) = state["toolCallId"].as_str().filter(|id| !answered.contains(id)) else {
                        continue;
                    };
                    let mut output = items_text(&state["output"]);
                    let status = state["status"].as_str().unwrap_or_default();
                    let is_error = matches!(status, "errored" | "canceled");
                    if output.is_empty() {
                        match status {
                            "done" => {}
                            "errored" => output = "the call failed".to_string(),
                            "canceled" => output = "the call was canceled".to_string(),
                            _ => continue,
                        }
                    }
                    chat.turns.push(turn(TurnKind::ToolResult {
                        call_id: id.to_string(),
                        content: vec![Block::text(output)],
                        is_error,
                    }));
                }
            }
            "tool" => {
                if let Some(id) = message["toolCallId"].as_str() {
                    chat.turns.push(turn(TurnKind::ToolResult {
                        call_id: id.to_string(),
                        content: blocks_of(&message["content"]),
                        is_error: failed.contains(id),
                    }));
                }
            }
            _ => {}
        }
        if let Some(covered) = covered {
            summary = Some(covered.to_string());
        }
    }
    if let Some(summary) = summary {
        chat.turns.push(turn(TurnKind::Compaction {
            summary,
            tokens_before: 0,
            kept: 0,
        }));
    }
    Ok(chat)
}
