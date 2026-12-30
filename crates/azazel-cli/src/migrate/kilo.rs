//! Kilo Code: a fork of OpenCode, so its configuration and conversations are read by that
//! reader. Here is what differs: the directories and file names, and what is left from the
//! VS Code extension it was before (custom modes, workflows, rule directories, `mcp.json`),
//! which Kilo Code still reads.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use azazel_core::frontmatter;
use serde_json::{Map, Value};

use super::convert::{Env, add_commands, add_context_file, add_rules, read_json, read_text};
use super::model::{FileItem, Found, Kind, Scope, Server, Source};
use super::opencode::{self, Flavor, Layers, Models};

const FLAVOR: Flavor = Flavor {
    source: Source::Kilo,
    name: "kilo",
    // `KILO_CONFIG_DIR` adds a directory; it does not move this one.
    config_dir_var: None,
    config_var: "KILO_CONFIG",
    db_var: "KILO_DB",
    // A build of a development channel keeps a database that still has OpenCode's name.
    db_prefixes: &["kilo", "opencode"],
    global_files: &[
        "config.json",
        "kilo.json",
        "kilo.jsonc",
        "opencode.json",
        "opencode.jsonc",
    ],
    agents: &[
        "build",
        "code",
        "plan",
        "ask",
        "debug",
        "orchestrator",
        "general",
        "explore",
        "compaction",
        "title",
        "summary",
    ],
};

/// The configuration files of a `.kilo` or `.kilocode` directory, the one that wins last.
const DIR_FILES: [&str; 4] = ["kilo.jsonc", "kilo.json", "opencode.jsonc", "opencode.json"];

/// The project directories, the one that wins last.
const DIRS: [&str; 2] = [".kilocode", ".kilo"];

pub fn root(env: &Env) -> PathBuf {
    FLAVOR.data(env)
}

/// Where the VS Code extension keeps its tasks and settings.
fn extension_dir(env: &Env) -> PathBuf {
    ["Code", "User", "globalStorage", "kilocode.kilo-code"]
        .iter()
        .fold(env.config.clone(), |dir, part| dir.join(part))
}

/// The user's configuration directories beside the main one, the one that wins last.
fn more_dirs(env: &Env) -> Vec<PathBuf> {
    DIRS.iter()
        .map(|name| env.home.join(name))
        .chain(env.var("KILO_CONFIG_DIR").map(PathBuf::from))
        .collect()
}

fn global_files(env: &Env) -> Vec<PathBuf> {
    let mut out = FLAVOR.files(env);
    for dir in more_dirs(env) {
        out.extend(DIR_FILES.map(|name| dir.join(name)));
    }
    out
}

