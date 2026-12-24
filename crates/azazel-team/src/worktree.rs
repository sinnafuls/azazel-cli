//! Git worktrees for isolated sub-agents: each agent works on its own branch in its own directory, and
//! what it changed comes back to the main tree as a patch.
//!
//! Everything here runs against the user's repository, index and git configuration. Nothing is ever
//! committed, stashed, checked out or hard-reset in the main tree. Calls to [`apply`] for one repository
//! must not overlap, because each compares the index before and after its own `git apply`.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use azazel_core::process::helper_command;
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

pub const NOT_A_REPOSITORY: &str = "isolation: worktree requires a git repository";
/// Prefixed to an isolated agent's report when the main tree had uncommitted changes.
pub const DIRTY_NOTE: &str = "worktree started from HEAD; uncommitted changes were not visible";

const NO_COMMITS: &str = "isolation: worktree requires a repository with at least one commit";

/// Paths staged in the index, NUL-terminated.
const STAGED_PATHS: [&str; 5] = ["diff", "--cached", "--name-only", "--no-renames", "-z"];
/// Paths with unresolved merge conflicts, NUL-terminated.
const UNMERGED_PATHS: [&str; 4] = ["diff", "--name-only", "--diff-filter=U", "-z"];

/// Git options of the calls made inside [`hookless`]: no hook and no file-system monitor of the
/// repository runs, and long paths work on Windows.
const QUIET_GIT: [&str; 14] = [
    "-c",
    if cfg!(windows) {
        "core.hooksPath=NUL"
    } else {
        "core.hooksPath=/dev/null"
    },
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.longpaths=true",
    "-c",
    "rerere.enabled=false",
    "-c",
    "submodule.recurse=false",
    // Nothing is left running after a call: the job of a killable one takes it along.
    "-c",
    "maintenance.auto=false",
    "-c",
    "gc.auto=0",
];

/// Longest a swarm's git call may take, so that a filter or merge driver that hangs cannot hold the
/// run for good.
const GIT_TIMEOUT: Duration = Duration::from_secs(600);

tokio::task_local! {
    /// Set inside [`hookless`] and [`hookless_to_end`]; the time each git call may take.
    static HOOKLESS: Option<Duration>;
}

/// Runs `work` with every git call this module makes for it given [`QUIET_GIT`]: for what the
/// harness does on its own behalf, such as a swarm's integration. A call is stopped, with every
/// process it started, when its future is dropped or it takes longer than [`GIT_TIMEOUT`].
pub(crate) async fn hookless<F: Future>(work: F) -> F::Output {
    HOOKLESS.scope(Some(GIT_TIMEOUT), work).await
}

/// [`hookless`] for calls that must not be stopped half way: they write the user's files, or refs and
/// worktree records whose lock files nothing would clear.
pub(crate) async fn hookless_to_end<F: Future>(work: F) -> F::Output {
    HOOKLESS.scope(None, work).await
}

/// Most path bytes handed to one `git reset`, far below the Windows command-line limit of 32767 characters.
pub(crate) const RESET_BATCH_BYTES: usize = 16_000;
/// What one path costs on a command line besides its own bytes: the separator and a pair of quotes.
const ARGUMENT_OVERHEAD: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    /// The commit the worktree was created at.
    pub base: String,
    /// The main tree had uncommitted changes when the worktree was created.
    pub started_dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    /// `git diff --cached --binary HEAD` of the worktree.
    pub patch: Vec<u8>,
    /// `git diff --cached --stat HEAD`, trimmed.
    pub diffstat: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApplyError {
    /// The patch was applied with conflicts in these paths (relative to the project root, `/` separators).
    #[error("conflicts in: {}", .0.join(", "))]
    Conflicts(Vec<String>),
    /// Nothing was applied; the text is git's explanation.
    #[error("{0}")]
    Failed(String),
}

/// Whether two paths name the same place, tolerating the `/` git prints on Windows.
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canonical(a) == canonical(b)
}

/// Runs git in `dir` with the user's configuration and returns whatever it exited with. Variables that
/// would point git at another repository or index are dropped, so `dir` alone decides what is touched.
pub(crate) async fn run<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<Output, String> {
    run_env(dir, args, &[]).await
}

/// [`run`] with `env` set for the call, after the variables that are dropped.
pub(crate) async fn run_env<S: AsRef<OsStr>>(
    dir: &Path,
    args: &[S],
    env: &[(&str, &OsStr)],
) -> Result<Output, String> {
    run_locking(dir, args, env, None).await
}

/// [`run_env`] for a call that holds the lock file `lock`. A call that can be stopped refuses to run
/// while the file is there, and removes the one it leaves when it is stopped.
async fn run_locking<S: AsRef<OsStr>>(
    dir: &Path,
    args: &[S],
    env: &[(&str, &OsStr)],
    lock: Option<&Path>,
) -> Result<Output, String> {
    let swarm = HOOKLESS.try_with(|limit| *limit).ok();
    let quiet: &[&str] = if swarm.is_some() { &QUIET_GIT } else { &[] };
    let configure = |command: &mut Command| {
        command
            .arg("-C")
            .arg(dir)
            .args(quiet)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_PREFIX")
            .env_remove(azazel_core::process::MACHINE_SECRET_ENV)
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    };
    let output = match swarm.flatten() {
        None => {
            let mut command = Command::new("git");
            configure(&mut command);
            command.output().await
        }
        Some(limit) => {
            let command = helper_command("git", configure);
            let stopped = || format!("git took longer than {} s and was stopped", limit.as_secs());
            match lock {
                None => tokio::time::timeout(limit, tree_output(command))
                    .await
                    .map_err(|_| stopped())?,
                Some(lock) => {
                    // Whoever made it may still be at work, a worker's own git say.
                    if std::fs::symlink_metadata(lock).is_ok() {
                        return Err(format!(
                            "{} exists: another git works in that worktree, or one was cut off; remove \
                             the file once none does",
                            lock.display()
                        ));
                    }
                    locking_output(command, limit, lock.to_path_buf())
                        .await?
                        .ok_or_else(stopped)?
                }
            }
        }
    };
    output.map_err(|e| format!("could not run git: {e}"))
}

/// A process tree, killed when dropped before it ended.
struct Tree {
    child: Box<dyn ChildWrapper>,
    ended: bool,
}

impl Drop for Tree {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.child.start_kill();
        }
    }
}

impl Tree {
    fn spawn(command: &mut CommandWrap) -> std::io::Result<Self> {
        Ok(Tree {
            child: command.spawn()?,
            ended: false,
        })
    }
}

async fn read_all(pipe: Option<impl AsyncRead + Unpin>) -> std::io::Result<Vec<u8>> {
    let mut read = Vec::new();
    if let Some(mut pipe) = pipe {
        pipe.read_to_end(&mut read).await?;
    }
    Ok(read)
}

