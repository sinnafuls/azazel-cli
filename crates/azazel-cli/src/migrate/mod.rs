//! `azazel migrate` and `/migrate`: bringing over what pi, omp, jcode, Claude Code and Codex
//! CLI hold: providers, models and roles, API keys, skills, commands, agent definitions, MCP
//! servers, rule files, settings, conversations and memories.
//!
//! Each source has a reader ([`pi`], [`omp`], [`jcode`], [`claude`], [`codex`]) that turns its
//! files into one shape ([`model::Found`]); [`write`] brings that into azazel's own files and
//! reports on every thing. The sources are only ever read.

mod aider;
mod antigravity;
mod chat;
mod claude;
mod cline;
mod cloudroom;
mod codex;
mod continue_dev;
mod convert;
mod copilot;
mod crush;
mod deepseek;
mod editors;
mod gemini;
mod goose;
mod hermes;
mod jcode;
mod kilo;
mod kimi;
mod model;
mod omp;
mod openclaw;
mod opencode;
mod pi;
mod projects;
mod qwen;
mod roo;
#[cfg(feature = "memory")]
mod sqlite;
#[cfg(test)]
mod tests;
mod vibe;
mod write;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use azazel_core::Paths;

pub use self::convert::Env;
pub use self::model::{Chat, ChatRef, Found, Kind, MemoryItem, Report, Scope, Source, Status};
pub use self::projects::{Project, choose, known_projects};
use crate::print::{EXIT_FAILED, EXIT_OK, EXIT_USAGE};

/// What to bring over, and how.
#[derive(Clone)]
pub struct Options {
    pub kinds: Vec<Kind>,
    /// Report what would be done; write nothing.
    pub dry_run: bool,
    /// Replace what is already there instead of leaving it.
    pub overwrite: bool,
    /// Told what is being worked on, for a run that takes long.
    pub progress: Arc<dyn Fn(&str) + Send + Sync>,
}

impl Options {
    pub fn new(kinds: Vec<Kind>, dry_run: bool, overwrite: bool) -> Options {
        Options {
            kinds,
            dry_run,
            overwrite,
            progress: Arc::new(|_| {}),
        }
    }
}

/// Where `source` keeps its data for the user of `env`.
pub fn root_of(source: Source, env: &Env) -> PathBuf {
    match source {
        Source::Pi => pi::root(env),
        Source::Omp => omp::root(env),
        Source::Jcode => jcode::root(env),
        Source::Claude => claude::root(env),
        Source::Codex => codex::root(env),
        Source::Hermes => hermes::root(env),
        Source::Opencode => opencode::root(env),
        Source::Kilo => kilo::root(env),
        Source::Gemini => gemini::root(env),
        Source::Qwen => qwen::root(env),
        Source::Kimi => kimi::root(env),
        Source::Vibe => vibe::root(env),
        Source::Deepseek => deepseek::root(env),
        Source::Continue => continue_dev::root(env),
        Source::Crush => crush::root(env),
        Source::Goose => goose::root(env),
        Source::Cline => cline::root(env),
        Source::Roo => roo::root(env),
        Source::Editors => editors::root(env),
        Source::Aider => aider::root(env),
        Source::Openclaw => openclaw::root(env),
        Source::Antigravity => antigravity::root(env),
        Source::Copilot => copilot::root(env),
        Source::Cloudroom => cloudroom::root(env),
    }
}