/// Everything Kilo Code holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let data = root(env);
    let config_dir = FLAVOR.config_dir(env);
    let more = more_dirs(env);
    let databases = FLAVOR.databases(env);
    let extension = extension_dir(env);
    let installed = config_dir.is_dir()
        || more.iter().any(|dir| dir.is_dir())
        || !databases.is_empty()
        || data.join("auth.json").is_file()
        || data.join("storage").is_dir()
        || data.join("project").is_dir()
        || extension.is_dir();
    if !installed {
        return None;
    }
    let mut found = Found::new(Source::Kilo, &data);

    let (config, files) = opencode::read_configs(&mut found, global_files(env));
    let catalog = opencode::models(&mut found, env, &config, &FLAVOR);
    opencode::keys(&mut found, &data, &databases);
    // The gateway's sign-in can also stand in the configuration.
    if config
        .get("provider")
        .is_some_and(|providers| !providers["kilo"]["options"]["kilocodeToken"].is_null())
    {
        found.lossy(
            Kind::Keys,
            "provider kilo: `kilocodeToken` is a sign-in and is not copied; `azazel login kilo` takes an API key",
        );
    }
    opencode::servers(&mut found, &config, &Scope::Home);
    opencode::settings(&mut found, &config);
    opencode::leftovers(&mut found, &config, None);

    let layers = Layers {
        config: &config,
        files: &files,
        rules: opencode::rules_of(&config),
    };
    let legacy = env.home.join(".kilocode");
    let start = found.files.len();
    // What the extension left is what Kilo Code ranks lowest, so it comes first.
    for dir in DIRS {
        workflows(&mut found, &env.home.join(dir), &Scope::Home, &catalog);
    }
    let mode_files = [
        legacy
            .join("cli")
            .join("global")
            .join("settings")
            .join("custom_modes.yaml"),
        env.home.join(".kilocodemodes"),
    ];
    modes(&mut found, &mode_files, &Scope::Home, &catalog, &layers);
    definitions(
        &mut found,
        env,
        &config_dir,
        &more,
        &layers,
        &Scope::Home,
        &catalog,
    );
    // The first of these that is there is the one that is read.
    let context = env
        .var("KILO_CONFIG_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain([config_dir.clone()])
        .map(|dir| dir.join("AGENTS.md"))
        .find(|file| file.is_file());
    if let Some(file) = context {
        add_context_file(&mut found, &file, &Scope::Home, "kilo-agents.md", env);
    }
    for dir in DIRS {
        rules(&mut found, &env.home.join(dir).join("rules"), &Scope::Home);
    }
    instructions(&mut found, env, &config_dir, &files, &Scope::Home);
    last_wins(&mut found.files, start);

    if legacy.join(".kilocodeignore").is_file() {
        ignored(&mut found);
        // It denies paths, which a mode that asks nothing would not keep.
        found
            .settings
            .retain(|setting| setting.value.as_str() != Some("auto"));
    }
    if data.join("mcp-auth.json").is_file() {
        found.lossy(
            Kind::Mcp,
            "mcp-auth.json: sign-ins to MCP servers are not copied; sign in with azazel",
        );
    }
    if extension.is_dir() {
        found.lossy(
            Kind::Settings,
            format!(
                "the VS Code extension's directory {} is not read: the tasks, modes, workflows, skills and MCP \
                 servers kept there are not brought over",
                extension.display()
            ),
        );
    }

    opencode::chats(&mut found, &data, &databases);
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// What Kilo Code holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let dirs = DIRS.map(|name| project.join(name));
    opencode::in_place(project, found);
    let mut candidates: Vec<PathBuf> = ["kilo.json", "kilo.jsonc", "opencode.json", "opencode.jsonc"]
        .map(|name| project.join(name))
        .into();
    for dir in &dirs {
        candidates.extend(DIR_FILES.map(|name| dir.join(name)));
    }
    let (config, files) = opencode::read_configs(found, candidates);
    let by_mode = mode_rules(project);
    let modes_file = project.join(".kilocodemodes");
    let rules_file = project.join(".kilocoderules");
    let ignore_file = project.join(".kilocodeignore");
    if config.is_empty()
        && by_mode.is_empty()
        && !dirs.iter().any(|dir| dir.is_dir())
        && ![&modes_file, &rules_file, &ignore_file]
            .iter()
            .any(|file| file.is_file())
    {
        return;
    }
    // The user's own providers, so that a model of theirs keeps its name, and their rules,
    // which hold for the project's agents too.
    let mut scratch = Found::new(Source::Kilo, &root(env));
    let (global, _) = opencode::read_configs(&mut scratch, global_files(env));
    let catalog = opencode::models(&mut scratch, env, &global, &FLAVOR);
    let mut shared = opencode::rules_of(&global);
    shared.extend(opencode::rules_of(&config));
    let layers = Layers {
        config: &config,
        files: &files,
        rules: shared,
    };

    if ignore_file.is_file() || opencode::rules_of(&config).iter().any(|rule| !rule.allows()) {
        opencode::stricter(found, &global);
    }
    opencode::servers(found, &config, &here);
    // `.kilo` wins over `.kilocode`, and the configuration over both.
    for dir in dirs.iter().rev() {
        legacy_servers(found, &dir.join("mcp.json"), &here);
    }

    let start = found.files.len();
    for dir in &dirs {
        workflows(found, dir, &here, &catalog);
    }
    modes(found, &[modes_file], &here, &catalog, &layers);
    definitions(found, env, &dirs[1], &dirs[..1], &layers, &here, &catalog);
    if rules_file.is_file() {
        add_context_file(found, &rules_file, &here, "kilocoderules.md", env);
    }
    for dir in &dirs {
        rules(found, &dir.join("rules"), &here);
    }
    instructions(found, env, project, &files, &here);
    last_wins(&mut found.files, start);

    if !by_mode.is_empty() {
        found.lossy(
            Kind::Rules,
            format!("rules of one mode are not carried over: {}", by_mode.join(", ")),
        );
    }
    if ignore_file.is_file() {
        ignored(found);
    }
    opencode::leftovers(found, &config, Some(project));
}