/// Runs a [`helper_command`] to its end. Dropped before that, it takes the whole process tree with
/// it: `helper_output` kills only the direct child on Unix, and `git` leaves filters and merge
/// drivers holding its locks.
async fn tree_output(mut command: CommandWrap) -> std::io::Result<Output> {
    let mut tree = Tree::spawn(&mut command)?;
    let stdout = tree.child.stdout().take();
    let stderr = tree.child.stderr().take();
    let (status, stdout, stderr) = tokio::try_join!(
        async { tree.child.wait().await },
        read_all(stdout),
        read_all(stderr)
    )?;
    tree.ended = true;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// How long a killed tree may take to be gone before its lock is left where it is.
const DEATH_TIMEOUT: Duration = Duration::from_secs(30);

/// [`tree_output`] for a call that holds `lock`, which was not there before it. `None` when the call
/// took longer than `limit`. Stopped by that, or by dropping this future, the tree is killed and,
/// once no process of it is left, `lock` is removed. The call has a task of its own for that: a
/// dropped future cannot wait.
async fn locking_output(
    mut command: CommandWrap,
    limit: Duration,
    lock: PathBuf,
) -> Result<Option<std::io::Result<Output>>, String> {
    let (mut report, reported) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut tree = match Tree::spawn(&mut command) {
            Ok(tree) => tree,
            Err(e) => {
                let _ = report.send(Some(Err(e)));
                return;
            }
        };
        let stdout = tree.child.stdout().take();
        let stderr = tree.child.stderr().take();
        // The git that holds the lock holds these pipes too, also when the child is a wrapper that
        // started it: their end means it is gone.
        let mut pipes = std::pin::pin!(async { tokio::try_join!(read_all(stdout), read_all(stderr)) });
        let mut read = None;
        let ended = tokio::select! {
            status = async {
                read = Some((&mut pipes).await);
                tree.child.wait().await
            } => Some(status),
            () = tokio::time::sleep(limit) => None,
            () = report.closed() => None,
        };
        let Some(status) = ended else {
            let _ = tree.child.start_kill();
            let gone = async {
                if read.is_none() {
                    pipes.await?;
                }
                tree.child.wait().await
            };
            if matches!(tokio::time::timeout(DEATH_TIMEOUT, gone).await, Ok(Ok(_))) {
                tree.ended = true;
                let _ = std::fs::remove_file(&lock);
            }
            let _ = report.send(None);
            return;
        };
        tree.ended = true;
        let output = status.and_then(|status| {
            let (stdout, stderr) = read.unwrap_or_else(|| Ok(Default::default()))?;
            Ok(Output {
                status,
                stdout,
                stderr,
            })
        });
        let _ = report.send(Some(output));
    });
    reported.await.map_err(|e| format!("could not run git: {e}"))
}

/// Runs git in `dir` and returns its stdout; a non-zero exit is an error carrying git's stderr.
pub(crate) async fn git<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<Vec<u8>, String> {
    let output = run(dir, args).await?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failure(args, &output))
    }
}

/// Git's own explanation of a failed command, or the command and its exit status when git gave none.
pub(crate) fn failure<S: AsRef<OsStr>>(args: &[S], output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_string();
    }
    let command: Vec<_> = args.iter().map(|arg| OsStr::new(arg).to_string_lossy()).collect();
    format!("git {} failed ({})", command.join(" "), output.status)
}

/// A path as git printed it, in the form a process argument takes.
#[cfg(unix)]
pub(crate) fn os_string(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(bytes).to_os_string()
}

/// A path as git printed it, in the form a process argument takes.
#[cfg(not(unix))]
pub(crate) fn os_string(bytes: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(bytes).into_owned())
}

/// The entries of NUL-terminated (`-z`) git output, sorted.
pub(crate) fn nul_terminated(output: &[u8]) -> BTreeSet<&[u8]> {
    output
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// Accepts only names that are safe both as one component of a branch name and as a directory name.
pub(crate) fn checked_name<'a>(what: &str, name: &'a str) -> Result<&'a str, String> {
    let safe = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    if !name.is_empty() && name.bytes().all(safe) {
        Ok(name)
    } else {
        Err(format!(
            "invalid {what} {name:?}: only letters, digits, `_` and `-` are allowed"
        ))
    }
}

/// The top level of the work tree containing `dir`, and where `dir` lies inside it in git's notation:
/// empty at the top level, otherwise `/`-separated with a trailing `/`.
pub(crate) async fn top_level(dir: &Path) -> Result<(PathBuf, String), String> {
    let output = git(dir, &["rev-parse", "--show-toplevel", "--show-prefix"]).await?;
    let mut lines = output.split(|&byte| byte == b'\n');
    let top = lines.next().unwrap_or_default();
    let prefix = lines.next().unwrap_or_default();
    if top.is_empty() {
        return Err(format!("{} is not inside a git work tree", dir.display()));
    }
    Ok((
        PathBuf::from(os_string(top)),
        String::from_utf8_lossy(prefix).into_owned(),
    ))
}

/// Rewrites `path`, relative to the top level of a work tree, as relative to the directory `prefix` inside
/// that tree (`prefix` in the notation of [`top_level`]).
pub(crate) fn relative_to_prefix(prefix: &str, path: &str) -> String {
    let base: Vec<&str> = prefix.split('/').filter(|part| !part.is_empty()).collect();
    let parts: Vec<&str> = path.split('/').collect();
    let shared = base.iter().zip(&parts).take_while(|(a, b)| a == b).count();
    let mut relative = vec![".."; base.len() - shared];
    relative.extend_from_slice(&parts[shared..]);
    relative.join("/")
}

/// The arguments of a `git diff` of the index against commit `base` whose output `git apply` accepts
/// whatever the user's diff configuration says; `format` selects what is printed.
fn diff_against<'a>(format: &'a str, base: &'a str) -> [&'a str; 12] {
    [
        "-c",
        "core.quotePath=false",
        "diff",
        "--cached",
        format,
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        base,
    ]
}

/// Splits `paths` into runs that each cost at most `limit` bytes on a command line; a path costing more
/// than that gets a run of its own.
pub(crate) fn batches<'a>(paths: &BTreeSet<&'a [u8]>, limit: usize) -> Vec<Vec<&'a [u8]>> {
    let mut all: Vec<Vec<&'a [u8]>> = Vec::new();
    let mut used = 0;
    for &path in paths {
        let cost = path.len() + ARGUMENT_OVERHEAD;
        match all.last_mut() {
            Some(batch) if used + cost <= limit => {
                batch.push(path);
                used += cost;
            }
            _ => {
                all.push(vec![path]);
                used = cost;
            }
        }
    }
    all
}

