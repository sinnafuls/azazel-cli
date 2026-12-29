//! Roo Code: the storage of its VS Code extension (or the directory `customStoragePath`
//! names), `~/.roo`, and a project's `.roo/`, `.roomodes` and `.roorules`. What it shares with
//! Cline is read by the code in `cline`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::cline::{self, EDITORS};
use super::convert::{Env, add_commands, add_rules, add_skills, markdown_files, read_json, read_yaml};
use super::model::{Body, ChatRef, FileItem, Found, InPlace, Kind, Scope, Source};

const EXTENSION: &str = "rooveterinaryinc.roo-cline";

/// The settings files of the editors.
fn editor_settings(env: &Env) -> impl Iterator<Item = PathBuf> {
    EDITORS
        .iter()
        .map(|editor| env.config.join(editor).join("User").join("settings.json"))
}

fn settings_of(file: &Path) -> Option<Result<Map<String, Value>, String>> {
    let text = std::fs::read_to_string(file).ok()?;
    Some(serde_json::from_str(&azazel_core::jsonc::strip(&text)).map_err(|e| format!("not valid JSON: {e}")))
}

/// The extension's storage in every editor, and the directories moved elsewhere.
fn storage(env: &Env) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for file in editor_settings(env) {
        if let Some(Ok(settings)) = settings_of(&file)
            && let Some(dir) = settings
                .get("roo-cline.customStoragePath")
                .and_then(Value::as_str)
        {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() && dir.is_dir() && !out.contains(&dir) {
                out.push(dir);
            }
        }
    }
    out.extend(cline::extension_dirs(env, EXTENSION));
    out
}

pub fn root(env: &Env) -> PathBuf {
    storage(env)
        .into_iter()
        .next()
        .unwrap_or_else(|| env.home.join(".roo"))
}

/// Everything Roo Code holds for the user and for `project`.
pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let storage = storage(env);
    let home = env.home.join(".roo");
    if storage.is_empty() && !home.is_dir() {
        return None;
    }
    let mut out = Found::new(Source::Roo, &root(env));
    let found = &mut out;
    found.lossy(
        Kind::Keys,
        "API keys and provider profiles are in the editor's secret storage and cannot be read; \
         add them with `azazel login`",
    );
    found.lossy(
        Kind::Settings,
        "the extension's settings (custom instructions, auto-approval, mode prompts) are in the \
         editor's state database and are not read; azazel keeps asking",
    );
    vscode_settings(env, found);

    for dir in &storage {
        let settings = dir.join("settings");
        cline::mcp_file(found, &settings.join("mcp_settings.json"), &Scope::Home, None);
    }
    add_rules(found, &home.join("rules"), &Scope::Home, "roo");
    add_commands(
        found,
        &home.join("commands"),
        &Scope::Home,
        false,
        &Default::default(),
    );
    add_skills(found, &home.join("skills"), &Scope::Home);
    let mut used = HashSet::new();
    for dir in &storage {
        let file = dir.join("settings").join("custom_modes.yaml");
        modes(found, &file, &Scope::Home, &[&home], None, &mut used);
    }
    left_by_mode(found, &home, &used);
    let skills = env.home.join(".agents").join("skills");
    if skills.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: skills,
        });
    }

    chats(found, &storage);
    super::scan_project(env, project, found);
    Some(out)
}

/// Names what the editors' own settings say about the extension.
fn vscode_settings(env: &Env, found: &mut Found) {
    for file in editor_settings(env) {
        match settings_of(&file) {
            Some(Ok(settings)) => {
                let names: Vec<&str> = settings
                    .keys()
                    .map(String::as_str)
                    .filter(|key| key.starts_with("roo-cline.") && *key != "roo-cline.customStoragePath")
                    .collect();
                if !names.is_empty() {
                    found.lossy(
                        Kind::Settings,
                        format!("{}: {} not carried over", file.display(), names.join(", ")),
                    );
                }
            }
            // Another program's file: only a broken one that mentions Roo matters.
            Some(Err(why)) if std::fs::read_to_string(&file).is_ok_and(|t| t.contains("roo-cline.")) => {
                found.problem(&file, why);
            }
            _ => {}
        }
    }
}