/// What each of `sources` holds, for the user and for `project`. A source that is not
/// installed is left out.
pub fn scan(env: &Env, project: &Path, sources: &[Source]) -> Vec<Found> {
    sources
        .iter()
        .filter_map(|source| match source {
            Source::Pi => pi::scan(env, project),
            Source::Omp => omp::scan(env, project),
            Source::Jcode => jcode::scan(env, project),
            Source::Claude => claude::scan(env, project),
            Source::Codex => codex::scan(env, project),
            Source::Hermes => hermes::scan(env, project),
            Source::Opencode => opencode::scan(env, project),
            Source::Kilo => kilo::scan(env, project),
            Source::Gemini => gemini::scan(env, project),
            Source::Qwen => qwen::scan(env, project),
            Source::Kimi => kimi::scan(env, project),
            Source::Vibe => vibe::scan(env, project),
            Source::Deepseek => deepseek::scan(env, project),
            Source::Continue => continue_dev::scan(env, project),
            Source::Crush => crush::scan(env, project),
            Source::Goose => goose::scan(env, project),
            Source::Cline => cline::scan(env, project),
            Source::Roo => roo::scan(env, project),
            Source::Editors => editors::scan(env, project),
            Source::Aider => aider::scan(env, project),
            Source::Openclaw => openclaw::scan(env, project),
            Source::Antigravity => antigravity::scan(env, project),
            Source::Copilot => copilot::scan(env, project),
            Source::Cloudroom => cloudroom::scan(env, project),
        })
        .collect()
}

/// Adds what the source of `found` holds for `project` alone. Its notes name the project, so
/// that they stay apart from the same words about something of the user's.
fn scan_project(env: &Env, project: &Path, found: &mut Found) {
    let users = std::mem::take(&mut found.lossy);
    match found.source {
        Source::Pi => pi::scan_project(env, project, found),
        Source::Omp => omp::scan_project(env, project, found),
        Source::Jcode => jcode::scan_project(env, project, found),
        Source::Claude => claude::scan_project(env, project, found),
        Source::Codex => codex::scan_project(env, project, found),
        Source::Hermes => hermes::scan_project(env, project, found),
        Source::Opencode => opencode::scan_project(env, project, found),
        Source::Kilo => kilo::scan_project(env, project, found),
        Source::Gemini => gemini::scan_project(env, project, found),
        Source::Qwen => qwen::scan_project(env, project, found),
        Source::Kimi => kimi::scan_project(env, project, found),
        Source::Vibe => vibe::scan_project(env, project, found),
        Source::Deepseek => deepseek::scan_project(env, project, found),
        Source::Continue => continue_dev::scan_project(env, project, found),
        Source::Crush => crush::scan_project(env, project, found),
        Source::Goose => goose::scan_project(env, project, found),
        Source::Cline => cline::scan_project(env, project, found),
        Source::Roo => roo::scan_project(env, project, found),
        Source::Editors => editors::scan_project(env, project, found),
        Source::Aider => aider::scan_project(env, project, found),
        Source::Openclaw => openclaw::scan_project(env, project, found),
        Source::Antigravity => antigravity::scan_project(env, project, found),
        Source::Copilot => copilot::scan_project(env, project, found),
        Source::Cloudroom => cloudroom::scan_project(env, project, found),
    }
    for note in &mut found.lossy {
        note.project = Some(project.to_path_buf());
    }
    found.lossy.splice(0..0, users);
}

/// Reads one conversation of the source `found` came from.
fn read_chat(found: &Found, reference: &ChatRef) -> Result<Chat, String> {
    match found.source {
        Source::Pi => pi::read_chat(reference, None),
        Source::Omp => omp::read_chat(&found.root, reference),
        Source::Jcode => jcode::read_chat(reference),
        Source::Claude => claude::read_chat(reference),
        Source::Codex => codex::read_chat(reference),
        Source::Hermes => hermes::read_chat(reference),
        Source::Opencode | Source::Kilo => opencode::read_chat(reference),
        Source::Gemini => gemini::read_chat(reference),
        Source::Qwen => qwen::read_chat(reference),
        Source::Kimi => kimi::read_chat(reference),
        Source::Vibe => vibe::read_chat(reference),
        Source::Deepseek => deepseek::read_chat(reference),
        Source::Continue => continue_dev::read_chat(reference),
        Source::Crush => crush::read_chat(reference),
        Source::Goose => goose::read_chat(reference),
        Source::Cline | Source::Roo => cline::read_chat(found, reference),
        Source::Editors => Err("the chats of these programs are not read".to_string()),
        Source::Aider => aider::read_chat(reference),
        Source::Openclaw => openclaw::read_chat(reference),
        Source::Antigravity => antigravity::read_chat(reference),
        Source::Copilot => copilot::read_chat(reference),
        Source::Cloudroom => cloudroom::read_chat(reference),
    }
}

