//! Helpers shared by the file tools.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use azazel_agent::{ToolCtx, ToolOutput};
use azazel_core::SessionStore;
use azazel_core::scheme::{LOCAL, local_dir, local_path, split_url};
use serde::de::DeserializeOwned;
use serde_json::Value;
use similar::TextDiff;

/// A service that names one folder (canonical) the search and listing tools leave out of what
/// they walk: the connector sets it to the PC's azazel home, which can lie inside a shared folder.
pub struct Hidden(pub PathBuf);

/// Typed tool arguments, or the error result to hand back to the model.
pub fn parse_input<T: DeserializeOwned>(input: Value) -> Result<T, ToolOutput> {
    serde_json::from_value(input).map_err(|e| ToolOutput::error(format!("invalid arguments: {e}")))
}

/// The bytes at `url`, for a program that is installed from a release.
pub async fn download(url: &str) -> Result<Vec<u8>, String> {
    let response = azazel_ai::tls::client()
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|e| format!("could not download {url}: {e}"))?;
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("could not download {url}: {e}"))?;
    Ok(bytes.to_vec())
}

/// Writes `program` as the executable `name` (with the platform's suffix) into `dir` and returns
/// its path. It is written beside the target and moved, so that a download cut short leaves no
/// half program behind.
pub fn install_program(program: &[u8], dir: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let target = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let partial = dir.join(format!("{name}.partial"));
    std::fs::write(&partial, program).map_err(|e| format!("could not write {}: {e}", partial.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("could not make {} executable: {e}", partial.display()))?;
    }
    std::fs::rename(&partial, &target).map_err(|e| format!("could not move {name} into place: {e}"))?;
    Ok(target)
}

/// `path` as the model wrote it, made absolute against `cwd`: `~/` expands to the home directory
/// and `.`/`..` components are folded without touching the filesystem.
pub fn resolve_path(cwd: &Path, path: &str) -> PathBuf {
    let path = path.trim();
    let expanded = azazel_core::paths::expand_home(path, std::env::home_dir().as_deref())
        .unwrap_or_else(|| PathBuf::from(path));
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The file a file tool's `path` names: a path made absolute against the agent's directory (see
/// [`resolve_path`]), or for `local://<name>` that file in the session's scratch directory. An
/// address of any other scheme is refused, naming `tool`.
pub fn resolve_target(ctx: &ToolCtx, path: &str, tool: &str) -> Result<PathBuf, String> {
    match split_url(path.trim()) {
        Some((LOCAL, rest)) => local_path(&local_dir(&ctx.services)?, rest),
        Some((scheme, _)) => Err(format!(
            "{tool} does not take {scheme}:// addresses; only local:// and file paths"
        )),
        None => Ok(resolve_path(&ctx.cwd, path)),
    }
}

/// `path` as a result shows it: `local://<name>` for a file in the session's scratch directory,
/// otherwise as [`display_path`] shows it against the agent's directory.
pub fn shown_path(ctx: &ToolCtx, path: &Path) -> String {
    if let Some(session) = ctx.services.get::<SessionStore>()
        && let Ok(name) = path.strip_prefix(session.local_dir())
    {
        return format!("{LOCAL}://{}", name.to_string_lossy().replace('\\', "/"));
    }
    display_path(&ctx.cwd, path)
}

/// How a tool that lists files shows them: relative to a directory, after a prefix (`local://`
/// for the session's scratch directory).
pub struct Shown {
    root: PathBuf,
    prefix: &'static str,
}

impl Shown {
    pub fn relative_to(root: &Path) -> Self {
        Shown {
            root: root.to_path_buf(),
            prefix: "",
        }
    }

    pub fn show(&self, path: &Path) -> String {
        format!("{}{}", self.prefix, display_path(&self.root, path))
    }
}

/// Where a search tool starts, `path` or the agent's directory, and how it shows what it finds:
/// relative to the agent's directory, or as `local://<name>` in the session's scratch directory.
pub fn search_base(ctx: &ToolCtx, path: Option<&str>, tool: &str) -> Result<(PathBuf, Shown), String> {
    let Some(path) = path else {
        return Ok((ctx.cwd.clone(), Shown::relative_to(&ctx.cwd)));
    };
    match split_url(path.trim()) {
        Some((LOCAL, rest)) => {
            let dir = local_dir(&ctx.services)?;
            let base = local_path(&dir, rest)?;
            let shown = Shown {
                root: dir,
                prefix: "local://",
            };
            Ok((base, shown))
        }
        Some((scheme, _)) => Err(format!(
            "{tool} does not take {scheme}:// addresses; only local:// and file paths"
        )),
        None => Ok((resolve_path(&ctx.cwd, path), Shown::relative_to(&ctx.cwd))),
    }
}

/// `path` relative to `base` with forward slashes, or absolute when it is outside `base`.
pub fn display_path(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Writes through a temporary file in the same directory and renames it into place, keeping the
/// permissions of the file being replaced. A link stays a link and the file it leads to is
/// written; a link that leads to no file is an error.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(path, bytes, false)
}

/// [`write_atomic`] for a file that holds a secret: on Unix the temporary file is created
/// readable by its owner only, so the content is never visible to others, not even briefly. On
/// Windows the file has the permissions of its folder.
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(path, bytes, true)
}

fn write_atomic_with(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    // A secret never goes where a link points: the private form replaces the link.
    let target;
    let path = if !private && path.is_symlink() {
        // A dangling link is refused: the permission check could not see where it leads.
        target = azazel_core::paths::resolve(path)
            .and_then(|real| std::fs::metadata(&real).map(|_| real))
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!(
                        "{} is a link that cannot be followed ({e}); write the file it should name instead",
                        path.display()
                    ),
                )
            })?;
        &target
    } else {
        path
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A `:` in the name is an alternate data stream on Windows: the temporary file would be a
    // stream of a new empty file, which a failed write leaves behind.
    if cfg!(windows) && name.contains(':') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name}: a file name cannot contain `:`"),
        ));
    }
    // A private file keeps one name, so that the next write removes what a crash left of a
    // secret. Others take a name of their own, so that two writes of one file do not meet.
    let tmp = if private {
        path.with_file_name(format!(".{name}.azazel-tmp"))
    } else {
        static WRITES: AtomicU64 = AtomicU64::new(0);
        let n = WRITES.fetch_add(1, Ordering::Relaxed);
        sweep(path, &name);
        path.with_file_name(format!(".{name}.{}-{n}.azazel-tmp", std::process::id()))
    };
    replace(&tmp, path, bytes, private)
}