/// Puts the index entries of `paths` back to what HEAD holds, leaving the files themselves alone.
pub(crate) async fn unstage(top: &Path, paths: &BTreeSet<&[u8]>) -> Result<(), String> {
    for batch in batches(paths, RESET_BATCH_BYTES) {
        let mut args = Vec::from(["--literal-pathspecs", "reset", "-q", "--"].map(OsString::from));
        args.extend(batch.into_iter().map(os_string));
        git(top, args.as_slice()).await?;
    }
    Ok(())
}

/// `git worktree add <worktrees_dir>/<id> -b azazel/<session_short>/<id> HEAD`.
/// Fails with [`NOT_A_REPOSITORY`] when `project_root` is not inside a git work tree, and with a
/// readable message when the repository has no commit yet or the worktree/branch already exists.
pub async fn create(
    project_root: &Path,
    worktrees_dir: &Path,
    session_short: &str,
    id: &str,
) -> Result<Worktree, String> {
    create_at(project_root, worktrees_dir, session_short, id, None).await
}

/// [`create`] starting at the commit `base` names instead of `HEAD`.
pub async fn create_at(
    project_root: &Path,
    worktrees_dir: &Path,
    session_short: &str,
    id: &str,
    base: Option<&str>,
) -> Result<Worktree, String> {
    create_with(project_root, worktrees_dir, session_short, id, base, true).await
}