/// Brings what was found into the azazel home of `paths` (and into the projects it belongs
/// to), or for a dry run says what that would do.
pub async fn migrate(paths: &Paths, found: &[Found], options: &Options) -> Report {
    let mut report = Report {
        dry_run: options.dry_run,
        ..Report::default()
    };
    // A dry run edits a copy of the configuration, so that what it reports is what the files
    // would take.
    let scratch = match options.dry_run {
        true => tempfile::tempdir().ok(),
        false => None,
    };
    let config_home = match &scratch {
        Some(scratch) => {
            for name in ["config.toml", azazel_ai::models_file::FILE_NAME] {
                let _ = std::fs::copy(paths.home.join(name), scratch.path().join(name));
            }
            scratch.path().to_path_buf()
        }
        None => paths.home.clone(),
    };
    let mut planned = write::Planned::default();
    for found in found {
        report.sources.push((found.source, found.root.clone()));
        let mut run = write::Run {
            paths,
            options,
            report: &mut report,
            planned: &mut planned,
            source: found.source,
            config_home: config_home.clone(),
        };
        write::apply(&mut run, found).await;
    }
    report
}

/// The sources `--from` names: one, several separated by commas, or `all`.
pub fn parse_sources(names: &[String]) -> Result<Vec<Source>, String> {
    let mut sources = Vec::new();
    for name in names.iter().flat_map(|names| names.split(',')).map(str::trim) {
        match (name, Source::parse(name)) {
            ("" | "all", _) => return Ok(Source::ALL.to_vec()),
            (_, Some(source)) if !sources.contains(&source) => sources.push(source),
            (_, Some(_)) => {}
            (_, None) => {
                let known: Vec<&str> = Source::ALL.iter().map(|source| source.name()).collect();
                return Err(format!(
                    "unknown source `{name}`: expected {}, or all",
                    known.join(", ")
                ));
            }
        }
    }
    Ok(match sources.is_empty() {
        true => Source::ALL.to_vec(),
        false => sources,
    })
}

/// The kinds `--only` names; every kind when it names none.
pub fn parse_kinds(names: &[String]) -> Result<Vec<Kind>, String> {
    let mut kinds = Vec::new();
    for name in names.iter().flat_map(|names| names.split(',')).map(str::trim) {
        match Kind::parse(name) {
            _ if name.is_empty() => {}
            Some(kind) if !kinds.contains(&kind) => kinds.push(kind),
            Some(_) => {}
            None => {
                let known: Vec<&str> = Kind::ALL.iter().map(|kind| kind.name()).collect();
                return Err(format!("unknown kind `{name}`: expected {}", known.join(", ")));
            }
        }
    }
    Ok(match kinds.is_empty() {
        true => Kind::ALL.to_vec(),
        false => kinds,
    })
}

/// What a source holds, in a line: `16 models and roles, 3 keys, 240 chats`.
pub fn counts(found: &Found) -> String {
    described(|kind| found.count(kind))
}

fn described(count: impl Fn(Kind) -> usize) -> String {
    let parts: Vec<String> = Kind::ALL
        .into_iter()
        .filter_map(|kind| match count(kind) {
            0 => None,
            count => Some(kind.counted(count)),
        })
        .collect();
    match parts.is_empty() {
        true => "nothing to bring over".to_string(),
        false => parts.join(", "),
    }
}

