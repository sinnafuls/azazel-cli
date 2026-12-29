//! Moving over from another harness: `azazel convert`, and what the first-time question of the
//! interactive UI needs to know. The copying itself is [`crate::migrate`].

use std::ffi::{OsStr, OsString};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use azazel_core::{Paths, SessionStore};

use crate::cli::Cli;
use crate::migrate::{self, Env, Found, Kind, Source};

/// What starts the built-in `convert` skill, as the user would type it.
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
    let dir = paths.convert_dir();
    // Its own `.azazel/` makes it a project of its own, also when the home is inside a
    // repository. The process moves there so that `/restart` starts there too.
    std::fs::create_dir_all(dir.join(".azazel"))
        .and_then(|()| std::env::set_current_dir(&dir))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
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

/// The `PATH` that lets the agent's shell run this azazel as `azazel`, when the one there now
/// does not: azazel may have been started by its full path, or another copy comes first.
pub(crate) fn path_with_self() -> Option<(String, String)> {
    let binary = std::env::current_exe().ok()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = which::which_in("azazel", Some(&path), ".").ok();
    let path = extended_path(&binary, found.as_deref(), &path)?;
    Some(("PATH".to_string(), path.into_string().ok()?))
}

fn extended_path(binary: &Path, found: Option<&Path>, path: &OsStr) -> Option<OsString> {
    // A binary under another name would not be found in its directory either.
    if binary.file_stem() != Some(OsStr::new("azazel")) {
        return None;
    }
    let same = |other: &Path| azazel_core::paths::canonical(other) == azazel_core::paths::canonical(binary);
    if found.is_some_and(same) {
        return None;
    }
    let dirs = std::iter::once(binary.parent()?.to_path_buf()).chain(std::env::split_paths(path));
    std::env::join_paths(dirs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_running_binary_goes_on_path_only_when_path_does_not_find_it() {
        let binary = Path::new("/opt/az/azazel");
        let path = std::env::join_paths([Path::new("/usr/bin")]).unwrap();
        let extended = extended_path(binary, None, &path).unwrap();
        assert_eq!(
            std::env::split_paths(&extended).collect::<Vec<_>>(),
            [PathBuf::from("/opt/az"), PathBuf::from("/usr/bin")]
        );
        assert_eq!(extended_path(binary, Some(binary), &path), None);
        assert!(extended_path(binary, Some(Path::new("/usr/bin/azazel")), &path).is_some());
        assert_eq!(extended_path(Path::new("/tmp/it-abc123"), None, &path), None);
    }
}