/// [`create_at`], or without `checkout` the worktree with an empty directory, for the caller to fill
/// with `reset --hard`. That split keeps the bookkeeping, which must run to its end, apart from the
/// checkout, which runs filters and has to be stoppable. It is made inside [`hookless`], and a failed
/// one leaves neither directory nor branch.
pub(crate) async fn create_with(
    project_root: &Path,
    worktrees_dir: &Path,
    session_short: &str,
    id: &str,
    base: Option<&str>,
    checkout: bool,
) -> Result<Worktree, String> {
    let session_short = checked_name("session id", session_short)?;
    let id = checked_name("agent id", id)?;

    let inside = run(project_root, &["rev-parse", "--is-inside-work-tree"]).await?;
    if !inside.status.success() || inside.stdout.trim_ascii() != b"true" {
        let reason = String::from_utf8_lossy(&inside.stderr).trim().to_string();
        tracing::debug!(project = %project_root.display(), %reason, "not inside a git work tree");
        return Err(NOT_A_REPOSITORY.to_string());
    }
    let head = run(project_root, &["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
    if !head.status.success() {
        return Err(NO_COMMITS.to_string());
    }

    let path = std::path::absolute(worktrees_dir.join(id))
        .map_err(|e| format!("{}: {e}", worktrees_dir.display()))?;
    if tokio::fs::try_exists(&path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?
    {
        return Err(format!("worktree {} already exists", path.display()));
    }
    let branch = format!("azazel/{session_short}/{id}");
    let reference = format!("refs/heads/{branch}");
    let existing = run(
        project_root,
        &["show-ref", "--verify", "--quiet", reference.as_str()],
    )
    .await?;
    if existing.status.success() {
        return Err(format!("branch {branch} already exists"));
    }

    // The whole repository counts, wherever the project root lies in it; `.azazel/` holds the worktrees.
    let status = [
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--",
        ":/",
        ":(exclude).azazel",
    ];
    let started_dirty = !git(project_root, &status).await?.is_empty();

    let start = match base {
        None => String::from_utf8_lossy(&head.stdout).trim().to_string(),
        Some(base) => {
            let commit = format!("{base}^{{commit}}");
            let found = git(
                project_root,
                &["rev-parse", "--verify", "--end-of-options", &commit],
            )
            .await?;
            String::from_utf8_lossy(&found).trim().to_string()
        }
    };
    let mut add = vec![
        OsStr::new("worktree"),
        OsStr::new("add"),
        path.as_os_str(),
        OsStr::new("-b"),
        OsStr::new(&branch),
        OsStr::new(if base.is_some() { start.as_str() } else { "HEAD" }),
    ];
    let added = if checkout {
        git(project_root, &add).await
    } else {
        add.insert(2, OsStr::new("--no-checkout"));
        hookless_to_end(git(project_root, &add)).await
    };
    let worktree = Worktree {
        path: path.clone(),
        branch,
        base: start,
        started_dirty,
    };
    if let Err(why) = added {
        // Neither was there before, so what is there now is the failed call's.
        if !checkout && let Err(e) = hookless_to_end(remove(project_root, &worktree, true)).await {
            tracing::warn!("could not clean up after a failed worktree: {e}");
        }
        return Err(format!("could not create worktree: {why}"));
    }
    Ok(worktree)
}

/// Stages everything in the worktree (`git -C <wt> add -A`) and returns what changed since the commit
/// it started from, including anything committed there meanwhile; `None` when nothing did. Fails
/// without staging anything when the directory is no longer the top of its own work tree, where git
/// would act on the enclosing main repository instead.
pub async fn changes(worktree: &Worktree) -> Result<Option<Changes>, String> {
    changes_locking(worktree, None).await
}

/// [`changes`] with `lock`, the index lock of the worktree, looked after as [`run_locking`] does.
pub(crate) async fn changes_locking(
    worktree: &Worktree,
    lock: Option<&Path>,
) -> Result<Option<Changes>, String> {
    let dir = worktree.path.as_path();
    let position = git(dir, &["rev-parse", "--show-prefix"]).await?;
    if !position.trim_ascii().is_empty() {
        return Err(format!("{} is no longer a git worktree", dir.display()));
    }
    let add = ["add", "-A"];
    let added = run_locking(dir, &add, &[], lock).await?;
    if !added.status.success() {
        return Err(failure(&add, &added));
    }
    let patch = git(dir, &diff_against("--binary", &worktree.base)).await?;
    if patch.is_empty() {
        return Ok(None);
    }
    let diffstat = git(dir, &diff_against("--stat", &worktree.base)).await?;
    Ok(Some(Changes {
        patch,
        diffstat: String::from_utf8_lossy(&diffstat).trim().to_string(),
    }))
}

/// What an agent has done in its worktree so far, read without touching its index:
/// `git status --short` and `git log --oneline <base>..HEAD`.
pub async fn progress(worktree: &Worktree) -> Result<crate::status::WorktreeProgress, String> {
    let dir = worktree.path.as_path();
    let lines = |bytes: Vec<u8>| -> Vec<String> {
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_string)
            .collect()
    };
    let changed = git(dir, &["status", "--short", "--untracked-files=all"]).await?;
    let range = format!("{}..HEAD", worktree.base);
    let commits = git(dir, &["log", "--oneline", range.as_str()]).await?;
    Ok(crate::status::WorktreeProgress {
        path: worktree.path.clone(),
        changed: lines(changed),
        commits: lines(commits),
    })
}

/// Applies `patch` (a file written from [`Changes::patch`]) to the main tree with `git apply --3way`.
/// On success the changes are left as ordinary unstaged modifications (new files untracked), except
/// for paths the user already had staged before the call, which are left staged; nothing else in the
/// user's index is touched. On conflict the conflict markers are left in the files for the caller to
/// resolve and the index is put back the same way, so a conflicted path the user had not staged shows
/// as an ordinary modification. A patch that cannot be applied at all changes nothing.
pub async fn apply(project_root: &Path, patch: &Path) -> Result<(), ApplyError> {
    let patch =
        std::path::absolute(patch).map_err(|e| ApplyError::Failed(format!("{}: {e}", patch.display())))?;
    // A patch names paths from the top of the repository, and git skips those outside its directory.
    let (top, prefix) = top_level(project_root).await.map_err(ApplyError::Failed)?;

    // `git apply` trusts the index's cached file times and rejects a file that was merely touched; bring
    // them up to date first. Its exit status says nothing about whether the patch will apply.
    run(&top, &["update-index", "-q", "--refresh"])
        .await
        .map_err(ApplyError::Failed)?;

    let staged_before = git(&top, &STAGED_PATHS).await.map_err(ApplyError::Failed)?;
    let staged_before = nul_terminated(&staged_before);
    let unmerged_before = git(&top, &UNMERGED_PATHS).await.map_err(ApplyError::Failed)?;
    let unmerged_before = nul_terminated(&unmerged_before);

    let command = [
        OsStr::new("apply"),
        OsStr::new("--3way"),
        OsStr::new("--whitespace=nowarn"),
        patch.as_os_str(),
    ];
    let applied = run(&top, &command).await.map_err(ApplyError::Failed)?;

    let staged_after = git(&top, &STAGED_PATHS).await.map_err(ApplyError::Failed)?;
    let staged_after = nul_terminated(&staged_after);
    let unmerged_after = git(&top, &UNMERGED_PATHS).await.map_err(ApplyError::Failed)?;
    let unmerged_after = nul_terminated(&unmerged_after);

    let newly_staged: BTreeSet<&[u8]> = staged_after
        .union(&unmerged_after)
        .copied()
        .filter(|path| !staged_before.contains(path))
        .collect();
    unstage(&top, &newly_staged).await.map_err(ApplyError::Failed)?;

    let mut conflicts: Vec<String> = unmerged_after
        .difference(&unmerged_before)
        .map(|path| relative_to_prefix(&prefix, &String::from_utf8_lossy(path)))
        .collect();
    if !conflicts.is_empty() {
        conflicts.sort();
        return Err(ApplyError::Conflicts(conflicts));
    }
    if !applied.status.success() {
        return Err(ApplyError::Failed(failure(&command, &applied)));
    }
    Ok(())
}

/// How many commits the worktree's branch holds that neither its base, nor any other branch or
/// remote-tracking branch, nor the main tree's `HEAD` reaches: work that exists nowhere else. A branch
/// that does not exist holds none.
pub async fn commits_ahead(project_root: &Path, worktree: &Worktree) -> Result<usize, String> {
    let reference = format!("refs/heads/{}", worktree.branch);
    let lookup = ["show-ref", "--verify", "--quiet", reference.as_str()];
    let found = run(project_root, &lookup).await?;
    match found.status.code() {
        Some(0) => {}
        Some(1) => return Ok(0),
        _ => return Err(failure(&lookup, &found)),
    }
    let base = format!("^{}", worktree.base);
    // `--exclude` matches names relative to `refs/heads/`, which is where `--branches` looks.
    let exclude = format!("--exclude={}", worktree.branch);
    let mut args = vec![
        "rev-list",
        "--count",
        reference.as_str(),
        base.as_str(),
        "--not",
        exclude.as_str(),
        "--branches",
        "--remotes",
    ];
    // HEAD counts only when it names a branch: a detached main tree is no proof that work is kept.
    if run(project_root, &["symbolic-ref", "-q", "HEAD"])
        .await?
        .status
        .success()
    {
        args.push("HEAD");
    }
    let count = git(project_root, &args).await?;
    String::from_utf8_lossy(&count)
        .trim()
        .parse()
        .map_err(|e| format!("unreadable commit count: {e}"))
}

/// How many commits a detached HEAD in the worktree holds that its base, the main tree's `HEAD` and
/// every branch do not reach. Zero when the worktree's HEAD is on a branch (that is `commits_ahead`).
async fn detached_commits(project_root: &Path, worktree: &Worktree) -> Result<usize, String> {
    let dir = worktree.path.as_path();
    if run(dir, &["symbolic-ref", "-q", "HEAD"]).await?.status.success() {
        return Ok(0);
    }
    let main = git(project_root, &["rev-parse", "HEAD"]).await?;
    let main = String::from_utf8_lossy(&main).trim().to_string();
    let base = format!("^{}", worktree.base);
    let main = format!("^{main}");
    let count = git(
        dir,
        &[
            "rev-list",
            "--count",
            "HEAD",
            base.as_str(),
            main.as_str(),
            "--not",
            "--branches",
            "--remotes",
        ],
    )
    .await?;
    String::from_utf8_lossy(&count)
        .trim()
        .parse()
        .map_err(|e| format!("unreadable commit count: {e}"))
}

/// Why dropping this worktree would lose work, or `None` when nothing would be lost: its branch holds
/// commits that are not anywhere else, or its directory holds changes that were never committed. When
/// that cannot be found out, the answer is that it might.
pub async fn at_risk(project_root: &Path, worktree: &Worktree) -> Option<String> {
    let ahead = match commits_ahead(project_root, worktree).await {
        Ok(ahead) => ahead,
        Err(e) => return Some(format!("could not check it for unsaved work: {e}")),
    };
    let mut reasons = Vec::new();
    if ahead > 0 {
        reasons.push(format!(
            "branch `{}` has {ahead} commit(s) that are not on any other branch",
            worktree.branch
        ));
    }
    if tokio::fs::try_exists(&worktree.path).await.unwrap_or(true) {
        match detached_commits(project_root, worktree).await {
            Ok(0) => {}
            Ok(n) => reasons.push(format!(
                "its detached HEAD has {n} commit(s) that no branch holds"
            )),
            Err(e) => reasons.push(format!("its HEAD could not be checked: {e}")),
        }
        match progress(worktree).await {
            Ok(seen) if !seen.changed.is_empty() => {
                reasons.push(format!("{} file(s) have uncommitted changes", seen.changed.len()));
            }
            Ok(_) => {}
            Err(e) => reasons.push(format!("its state could not be read: {e}")),
        }
    }
    (!reasons.is_empty()).then(|| reasons.join(" and "))
}

/// Removes the worktree directory (`git worktree remove --force`) and deletes its branch, unless the
/// branch holds commits that are not reachable from its base or the main tree: then it is kept and
/// the number of those commits is returned. Missing pieces are not an error (it may be called twice).
/// A directory with uncommitted changes is refused unless `force` says they are saved or not wanted.
/// A directory git no longer lists as a worktree, which is what a removal interrupted by a locked file
/// leaves behind, is deleted directly; one git still lists (a locked worktree, say) never is, and
/// neither is a directory holding a repository of its own.
pub async fn remove(project_root: &Path, worktree: &Worktree, force: bool) -> Result<Option<usize>, String> {
    remove_checked(project_root, worktree, force, &|| Ok(())).await
}

/// [`remove`] that asks `still_ours` directly before it deletes a directory itself.
pub(crate) async fn remove_checked(
    project_root: &Path,
    worktree: &Worktree,
    force: bool,
    still_ours: &(dyn Fn() -> Result<(), String> + Sync),
) -> Result<Option<usize>, String> {
    let path = worktree.path.as_path();
    if !force && tokio::fs::try_exists(path).await.unwrap_or(false) {
        let seen = progress(worktree).await?;
        if !seen.changed.is_empty() {
            return Err(format!(
                "{} has {} file(s) with uncommitted changes that would be lost",
                path.display(),
                seen.changed.len()
            ));
        }
    }
    let command = [
        OsStr::new("worktree"),
        OsStr::new("remove"),
        OsStr::new("--force"),
        path.as_os_str(),
    ];
    if let Err(message) = git(project_root, &command).await {
        let exists = tokio::fs::try_exists(path)
            .await
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if exists {
            let own_repository = tokio::fs::metadata(path.join(".git"))
                .await
                .is_ok_and(|meta| meta.is_dir());
            let listed = git(project_root, &["worktree", "list", "--porcelain"]).await?;
            let listed = String::from_utf8_lossy(&listed).lines().any(|line| {
                line.strip_prefix("worktree ")
                    .is_some_and(|listed| same_path(Path::new(listed), path))
            });
            if own_repository || listed {
                return Err(message);
            }
            still_ours()?;
            tokio::fs::remove_dir_all(path)
                .await
                .map_err(|e| format!("could not remove {}: {e}", path.display()))?;
        }
    }

    let ahead = commits_ahead(project_root, worktree).await?;
    if ahead > 0 {
        return Ok(Some(ahead));
    }
    let reference = format!("refs/heads/{}", worktree.branch);
    let lookup = ["show-ref", "--verify", "--quiet", reference.as_str()];
    let found = run(project_root, &lookup).await?;
    match found.status.code() {
        Some(0) => git(project_root, &["branch", "-D", worktree.branch.as_str()])
            .await
            .map(|_| None),
        Some(1) => Ok(None),
        _ => Err(failure(&lookup, &found)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "s1";
    const A_COMMITTED: &[u8] = b"one\ntwo\nthree\n";
    const A_EDITED: &[u8] = b"one\nTWO\nthree\n";
    const B_COMMITTED: &[u8] = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    const B_LAST_LINE_EDITED: &[u8] = b"1\n2\n3\n4\n5\n6\n7\n8\nNINE\n";
    const BINARY: &[u8] = &[0, 159, 146, 150, 0, 1, 2, 255];
    const NEW_FILE: &str = "notes for caf\u{e9}.txt";

    /// Runs git for test setup and inspection, panicking with git's stderr when it fails.
    fn git_ok(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn write(dir: &Path, name: &str, content: &[u8]) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    struct Repo {
        tmp: tempfile::TempDir,
        root: PathBuf,
    }

    impl Repo {
        fn worktrees(&self) -> PathBuf {
            self.root.join(".azazel").join("worktrees")
        }

        fn write(&self, name: &str, content: &[u8]) {
            write(&self.root, name, content);
        }

        fn read(&self, name: &str) -> Option<Vec<u8>> {
            std::fs::read(self.root.join(name)).ok()
        }

        fn git(&self, args: &[&str]) -> String {
            git_ok(&self.root, args)
        }

        /// Commits every change to tracked files.
        fn commit_tracked(&self, message: &str) {
            self.git(&["commit", "--quiet", "--all", "-m", message]);
        }

        fn staged(&self) -> String {
            self.git(&["diff", "--cached", "--name-only"])
        }

        fn branches(&self) -> String {
            self.git(&["branch", "--list", "azazel/*"])
        }

        fn registered_worktrees(&self) -> usize {
            let list = self.git(&["worktree", "list", "--porcelain"]);
            list.lines().filter(|line| line.starts_with("worktree ")).count()
        }

        async fn worktree(&self, id: &str) -> Worktree {
            create(&self.root, &self.worktrees(), SESSION, id).await.unwrap()
        }

        /// Collects the worktree's changes into a patch file outside the repository.
        async fn patch(&self, worktree: &Worktree) -> PathBuf {
            let changed = changes(worktree).await.unwrap().unwrap();
            let file = self
                .tmp
                .path()
                .join(format!("{}.patch", worktree.branch.replace('/', "-")));
            std::fs::write(&file, &changed.patch).unwrap();
            file
        }
    }

    fn empty_repo() -> Repo {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        git_ok(&root, &["init", "--quiet"]);
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@localhost"),
            ("core.autocrlf", "false"),
            ("commit.gpgsign", "false"),
        ] {
            git_ok(&root, &["config", key, value]);
        }
        Repo { tmp, root }
    }

    /// A repository with one commit holding `a.txt`, `b.txt`, `gone.txt` and `sub/s.txt`.
    fn committed_repo() -> Repo {
        let repo = empty_repo();
        repo.write("a.txt", A_COMMITTED);
        repo.write("b.txt", B_COMMITTED);
        repo.write("gone.txt", b"bye\n");
        repo.write("sub/s.txt", b"s\n");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "--quiet", "-m", "initial"]);
        repo
    }

    /// An agent's work: an edit, a new file with a space and a non-ASCII letter in its name, a deletion
    /// and a binary file.
    fn agent_edits(worktree: &Worktree) {
        write(&worktree.path, "a.txt", A_EDITED);
        write(&worktree.path, NEW_FILE, b"hello\n");
        write(&worktree.path, "blob.bin", BINARY);
        std::fs::remove_file(worktree.path.join("gone.txt")).unwrap();
    }

    #[tokio::test]
    async fn create_checks_out_head_on_a_branch_named_after_session_and_agent() {
        let repo = committed_repo();
        let worktree = repo.worktree("scout-1").await;

        assert_eq!(
            worktree,
            Worktree {
                path: std::path::absolute(repo.worktrees().join("scout-1")).unwrap(),
                branch: "azazel/s1/scout-1".to_string(),
                base: repo.git(&["rev-parse", "HEAD"]).trim().to_string(),
                started_dirty: false,
            }
        );
        assert_eq!(std::fs::read(worktree.path.join("a.txt")).unwrap(), A_COMMITTED);
        assert_eq!(
            git_ok(&worktree.path, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "azazel/s1/scout-1"
        );
        // The worktrees kept under `.azazel/` do not make the main tree count as dirty.
        assert!(!repo.worktree("scout-2").await.started_dirty);
    }

    #[tokio::test]
    async fn create_notes_uncommitted_changes_in_the_main_tree() {
        let edited = committed_repo();
        edited.write("a.txt", b"edited, not committed\n");
        let worktree = edited.worktree("coder-1").await;
        assert!(worktree.started_dirty);
        assert_eq!(std::fs::read(worktree.path.join("a.txt")).unwrap(), A_COMMITTED);

        let untracked = committed_repo();
        untracked.write("draft.txt", b"new\n");
        let worktree = untracked.worktree("coder-1").await;
        assert!(worktree.started_dirty);
        assert!(!worktree.path.join("draft.txt").exists());
    }

    #[tokio::test]
    async fn create_in_a_repository_without_commits_fails_readably() {
        let repo = empty_repo();
        let error = create(&repo.root, &repo.worktrees(), SESSION, "scout-1")
            .await
            .unwrap_err();
        assert_eq!(error, NO_COMMITS);
        assert!(!repo.worktrees().exists());
    }

    #[tokio::test]
    async fn create_refuses_to_reuse_a_worktree_or_a_branch() {
        let repo = committed_repo();
        let first = repo.worktree("scout-1").await;

        let same_directory = create(&repo.root, &repo.worktrees(), SESSION, "scout-1")
            .await
            .unwrap_err();
        assert!(
            same_directory.contains("scout-1") && same_directory.ends_with("already exists"),
            "{same_directory}"
        );

        let elsewhere = repo.tmp.path().join("elsewhere");
        let same_branch = create(&repo.root, &elsewhere, SESSION, "scout-1")
            .await
            .unwrap_err();
        assert_eq!(same_branch, "branch azazel/s1/scout-1 already exists");
        assert!(!elsewhere.join("scout-1").exists());

        assert_eq!(std::fs::read(first.path.join("a.txt")).unwrap(), A_COMMITTED);
        assert_eq!(repo.registered_worktrees(), 2);
    }

    #[tokio::test]
    async fn create_rejects_names_that_are_unsafe_in_a_ref() {
        let repo = committed_repo();
        for bad in ["", "a/b", "a b", "..", "x.lock", "caf\u{e9}", "a\\b"] {
            let as_id = create(&repo.root, &repo.worktrees(), SESSION, bad).await;
            assert!(as_id.is_err(), "agent id {bad:?}");
            let as_session = create(&repo.root, &repo.worktrees(), bad, "scout-1").await;
            assert!(as_session.is_err(), "session id {bad:?}");
        }
        assert!(!repo.worktrees().exists());
        assert_eq!(repo.branches(), "");
    }

    /// A repository whose `a.txt` was edited and then takes a minute to stage.
    async fn slow_to_stage(dir: &Path) -> Worktree {
        git(dir, &["init", "--quiet"]).await.unwrap();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(dir, &["add", "a.txt"]).await.unwrap();
        let identity = ["-c", "user.name=T", "-c", "user.email=t@localhost"];
        let commit = ["commit", "--quiet", "-m", "first"];
        git(dir, &[&identity[..], &commit[..]].concat()).await.unwrap();
        let clean = "touch .git/started; sleep 60; cat";
        git(dir, &["config", "filter.slow.clean", clean]).await.unwrap();
        std::fs::write(dir.join(".git/info/attributes"), "a.txt filter=slow\n").unwrap();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let head = git(dir, &["rev-parse", "HEAD"]).await.unwrap();
        Worktree {
            path: dir.to_path_buf(),
            branch: "azazel/s1/w".to_string(),
            base: String::from_utf8_lossy(&head).trim().to_string(),
            started_dirty: false,
        }
    }

    #[tokio::test]
    async fn a_stopped_add_leaves_no_index_lock() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = slow_to_stage(dir.path()).await;
        let lock = dir.path().join(".git/index.lock");
        let limit = Some(Duration::from_secs(8));

        let stopped = HOOKLESS
            .scope(limit, changes_locking(&worktree, Some(&lock)))
            .await;

        assert!(stopped.unwrap_err().contains("was stopped"));
        assert!(
            dir.path().join(".git/started").exists(),
            "it never got to the lock"
        );
        assert!(!lock.exists());
    }

    #[tokio::test]
    async fn an_index_lock_that_was_there_is_named_and_left() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = slow_to_stage(dir.path()).await;
        let lock = dir.path().join(".git/index.lock");
        std::fs::write(&lock, "theirs").unwrap();

        let refused = hookless(changes_locking(&worktree, Some(&lock))).await;

        let error = refused.unwrap_err();
        assert!(error.contains("index.lock exists"), "{error}");
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "theirs");
    }

    /// A link to the directory `target`; on Windows a junction, which needs no privilege.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([link, target])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        assert!(std::fs::symlink_metadata(link).unwrap().is_symlink());
    }

    /// Both ways a worktree is deleted: by git, and by `remove_dir_all` once git no longer lists it.
    /// git for Windows leaves a junction and its parents behind, so there the first way needs the
    /// second after it.
    #[tokio::test]
    async fn removing_a_worktree_does_not_follow_a_link_inside_it() {
        for listed in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("repo");
            std::fs::create_dir_all(&root).unwrap();
            git(&root, &["init", "--quiet"]).await.unwrap();
            let identity = ["-c", "user.name=T", "-c", "user.email=t@localhost"];
            let commit = ["commit", "--quiet", "--allow-empty", "-m", "first"];
            git(&root, &[&identity[..], &commit[..]].concat()).await.unwrap();
            let outside = tmp.path().join("outside");
            std::fs::create_dir_all(outside.join("deep")).unwrap();
            std::fs::write(outside.join("deep/precious.txt"), "keep\n").unwrap();
            let worktree = create(&root, &tmp.path().join("trees"), "s1", "w").await.unwrap();
            std::fs::create_dir(worktree.path.join("sub")).unwrap();
            link_dir(&outside, &worktree.path.join("sub").join("link"));
            if !listed {
                std::fs::remove_dir_all(root.join(".git/worktrees/w")).unwrap();
            }

            let kept = || std::fs::read_to_string(outside.join("deep/precious.txt")).unwrap();

            remove(&root, &worktree, true).await.unwrap();
            assert_eq!(kept(), "keep\n", "listed: {listed}");
            remove(&root, &worktree, true).await.unwrap();

            assert!(!worktree.path.exists(), "listed: {listed}");
            assert_eq!(kept(), "keep\n", "listed: {listed}");
        }
    }

    #[tokio::test]
    async fn a_swarms_git_call_that_hangs_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let beat = dir.path().join("beat");
        // A process git starts, which goes on writing for as long as it lives.
        let hang = [
            "-c",
            "alias.hang=!for i in $(seq 100); do echo >beat; sleep 0.1; done",
            "hang",
        ];
        let limit = Some(Duration::from_secs(3));
        let error = HOOKLESS.scope(limit, run(dir.path(), &hang)).await.unwrap_err();
        assert!(error.contains("was stopped"), "{error}");
        assert!(beat.exists(), "it never started");
        std::fs::remove_file(&beat).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!beat.exists(), "it is still running");
    }

    #[tokio::test]
    async fn changes_cover_edits_additions_deletions_and_binary_files() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        agent_edits(&worktree);

        let found = changes(&worktree).await.unwrap().unwrap();

        for name in ["a.txt", NEW_FILE, "gone.txt", "blob.bin"] {
            assert!(
                found.diffstat.contains(name),
                "{name} missing from:\n{}",
                found.diffstat
            );
        }
        assert!(!found.diffstat.contains("b.txt"), "{}", found.diffstat);
        assert_eq!(found.diffstat, found.diffstat.trim());
        let patch = String::from_utf8_lossy(&found.patch).into_owned();
        assert!(patch.contains("+TWO"), "{patch}");
        assert!(patch.contains(&format!("b/{NEW_FILE}")), "{patch}");
        assert!(patch.contains("deleted file mode"), "{patch}");
        assert!(patch.contains("GIT binary patch"), "{patch}");
        // Asking again reports the same changes.
        assert_eq!(changes(&worktree).await.unwrap(), Some(found));
    }

    #[tokio::test]
    async fn changes_refuses_a_directory_that_is_no_longer_a_worktree() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        // Without its link the directory is just a folder inside the main repository.
        std::fs::remove_file(worktree.path.join(".git")).unwrap();
        repo.write("a.txt", b"the user's own edit\n");

        assert!(changes(&worktree).await.is_err());
        assert_eq!(repo.staged(), "");
    }

    #[tokio::test]
    async fn apply_lands_the_changes_as_unstaged_modifications() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        agent_edits(&worktree);
        let patch = repo.patch(&worktree).await;

        apply(&repo.root, &patch).await.unwrap();

        assert_eq!(repo.read("a.txt").as_deref(), Some(A_EDITED));
        assert_eq!(repo.read(NEW_FILE).as_deref(), Some(&b"hello\n"[..]));
        assert_eq!(repo.read("blob.bin").as_deref(), Some(BINARY));
        assert_eq!(repo.read("gone.txt"), None);
        assert_eq!(repo.staged(), "");
        assert_eq!(repo.git(&["diff", "--name-only"]), "a.txt\ngone.txt");
        let untracked = repo.git(&[
            "-c",
            "core.quotePath=false",
            "ls-files",
            "--others",
            "--exclude-standard",
        ]);
        for name in ["blob.bin", NEW_FILE] {
            assert!(
                untracked.lines().any(|line| line == name),
                "{name} missing from:\n{untracked}"
            );
        }
    }

    #[tokio::test]
    async fn apply_leaves_what_the_user_had_staged_staged() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        // The user stages an edit to the first line of b.txt and a new file.
        repo.write("b.txt", b"ONE\n2\n3\n4\n5\n6\n7\n8\n9\n");
        repo.write("user.txt", b"mine\n");
        repo.git(&["add", "b.txt", "user.txt"]);
        // The agent edits the last line of b.txt and another file.
        write(&worktree.path, "b.txt", B_LAST_LINE_EDITED);
        write(&worktree.path, "a.txt", A_EDITED);
        let patch = repo.patch(&worktree).await;

        apply(&repo.root, &patch).await.unwrap();

        assert_eq!(
            repo.read("b.txt").as_deref(),
            Some(&b"ONE\n2\n3\n4\n5\n6\n7\n8\nNINE\n"[..])
        );
        assert_eq!(repo.read("a.txt").as_deref(), Some(A_EDITED));
        assert_eq!(repo.staged(), "b.txt\nuser.txt");
        assert_eq!(repo.git(&["diff", "--name-only"]), "a.txt");
    }

    #[tokio::test]
    async fn apply_reports_conflicting_paths_and_leaves_markers_in_the_file() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        repo.write("a.txt", b"one\nmain\nthree\n");
        repo.commit_tracked("main edits the second line");
        write(&worktree.path, "a.txt", b"one\nagent\nthree\n");
        write(&worktree.path, "b.txt", B_LAST_LINE_EDITED);
        let patch = repo.patch(&worktree).await;

        let error = apply(&repo.root, &patch).await.unwrap_err();

        assert_eq!(error, ApplyError::Conflicts(vec!["a.txt".to_string()]));
        assert_eq!(error.to_string(), "conflicts in: a.txt");
        let merged = String::from_utf8(repo.read("a.txt").unwrap()).unwrap();
        for part in ["<<<<<<<", "main", "=======", "agent", ">>>>>>>"] {
            assert!(merged.contains(part), "{part} missing from:\n{merged}");
        }
        // The file without a conflict landed, and the index is as the user left it.
        assert_eq!(repo.read("b.txt").as_deref(), Some(B_LAST_LINE_EDITED));
        assert_eq!(repo.staged(), "");
        assert_eq!(repo.git(&["diff", "--name-only", "--diff-filter=U"]), "");
    }

    #[tokio::test]
    async fn apply_changes_nothing_when_a_patched_file_has_unstaged_edits() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        repo.write("a.txt", b"one\ntwo\nthree\nlocal\n");
        write(&worktree.path, "a.txt", A_EDITED);
        write(&worktree.path, "b.txt", B_LAST_LINE_EDITED);
        let patch = repo.patch(&worktree).await;

        match apply(&repo.root, &patch).await {
            Err(ApplyError::Failed(message)) => assert!(message.contains("a.txt"), "{message}"),
            other => panic!("expected the patch to be rejected, got {other:?}"),
        }
        assert_eq!(
            repo.read("a.txt").as_deref(),
            Some(&b"one\ntwo\nthree\nlocal\n"[..])
        );
        assert_eq!(repo.read("b.txt").as_deref(), Some(B_COMMITTED));
        assert_eq!(repo.staged(), "");
    }

    #[tokio::test]
    async fn apply_accepts_a_file_whose_timestamp_changed_without_its_content() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        let touched = std::fs::File::options()
            .write(true)
            .open(repo.root.join("a.txt"))
            .unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(120);
        touched.set_modified(later).unwrap();
        drop(touched);
        write(&worktree.path, "a.txt", A_EDITED);
        let patch = repo.patch(&worktree).await;

        apply(&repo.root, &patch).await.unwrap();

        assert_eq!(repo.read("a.txt").as_deref(), Some(A_EDITED));
        assert_eq!(repo.staged(), "");
    }

    #[tokio::test]
    async fn apply_from_a_project_below_the_top_of_the_repository() {
        let repo = committed_repo();
        let project = repo.root.join("sub");
        let worktrees = project.join(".azazel").join("worktrees");
        let worktree = create(&project, &worktrees, SESSION, "coder-1").await.unwrap();
        repo.write("a.txt", b"one\nmain\nthree\n");
        repo.commit_tracked("main edits the second line");
        write(&worktree.path, "a.txt", b"one\nagent\nthree\n");
        write(&worktree.path, "sub/s.txt", b"s2\n");
        let patch = repo.patch(&worktree).await;

        let error = apply(&project, &patch).await.unwrap_err();

        assert_eq!(error, ApplyError::Conflicts(vec!["../a.txt".to_string()]));
        assert_eq!(repo.read("sub/s.txt").as_deref(), Some(&b"s2\n"[..]));
        assert_eq!(repo.staged(), "");
    }

    #[tokio::test]
    async fn remove_deletes_directory_and_branch_and_may_be_repeated() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        write(&worktree.path, "scratch.txt", b"never committed\n");

        remove(&repo.root, &worktree, true).await.unwrap();

        assert!(!worktree.path.exists());
        assert_eq!(repo.branches(), "");
        assert_eq!(repo.registered_worktrees(), 1);
        remove(&repo.root, &worktree, true).await.unwrap();
        // Directory and branch name are free again.
        assert_eq!(repo.worktree("coder-1").await.path, worktree.path);
    }

    #[tokio::test]
    async fn remove_keeps_a_branch_with_commits_nothing_else_has() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        write(&worktree.path, "work.txt", b"committed\n");
        git_ok(&worktree.path, &["add", "-A"]);
        git_ok(&worktree.path, &["commit", "--quiet", "-m", "agent work"]);

        assert!(at_risk(&repo.root, &worktree).await.unwrap().contains("1 commit"));
        assert_eq!(remove(&repo.root, &worktree, true).await.unwrap(), Some(1));
        assert!(!worktree.path.exists());
        assert_eq!(repo.branches(), worktree.branch);
        // Again: still kept, still no error.
        assert_eq!(remove(&repo.root, &worktree, true).await.unwrap(), Some(1));

        // Once the main tree has the commits, the branch is deletable.
        repo.git(&["merge", "--quiet", &worktree.branch]);
        assert_eq!(remove(&repo.root, &worktree, true).await.unwrap(), None);
        assert_eq!(repo.branches(), "");
    }

    #[tokio::test]
    async fn at_risk_reports_uncommitted_changes_and_is_silent_for_a_clean_worktree() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        assert_eq!(at_risk(&repo.root, &worktree).await, None);
        write(&worktree.path, "scratch.txt", b"x\n");
        assert!(
            at_risk(&repo.root, &worktree)
                .await
                .unwrap()
                .contains("uncommitted")
        );
    }

    #[tokio::test]
    async fn at_risk_sees_commits_made_on_a_detached_head_in_the_worktree() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        git_ok(&worktree.path, &["checkout", "--quiet", "--detach"]);
        write(
            &worktree.path,
            "loose.txt",
            b"loose
",
        );
        git_ok(&worktree.path, &["add", "-A"]);
        git_ok(&worktree.path, &["commit", "--quiet", "-m", "detached work"]);

        assert!(at_risk(&repo.root, &worktree).await.unwrap().contains("detached"));
    }

    #[tokio::test]
    async fn a_detached_main_tree_does_not_hide_commits_only_the_branch_holds() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        write(
            &worktree.path,
            "work.txt",
            b"committed
",
        );
        git_ok(&worktree.path, &["add", "-A"]);
        git_ok(&worktree.path, &["commit", "--quiet", "-m", "agent work"]);
        // Main moves to a detached commit that contains the agent's work: that is no branch, so the
        // work is not safe in it.
        repo.git(&["checkout", "--quiet", "--detach"]);
        repo.git(&["merge", "--quiet", &worktree.branch]);

        assert_eq!(commits_ahead(&repo.root, &worktree).await.unwrap(), 1);
        assert_eq!(remove(&repo.root, &worktree, true).await.unwrap(), Some(1));
    }

    #[tokio::test]
    async fn remove_clears_a_leftover_directory_git_no_longer_tracks() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        // What an interrupted removal leaves: git has forgotten the worktree, files remain.
        repo.git(&["worktree", "remove", "--force", worktree.path.to_str().unwrap()]);
        write(&worktree.path, "left/over.txt", b"still here\n");

        remove(&repo.root, &worktree, true).await.unwrap();

        assert!(!worktree.path.exists());
        assert_eq!(repo.branches(), "");
    }

    #[tokio::test]
    async fn remove_refuses_uncommitted_work_unless_forced() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        write(
            &worktree.path,
            "scratch.txt",
            b"x
",
        );

        assert!(remove(&repo.root, &worktree, false).await.is_err());
        assert!(worktree.path.join("scratch.txt").exists());
        remove(&repo.root, &worktree, true).await.unwrap();
        assert!(!worktree.path.exists());
    }

    #[tokio::test]
    async fn remove_never_deletes_a_locked_worktree() {
        let repo = committed_repo();
        let worktree = repo.worktree("coder-1").await;
        repo.git(&["worktree", "lock", worktree.path.to_str().unwrap()]);

        assert!(remove(&repo.root, &worktree, true).await.is_err());
        assert!(worktree.path.join("a.txt").exists());
        assert_eq!(repo.registered_worktrees(), 2);
    }

    #[tokio::test]
    async fn an_unreadable_base_counts_as_unsaved_work() {
        let repo = committed_repo();
        let mut worktree = repo.worktree("coder-1").await;
        worktree.base = "no-such-commit".to_string();

        assert!(commits_ahead(&repo.root, &worktree).await.is_err());
        assert!(
            at_risk(&repo.root, &worktree)
                .await
                .unwrap()
                .contains("could not check")
        );
        assert!(remove(&repo.root, &worktree, true).await.is_err());
        assert!(repo.branches().contains("coder-1"));
    }

    #[tokio::test]
    async fn remove_never_deletes_a_directory_holding_its_own_repository() {
        let main = committed_repo();
        let other = committed_repo();
        let bogus = Worktree {
            path: other.root.clone(),
            branch: "azazel/s1/nobody".to_string(),
            base: "HEAD".to_string(),
            started_dirty: false,
        };

        assert!(remove(&main.root, &bogus, true).await.is_err());
        assert_eq!(other.read("a.txt").as_deref(), Some(A_COMMITTED));
    }

    #[test]
    fn conflict_paths_are_rewritten_relative_to_the_project_directory() {
        assert_eq!(relative_to_prefix("", "a/b.txt"), "a/b.txt");
        assert_eq!(relative_to_prefix("sub/", "sub/s.txt"), "s.txt");
        assert_eq!(relative_to_prefix("sub/", "a.txt"), "../a.txt");
        assert_eq!(relative_to_prefix("x/y/", "x/z/f.txt"), "../z/f.txt");
        assert_eq!(relative_to_prefix("x/y/", "f.txt"), "../../f.txt");
        assert_eq!(relative_to_prefix("sub/", "subway/f.txt"), "../subway/f.txt");
    }
}