/// What Roo Code holds inside `project`.
pub fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let here = Scope::Project(project.to_path_buf());
    let roo = project.join(".roo");
    let home = env.home.join(".roo");
    // A project that is the home directory would list the user's own things twice.
    let is_home = azazel_core::paths::canonical(&roo) == azazel_core::paths::canonical(&home);
    let mut own_rules = false;
    if !is_home {
        cline::mcp_file(found, &roo.join("mcp.json"), &here, None);
        let before = found.files.len();
        add_rules(found, &roo.join("rules"), &here, "roo");
        own_rules = found.files.len() > before;
        add_commands(found, &roo.join("commands"), &here, false, &Default::default());
        add_skills(found, &roo.join("skills"), &here);
    }
    // Roo reads `.roorules` only without a `.roo/rules`, and `.clinerules` only without both.
    let single = project.join(".roorules");
    if !own_rules && single.is_file() {
        own_rules = true;
        found.files.push(FileItem {
            kind: Kind::Rules,
            scope: here.clone(),
            from: single,
            to: Path::new("rules").join("roo").join("roorules.md"),
            body: Body::Copy,
            notes: Vec::new(),
        });
    }
    let cline_rules = project.join(".clinerules");
    if !own_rules && cline_rules.exists() {
        found.in_place.push(InPlace {
            kind: Kind::Rules,
            path: cline_rules,
        });
    }

    let mut used = HashSet::new();
    let mut rule_dirs: Vec<&Path> = Vec::new();
    // The user's own rules stay out of a file that is written into the project.
    if !is_home {
        rule_dirs.push(&roo);
    }
    let file = project.join(".roomodes");
    let before = found.files.len();
    modes(found, &file, &here, &rule_dirs, Some(project), &mut used);
    let global: Vec<PathBuf> = found.files[before..]
        .iter()
        .filter_map(|item| item.to.file_stem())
        .map(|slug| home.join(format!("rules-{}", slug.to_string_lossy())))
        .filter(|dir| !is_home && dir.is_dir())
        .collect();
    for dir in global {
        found.lossy(
            Kind::Rules,
            format!("{}: not written into the project's agent", dir.display()),
        );
    }
    if !is_home {
        left_by_mode(found, &roo, &used);
    }

    for name in [".rooignore", "AGENT.md", "AGENTS.local.md"] {
        if project.join(name).is_file() {
            found.lossy(Kind::Rules, format!("{name} is not carried over"));
        }
    }
    let skills = project.join(".agents").join("skills");
    if skills.is_dir() {
        found.in_place.push(InPlace {
            kind: Kind::Skills,
            path: skills,
        });
    }
    let instructions = project.join("AGENTS.md");
    if instructions.is_file() {
        found.in_place.push(InPlace {
            kind: Kind::Rules,
            path: instructions,
        });
    }
}

/// Names the rules, skills and prompts of modes that no agent took.
fn left_by_mode(found: &mut Found, roo: &Path, used: &HashSet<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(roo)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (kind, what) = if name.starts_with("rules-") && !used.contains(&path) {
            (Kind::Rules, "rules of a mode that has no agent")
        } else if name.starts_with("skills-") {
            (Kind::Skills, "skills limited to one mode")
        } else if name.starts_with("system-prompt-") {
            (Kind::Settings, "a system prompt of a mode")
        } else {
            continue;
        };
        found.lossy(kind, format!("{}: {what}; left out", path.display()));
    }
}

/// The text a mode's rule files add to its prompt, from the `rules-<slug>` directory of each
/// of `dirs` or, in a project, the older single file.
fn mode_rules(
    found: &mut Found,
    slug: &str,
    dirs: &[&Path],
    project: Option<&Path>,
    used: &mut HashSet<PathBuf>,
) -> String {
    let mut files = Vec::new();
    for dir in dirs {
        let dir = dir.join(format!("rules-{slug}"));
        if dir.is_dir() {
            files.extend(markdown_files(&dir, true));
            note_other_files(found, &dir);
            used.insert(dir);
        }
    }
    if let Some(project) = project
        && !used.contains(&project.join(".roo").join(format!("rules-{slug}")))
        && let Some(file) = [".roorules-", ".clinerules-"]
            .iter()
            .map(|prefix| project.join(format!("{prefix}{slug}")))
            .find(|file| file.is_file())
    {
        files.push(file);
    }
    files
        .iter()
        .filter_map(|file| super::convert::read_text(found, file))
        .map(|text| format!("\n\n{}", text.trim()))
        .collect()
}