/// Removes what a crash left of earlier writes of `path`: the temporary files of processes that
/// are gone.
fn sweep(path: &Path, name: &str) {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    let prefix = format!(".{name}.");
    for entry in std::fs::read_dir(dir.unwrap_or(Path::new(".")))
        .into_iter()
        .flatten()
        .flatten()
    {
        let pid = entry.file_name().to_str().and_then(|file| {
            let (pid, n) = file
                .strip_prefix(&prefix)?
                .strip_suffix(".azazel-tmp")?
                .split_once('-')?;
            n.parse::<u64>().ok()?;
            pid.parse::<u32>().ok()
        });
        if pid.is_some_and(|pid| !azazel_core::process::pid_alive(pid)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Writes `bytes` to the new file `tmp` and renames it over `path`.
fn replace(tmp: &Path, path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let written = (|| {
        if private {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            // Never through a link somebody left under this name.
            let _ = std::fs::remove_file(tmp);
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(tmp)?;
            file.write_all(bytes)?;
            // On disk before it takes the old file's place.
            file.sync_all()?;
        } else {
            use std::io::Write;
            // Never through a link somebody left under this name.
            let _ = std::fs::remove_file(tmp);
            let mut file = std::fs::File::create_new(tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            if let Ok(meta) = std::fs::metadata(path) {
                let _ = std::fs::set_permissions(tmp, meta.permissions());
            }
        }
        std::fs::rename(tmp, path)
    })();
    // Whatever failed, no temporary file stays in the folder.
    written.inspect_err(|_| {
        let _ = std::fs::remove_file(tmp);
    })
}

/// Unified diff with three lines of context.
pub fn unified_diff(old: &str, new: &str, path: &str) -> String {
    TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{path}"), &format!("b/{path}"))
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_never_wider_than_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.json");
        write_atomic_private(&file, b"{}").unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_write_through_a_link_changes_its_target_and_keeps_the_link() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at("real"), "old").unwrap();
        symlink("real", at("link")).unwrap();
        write_atomic(&at("link"), b"new").unwrap();
        assert!(at("link").is_symlink());
        assert_eq!(std::fs::read_to_string(at("real")).unwrap(), "new");

        symlink("nothing", at("dangling")).unwrap();
        symlink("loop", at("loop")).unwrap();
        for name in ["dangling", "loop"] {
            let error = write_atomic(&at(name), b"x").unwrap_err().to_string();
            assert!(error.contains("cannot be followed"), "{error}");
        }
        assert!(!at("nothing").exists());

        // The private form replaces the link and leaves its target alone.
        write_atomic_private(&at("link"), b"secret").unwrap();
        assert!(!at("link").is_symlink());
        assert_eq!(std::fs::read_to_string(at("real")).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_left_under_the_temporary_name_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, "mine").unwrap();
        // The name is handed in, as the other form's cannot be foreseen.
        let (tmp, file) = (dir.path().join(".a.azazel-tmp"), dir.path().join("a"));
        for private in [false, true] {
            std::os::unix::fs::symlink(&outside, &tmp).unwrap();
            replace(&tmp, &file, b"theirs", private).unwrap();
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), "mine");
            assert!(!file.is_symlink());
        }
    }

    #[test]
    fn a_write_removes_what_a_process_that_is_gone_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        // No process has this pid; this one is running.
        let gone = dir.path().join(".a.999999999-0.azazel-tmp");
        let ours = dir
            .path()
            .join(format!(".a.{}-999999.azazel-tmp", std::process::id()));
        let other = dir.path().join(".b.999999999-0.azazel-tmp");
        for file in [&gone, &ours, &other] {
            std::fs::write(file, "left").unwrap();
        }
        write_atomic(&dir.path().join("a"), b"new").unwrap();
        assert!(!gone.exists());
        assert!(ours.exists() && other.exists());
    }

    #[test]
    fn resolve_path_joins_and_folds_dots() {
        let cwd = if cfg!(windows) {
            Path::new("C:\\work\\proj")
        } else {
            Path::new("/work/proj")
        };
        let expect = |parts: &[&str]| {
            parts
                .iter()
                .fold(cwd.parent().unwrap().to_path_buf(), |p, part| p.join(part))
        };
        assert_eq!(resolve_path(cwd, "src/./a.rs"), expect(&["proj", "src", "a.rs"]));
        assert_eq!(resolve_path(cwd, "../other/b.rs"), expect(&["other", "b.rs"]));
        assert_eq!(
            resolve_path(cwd, " src/x/../y.rs "),
            expect(&["proj", "src", "y.rs"])
        );
        let absolute = cwd.join("z.txt");
        assert_eq!(
            resolve_path(Path::new("elsewhere"), &absolute.to_string_lossy()),
            absolute
        );
    }
}

#[cfg(all(test, windows))]
mod ads_tests {
    use super::*;

    #[test]
    fn a_write_to_a_stream_name_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        assert!(write_atomic(&dir.path().join("ads.txt:hid2"), b"x").is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