fn ignored(found: &mut Found) {
    found.lossy(
        Kind::Settings,
        ".kilocodeignore is not carried over: deny those paths with azazel's permission rules",
    );
}

/// The agents, commands and skills of the configuration directories: those `others` hold, and
/// those of `main` with what the configuration itself defines.
fn definitions(
    found: &mut Found,
    env: &Env,
    main: &Path,
    others: &[PathBuf],
    layers: &Layers<'_>,
    scope: &Scope,
    catalog: &Models,
) {
    let nothing = Map::new();
    let files_only = Layers {
        config: &nothing,
        files: &[],
        rules: layers.rules.clone(),
    };
    // In a project `.kilocode` ranks below `.kilo`; the user's main directory below the others.
    if matches!(scope, Scope::Home) {
        opencode::definitions(found, env, main, layers, scope, catalog, &FLAVOR);
    }
    for dir in others {
        opencode::definitions(found, env, dir, &files_only, scope, catalog, &FLAVOR);
    }
    if matches!(scope, Scope::Project(_)) {
        opencode::definitions(found, env, main, layers, scope, catalog, &FLAVOR);
    }
}

/// Kilo Code reads several places for one name, and one file may be listed twice: of those
/// added since `start`, the last is the one it uses.
fn last_wins(files: &mut Vec<FileItem>, start: usize) {
    let added = files.split_off(start);
    for (index, item) in added.iter().enumerate() {
        let replaced = added[index + 1..]
            .iter()
            .any(|other| other.to == item.to || (item.kind == Kind::Rules && other.from == item.from));
        if !replaced {
            files.push(item.clone());
        }
    }
}

/// Workflows are commands.
fn workflows(found: &mut Found, dir: &Path, scope: &Scope, catalog: &Models) {
    add_commands(found, &dir.join("workflows"), scope, false, &catalog.providers);
}

/// The Markdown files directly in a rules directory; Kilo Code looks no deeper.
fn rules(found: &mut Found, dir: &Path, scope: &Scope) {
    let start = found.files.len();
    add_rules(found, dir, scope, "kilo");
    let added = found.files.split_off(start);
    found
        .files
        .extend(added.into_iter().filter(|item| item.from.parent() == Some(dir)));
}

/// The names of the rules a project keeps for one mode.
fn mode_rules(project: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for (dir, prefix) in [
        ("", ".kilocoderules-"),
        (".kilocode", "rules-"),
        (".kilo", "rules-"),
    ] {
        let entries = std::fs::read_dir(project.join(dir))
            .into_iter()
            .flatten()
            .flatten();
        out.extend(entries.filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(prefix)
                .then(|| Path::new(dir).join(&name).to_string_lossy().replace('\\', "/"))
        }));
    }
    out.sort();
    out
}

/// The files `instructions` names, of every configuration file: Kilo Code adds the lists up.
fn instructions(
    found: &mut Found,
    env: &Env,
    base: &Path,
    files: &[(PathBuf, Map<String, Value>)],
    scope: &Scope,
) {
    let mut used = HashSet::new();
    for (file, part) in files {
        // OpenCode reads these two of a project as well: under its name for the rule, what
        // both list comes over once.
        let shared = matches!(scope, Scope::Project(_))
            && file.parent() == Some(base)
            && file
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("opencode."));
        let prefix = if shared { "opencode" } else { FLAVOR.name };
        opencode::instructions(found, env, base, part, scope, prefix, &mut used);
    }
}

