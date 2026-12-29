//! Moving over from another harness: `azazel convert`, and what the first-time question of the
//! interactive UI needs to know. The copying itself is [`crate::migrate`].

use std::io::IsTerminal;
use std::path::PathBuf;

use azazel_core::{Paths, SessionStore};

use crate::cli::Cli;
use crate::migrate::{self, Env, Found, Kind, Source};

/// How the start of the built-in `convert` skill is shown.
pub(crate) const COMMAND: &str = "/skill:convert";

/// Turns `azazel convert` into the interactive UI on a new session in the scratch directory.
pub(crate) fn prepare(cli: &mut Cli) -> Result<(), String> {
    if cli.print || cli.ssh.is_some() || !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
    {
        return Err(
            "convert opens the interactive UI, which needs a terminal; run `azazel migrate \
                    --dry-run` to see what `azazel migrate` would bring over"
                .to_string(),
        );
    }
    let paths = crate::app::discover_paths(cli).map_err(|e| format!("{e:#}"))?;
    let home = cli
        .home
        .clone()
        .or_else(|| std::env::var_os("AZAZEL_HOME").map(PathBuf::from));
    let relative = home.is_some_and(|home| home.is_relative());
    let dir = paths.convert_dir();
    // Its own `.azazel/` makes it a project of its own, also when the home is inside a
    // repository. The process moves there so that `/restart` starts there too.
    std::fs::create_dir_all(dir.join(".azazel"))
        .and_then(|()| std::env::set_current_dir(&dir))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    crate::restart::moved(relative.then(|| paths.home.clone()));
    mark_asked(&paths);
    cli.command = None;
    cli.cwd = Some(dir);
    cli.home = Some(paths.home);
    cli.new = true;
    cli.resume_latest = false;
    cli.continue_run = false;
    cli.session = None;
    cli.fork = None;
    cli.worktree = None;
    Ok(())
}

/// Where it is kept that the first-time question needs no asking any more.
fn marker(paths: &Paths) -> PathBuf {
    paths.cache_dir().join("convert_asked")
}

/// The question was asked, or its answer is known already (something was imported).
pub(crate) fn mark_asked(paths: &Paths) {
    let _ = std::fs::create_dir_all(paths.cache_dir());
    let _ = std::fs::write(marker(paths), "");
}

/// Whether the home holds a conversation. A session nothing was said in yet is not listed.
fn has_sessions(paths: &Paths) -> bool {
    std::fs::read_dir(paths.home.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|project| !SessionStore::list(&project.path().join("sessions")).is_empty())
}

/// What the first-time question names, such as `Claude Code (2 chats) and pi (1 skill)`: `None`
/// when it was asked before, the home has been used, or no harness holds anything. Reads files,
/// so it runs off the UI thread.
pub(crate) fn offer(paths: &Paths) -> Option<String> {
    if marker(paths).exists() {
        return None;
    }
    if has_sessions(paths) {
        mark_asked(paths);
        return None;
    }
    let found = migrate::scan(&Env::detect()?, &paths.project_root, &Source::ALL);
    named(&found)
}

fn named(found: &[Found]) -> Option<String> {
    let mut named: Vec<String> = found
        .iter()
        .filter(|found| Kind::ALL.iter().any(|kind| found.count(*kind) > 0))
        .map(|found| format!("{} ({})", found.source.label(), migrate::counts(found)))
        .collect();
    let last = named.pop()?;
    Some(match named.is_empty() {
        true => last,
        false => format!("{} and {last}", named.join(", ")),
    })
}