/// Names the files of a rules directory that are not Markdown.
fn note_other_files(found: &mut Found, dir: &Path) {
    let mut pending = vec![(dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = pending.pop() {
        for path in std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            if path.is_dir() {
                if depth < 6 {
                    pending.push((path, depth + 1));
                }
            } else if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("mdc"))
            {
                found.lossy(
                    Kind::Rules,
                    format!("{}: not a Markdown file; left out", path.display()),
                );
            }
        }
    }
}

/// The azazel tools of a mode's tool groups. A group azazel cannot limit the same way is left
/// out, so an agent never has more than the mode had.
fn group_tools(groups: &[Value], notes: &mut Vec<String>) -> Vec<&'static str> {
    // What every mode may do.
    let mut tools = vec!["ask_user", "todo", "skill"];
    let mut left = Vec::new();
    for group in groups {
        let (name, options) = match group {
            Value::Array(pair) => (pair.first().and_then(Value::as_str), pair.get(1)),
            other => (other.as_str(), None),
        };
        let limited = options.is_some_and(|options| {
            options.as_object().is_none_or(|options| {
                options
                    .iter()
                    .any(|(key, value)| key != "description" && !value.is_null())
            })
        });
        let ours: &[&'static str] = match name {
            Some(name) if limited => {
                notes.push(format!(
                    "the `{name}` tools were limited to some files, which azazel cannot express; \
                     the agent does not get them"
                ));
                &[]
            }
            Some("read") => &["read", "grep", "glob"],
            Some("edit") => &["write", "edit"],
            Some("command") => &["shell", "job"],
            Some("mcp") => &["mcp__*"],
            Some("modes") => &[],
            other => {
                left.push(other.unwrap_or("?").to_string());
                &[]
            }
        };
        tools.extend(
            ours.iter()
                .filter(|tool| !tools.contains(tool))
                .collect::<Vec<_>>(),
        );
    }
    if !left.is_empty() {
        notes.push(format!("tool groups dropped: {}", left.join(", ")));
    }
    tools
}

/// The custom modes of a file, each an agent definition.
fn modes(
    found: &mut Found,
    file: &Path,
    scope: &Scope,
    rule_dirs: &[&Path],
    project: Option<&Path>,
    used: &mut HashSet<PathBuf>,
) {
    let Some(value) = read_yaml(found, file) else {
        return;
    };
    let Some(list) = value["customModes"].as_array() else {
        found.problem(file, "no `customModes` list");
        return;
    };
    for (row, mode) in list.iter().enumerate() {
        let field = |key: &str| mode[key].as_str().map(str::trim).filter(|text| !text.is_empty());
        let Some(slug) =
            field("slug").filter(|slug| slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        else {
            found.problem(file, format!("mode {}: no usable `slug`", row + 1));
            continue;
        };
        let (Some(role), Some(groups)) = (field("roleDefinition"), mode["groups"].as_array()) else {
            found.problem(file, format!("mode {slug}: no `roleDefinition` or `groups`"));
            continue;
        };
        if found
            .files
            .iter()
            .any(|item| &item.scope == scope && item.to == Path::new("agents").join(format!("{slug}.md")))
        {
            continue;
        }
        let mut notes = Vec::new();
        let tools = group_tools(groups, &mut notes);
        let other: Vec<&str> = mode
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, _)| key.as_str())
            .filter(|key| {
                ![
                    "slug",
                    "name",
                    "roleDefinition",
                    "whenToUse",
                    "description",
                    "customInstructions",
                    "groups",
                    "source",
                ]
                .contains(key)
            })
            .collect();
        if !other.is_empty() {
            notes.push(format!("fields dropped: {}", other.join(", ")));
        }
        for note in &notes {
            found.lossy(Kind::Agents, format!("mode {slug}: {note}"));
        }
        let mut body = role.to_string();
        if let Some(instructions) = field("customInstructions") {
            body.push_str("\n\n");
            body.push_str(instructions);
        }
        body.push_str(&mode_rules(found, slug, rule_dirs, project, used));
        let description = field("description")
            .or_else(|| field("whenToUse"))
            .or_else(|| field("name"))
            .unwrap_or(slug);
        if let Some(item) = cline::add_agent(found, file, scope, slug, description, Some(tools), &body) {
            item.notes = notes;
        }
    }
}