/// `azazel migrate --fix-chats`: renames the tool calls in the sessions imported earlier, in
/// every project, to azazel's tool names, as an import does now.
pub fn fix_chats(paths: &Paths) -> u8 {
    let projects = paths.home.join("projects");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&projects)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path().join("sessions"))
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    let (mut files, mut calls, mut failed) = (0, 0, false);
    for dir in dirs.iter().filter(|dir| dir.is_dir()) {
        match chat::fix_chats(dir) {
            Ok(fixed) => {
                for one in fixed {
                    println!(
                        "fixed     {}: {} tool calls renamed (the old file is kept as {})",
                        one.path.display(),
                        one.calls,
                        one.path.with_extension(chat::BACKUP_EXTENSION).display()
                    );
                    files += 1;
                    calls += one.calls;
                }
            }
            Err(e) => {
                println!("failed    {}: {e}", dir.display());
                failed = true;
            }
        }
    }
    match files {
        0 => println!("no imported conversation calls a tool by another harness's name"),
        _ => println!("{calls} tool calls renamed in {files} imported conversations"),
    }
    match failed {
        true => EXIT_FAILED,
        false => EXIT_OK,
    }
}

/// The arguments of `azazel migrate`.
pub struct Args<'a> {
    pub from: &'a [String],
    pub only: &'a [String],
    pub dry_run: bool,
    pub overwrite: bool,
    /// The projects named; the current one when empty.
    pub projects: &'a [PathBuf],
    pub all_projects: bool,
}

/// `azazel migrate`: reads the sources, brings their data over and prints the report. The exit
/// code is 1 when something failed.
pub async fn run(args: &Args<'_>, paths: &Paths) -> u8 {
    let (sources, kinds) = match (parse_sources(args.from), parse_kinds(args.only)) {
        (Ok(sources), Ok(kinds)) => (sources, kinds),
        (Err(why), _) | (_, Err(why)) => {
            eprintln!("azazel: {why}");
            return EXIT_USAGE;
        }
    };
    let Some(env) = Env::detect() else {
        eprintln!("azazel: cannot find your home directory");
        return EXIT_FAILED;
    };
    let mut named: Vec<PathBuf> = Vec::new();
    for dir in args.projects {
        if !dir.is_dir() {
            eprintln!("azazel: {} is not a directory", dir.display());
            return EXIT_USAGE;
        }
        let dir = azazel_core::paths::canonical(dir);
        if !named.contains(&dir) {
            named.push(dir);
        }
    }
    let project = named.first().unwrap_or(&paths.project_root).clone();
    let mut found = scan(&env, &project, &sources);
    if found.is_empty() {
        let looked: Vec<String> = sources
            .iter()
            .map(|source| format!("  {}: {}", source.label(), root_of(*source, &env).display()))
            .collect();
        println!("nothing to migrate. Looked in:\n{}", looked.join("\n"));
        // Asking for one source by name and not finding it is a failure; finding none of all is not.
        return match args.from.is_empty() {
            true => EXIT_OK,
            false => EXIT_FAILED,
        };
    }
    let here = Project::read(&env, &project, &found);
    // The projects brought over besides `here`, and the ones only named to the user.
    let (mut others, mut left) = (Vec::new(), Vec::new());
    if args.all_projects || named.is_empty() {
        let mut known = known_projects(&env, paths, &found);
        known.retain(|other| other.dir != here.dir);
        match args.all_projects {
            true => others = known,
            false => left = known,
        }
    } else {
        others = named[1..]
            .iter()
            .map(|dir| Project::read(&env, dir, &found))
            .collect();
    }
    choose(&mut found, &here, true, &others.iter().collect::<Vec<_>>());
    let chatty = std::io::stderr().is_terminal();
    for found in &found {
        eprintln!("{}: {}", found.source.label(), counts(found));
    }
    let mut options = Options::new(kinds, args.dry_run, args.overwrite);
    if chatty {
        options.progress = Arc::new(|what| eprintln!("{what}"));
    }
    let report = migrate(paths, &found, &options).await;
    println!("{}", report.render());
    left.retain(|other| other.has(&options.kinds));
    if !left.is_empty() {
        println!("\nother projects have things of their own, which are not brought over:");
        for other in &left {
            println!("  {}: {}", other.dir.display(), other.counts(&options.kinds));
        }
        println!(
            "name the ones to include with --project <DIR> (once for each, this one too), or take them all with \
             --all-projects"
        );
    }
    match report.count(Status::Failed) {
        0 => EXIT_OK,
        _ => EXIT_FAILED,
    }
}