/// The servers of an `mcp.json` the extension wrote, but for those already there.
fn legacy_servers(found: &mut Found, file: &Path, scope: &Scope) {
    if !file.is_file() {
        return;
    }
    let Some(json) = read_json(found, file) else {
        return;
    };
    for (name, server) in json["mcpServers"].as_object().into_iter().flatten() {
        if found
            .servers
            .iter()
            .any(|known| known.scope == *scope && known.name == *name)
        {
            continue;
        }
        if server["alwaysAllow"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
        {
            found.lossy(
                Kind::Mcp,
                format!("server {name}: `alwaysAllow` is not carried over"),
            );
        }
        found.servers.push(Server {
            scope: scope.clone(),
            name: name.clone(),
            entry: server.clone(),
            timeout: None,
        });
    }
}

/// The custom modes of the files, as agents. A later file's mode replaces an earlier one's.
fn modes(found: &mut Found, files: &[PathBuf], scope: &Scope, catalog: &Models, layers: &Layers<'_>) {
    for file in files.iter().filter(|file| file.is_file()) {
        let Some(content) = read_text(found, file) else {
            continue;
        };
        let Ok(yaml) = frontmatter::parse(&content) else {
            // The parser's message may quote a line of the file.
            found.problem(file, "not valid YAML");
            continue;
        };
        for mode in yaml
            .get("customModes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let entry = mode
                .as_object()
                .and_then(|mode| Some((mode, opencode::text(mode, "slug")?)));
            match entry {
                Some((mode, slug)) => custom_mode(found, scope, catalog, layers, slug, mode, file),
                None => found.problem(file, "a mode without a `slug` is left out"),
            }
        }
    }
}

fn custom_mode(
    found: &mut Found,
    scope: &Scope,
    catalog: &Models,
    layers: &Layers<'_>,
    slug: &str,
    mode: &Map<String, Value>,
    file: &Path,
) {
    // Kilo Code uses its own agents for the modes it used to come with, `architect` too.
    if slug == "architect" || FLAVOR.agents.contains(&slug) {
        found.lossy(
            Kind::Agents,
            format!("mode {slug}: changes to a built-in mode are not carried over"),
        );
        return;
    }
    let mut allowed: Vec<&str> = Vec::new();
    let mut limited: Vec<&str> = Vec::new();
    let mut unknown: Vec<&str> = Vec::new();
    let groups = mode.get("groups").and_then(Value::as_array);
    let groups = groups.map_or(&[][..], Vec::as_slice);
    for (index, group) in groups.iter().enumerate() {
        // A group is a name, or a name with what it is limited to, as a pair or as the next item.
        // Kilo Code asks before every use of one whose options it cannot tell.
        let (name, restricted) = match group {
            Value::String(name) => (
                Some(name.as_str()),
                groups.get(index + 1).is_some_and(Value::is_object),
            ),
            Value::Array(pair) => (
                pair.first().and_then(Value::as_str),
                match pair.get(1) {
                    None | Some(Value::Null) => false,
                    Some(Value::Object(options)) => options.keys().any(|key| key != "description"),
                    Some(_) => true,
                },
            ),
            _ => (None, false),
        };
        let Some(name) = name else { continue };
        let actions: &[&str] = match name {
            "read" => &["read", "glob", "grep"],
            "edit" => &["edit"],
            "command" => &["shell"],
            other => {
                unknown.push(other);
                continue;
            }
        };
        match restricted {
            true => limited.extend(actions),
            false => allowed.extend(actions),
        }
    }
    let mut permission = Map::new();
    permission.insert("*".into(), "deny".into());
    for action in allowed.iter().filter(|action| !limited.contains(action)) {
        permission.insert((*action).into(), "allow".into());
    }
    let mut meta = Map::new();
    let description = ["description", "whenToUse", "name"]
        .iter()
        .find_map(|key| opencode::text(mode, key));
    if let Some(description) = description {
        meta.insert("description".into(), description.into());
    }
    meta.insert("mode".into(), "primary".into());
    meta.insert("permission".into(), Value::Object(permission));
    let body = ["roleDefinition", "customInstructions"]
        .iter()
        .filter_map(|key| opencode::text(mode, key))
        .collect::<Vec<_>>()
        .join("\n\n");
    let before = found.files.len();
    opencode::agent(
        found,
        scope,
        catalog,
        &layers.rules,
        slug,
        &meta,
        &body,
        file,
        &FLAVOR,
    );
    for item in &mut found.files[before..] {
        item.notes.retain(|note| note != opencode::TAKEN_AWAY);
        item.notes.push(
            "it gets the tools of its groups only, not those for the web, tasks and to-dos".to_string(),
        );
        if !limited.is_empty() {
            item.notes
                .push("a tool it could use only on some files, or had to ask for, is taken away".to_string());
        }
        if !unknown.is_empty() {
            item.notes
                .push(format!("tool groups not carried over: {}", unknown.join(", ")));
        }
    }
}