// ---------------------------------------------------------------- chats

struct Task {
    parent: Option<String>,
    children: Vec<String>,
    chat: ChatRef,
}

/// The tasks of one storage directory that have messages, and how many have them but are
/// listed nowhere. `history_item.json` of a task is preferred to `_index.json`. A listed task
/// without messages goes to `missing`.
fn tasks(found: &mut Found, base: &Path, missing: &mut HashSet<String>) -> (Vec<Task>, usize) {
    let dir = base.join("tasks");
    let index_file = dir.join("_index.json");
    let index: HashMap<String, Value> = match read_json(found, &index_file) {
        Some(mut value) => match value.get_mut("entries").map(Value::take) {
            Some(Value::Array(entries)) => entries
                .into_iter()
                .filter_map(|entry| Some((entry["id"].as_str()?.to_string(), entry)))
                .collect(),
            _ => {
                found.problem(&index_file, "no `entries` list");
                HashMap::new()
            }
        },
        None => HashMap::new(),
    };
    let mut ids: BTreeSet<String> = index.keys().cloned().collect();
    ids.extend(
        std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned()),
    );
    let mut out = Vec::new();
    let mut unlisted = 0;
    for id in ids.into_iter().filter(|id| cline::plain_id(id)) {
        let history = dir.join(&id).join("history_item.json");
        let file = dir.join(&id).join("api_conversation_history.json");
        if !file.is_file() {
            if index.contains_key(&id) || history.is_file() {
                missing.insert(id);
            }
            continue;
        }
        let item = read_json(found, &history);
        let Some(item) = item.as_ref().or_else(|| index.get(&id)) else {
            unlisted += 1;
            continue;
        };
        let string = |key: &str| item[key].as_str().filter(|text| !text.is_empty());
        out.push(Task {
            parent: string("parentTaskId").map(str::to_string),
            children: item["childIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            chat: ChatRef {
                cwd: string("workspace").map(PathBuf::from),
                title: string("task").and_then(cline::title),
                file,
                id,
            },
        });
    }
    (out, unlisted)
}

/// The sub-tasks of every task, from the links of either side.
fn links(tasks: &[Task]) -> HashMap<String, Vec<String>> {
    let known: HashSet<&str> = tasks.iter().map(|task| task.chat.id.as_str()).collect();
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut link = |parent: &str, child: &str| {
        if known.contains(parent) && known.contains(child) {
            let children = out.entry(parent.to_string()).or_default();
            if !children.iter().any(|known| known == child) {
                children.push(child.to_string());
            }
        }
    };
    for task in tasks {
        if let Some(parent) = &task.parent {
            link(parent, &task.chat.id);
        }
        for child in &task.children {
            link(&task.chat.id, child);
        }
    }
    out
}

fn chats(found: &mut Found, storage: &[PathBuf]) {
    let mut seen = HashSet::new();
    let mut missing = HashSet::new();
    let mut unlisted = 0;
    for base in storage {
        let (mut tasks, left) = tasks(found, base, &mut missing);
        unlisted += left;
        tasks.retain(|task| seen.insert(task.chat.id.clone()));
        let children = links(&tasks);
        let all = tasks.into_iter().map(|task| task.chat).collect();
        cline::list_chats(found, all, &children);
    }
    cline::note_missing(found, &missing, &seen);
    if unlisted > 0 {
        found.lossy(
            Kind::Chats,
            format!("{unlisted} tasks have no history entry, so their directory is not known; left out"),
        );
    }
}
