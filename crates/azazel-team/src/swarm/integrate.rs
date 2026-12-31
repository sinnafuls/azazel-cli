//! The integration branch of a swarm: `azazel/swarm/<run>` in a worktree of its own, where the work of
//! the parts is merged one at a time and checked, before it reaches the user's tree as uncommitted
//! changes.
//!
//! Until [`Integration::apply`] nothing here touches the user's branch, index or files. The branch only
//! ever moves to a merge whose checks passed: the merge is made and checked without committing, so a
//! call that is dropped or a process that ends half way leaves the branch as it was, and the next call
//! cleans the worktree up. The repository's hooks run for none of these git calls; its content filters
//! and merge drivers do, as they do for every worktree.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{File, TryLockError};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use azazel_agent::{Access, AgentInfo, ArtifactSink, OutputRedactor, Services};
use azazel_ai::text::is_invisible;
use azazel_core::artifacts::ArtifactStore;
use azazel_core::paths::canonical;
use azazel_core::permissions::shell::analyze;
use azazel_core::permissions::{Call, PermissionState};
use azazel_core::process::{SPILL_KEEP_BYTES, SPILL_LINE_CHARS};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

use super::board::defuse;
use crate::checker::{Checker, CommandResult};
use crate::worktree::{
    self, RESET_BATCH_BYTES, Worktree, batches, checked_name, failure, hookless, hookless_to_end,
    nul_terminated, os_string, relative_to_prefix, same_path, top_level,
};

/// Lines of a failed check's output that go back with the outcome.
pub const CHECK_TAIL_LINES: usize = 60;
const RUN_TRAILER: &str = "Azazel-Swarm-Run: ";
const PART_TRAILER: &str = "Azazel-Swarm-Part: ";
/// The tree of the worker's worktree a merge took in.
const WORK_TRAILER: &str = "Azazel-Swarm-Work: ";
/// The identity of every commit made here, whatever the user's configuration says.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "azazel"),
    ("GIT_AUTHOR_EMAIL", "azazel@localhost"),
    ("GIT_COMMITTER_NAME", "azazel"),
    ("GIT_COMMITTER_EMAIL", "azazel@localhost"),
];

/// Files that hold logins, left out of a first commit wherever they are; [`PermissionState::is_secret`]
/// knows them only in the home directory.
const CREDENTIAL_FILES: [&str; 5] = [".npmrc", ".netrc", "_netrc", ".pypirc", ".git-credentials"];

/// Runs git in `dir` without hooks and with [`IDENTITY`], and returns its stdout.
async fn git<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<Vec<u8>, String> {
    git_env(dir, args, &[]).await
}

async fn git_env<S: AsRef<OsStr>>(dir: &Path, args: &[S], env: &[(&str, &OsStr)]) -> Result<Vec<u8>, String> {
    let output = run_env(dir, args, env).await?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failure(args, &output))
    }
}

/// [`git`] for a call that must not be stopped half way: a killed `update-ref` or `symbolic-ref`
/// leaves a lock file that fails every later one. None of these run filters.
async fn git_to_end<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<(), String> {
    let output = hookless_to_end(as_azazel(dir, args, &[])).await?;
    if output.status.success() {
        Ok(())
    } else {
        Err(failure(args, &output))
    }
}

async fn run_env<S: AsRef<OsStr>>(
    dir: &Path,
    args: &[S],
    env: &[(&str, &OsStr)],
) -> Result<std::process::Output, String> {
    hookless(as_azazel(dir, args, env)).await
}

/// [`worktree::run_env`] with [`IDENTITY`].
async fn as_azazel<S: AsRef<OsStr>>(
    dir: &Path,
    args: &[S],
    env: &[(&str, &OsStr)],
) -> Result<std::process::Output, String> {
    let mut vars: Vec<(&str, &OsStr)> = IDENTITY
        .iter()
        .map(|(key, value)| (*key, OsStr::new(value)))
        .collect();
    vars.extend_from_slice(env);
    worktree::run_env(dir, args, &vars).await
}

/// [`git`] for a command that prints one line.
async fn line<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<String, String> {
    let output = git(dir, args).await?;
    Ok(String::from_utf8_lossy(&output).trim().to_string())
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What a folder needs before a swarm can work in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// No git repository: `git init` and a first commit of `files` files in `top`.
    NeedsInit {
        top: PathBuf,
        files: usize,
    },
    /// A repository without a commit: a first commit of `files` files. `top` is the top of the
    /// repository, which may lie above the project.
    NeedsFirstCommit {
        top: PathBuf,
        files: usize,
    },
}

/// What [`prepare`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prepared {
    /// Files of the first commit, from the top of the repository.
    pub committed: Vec<String>,
    /// Secret files and nested repositories that were not added.
    pub left_out: Vec<String>,
}

/// A file or directory of this process's own, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    /// A name in `dir` that no other call or process uses.
    fn new(dir: &Path, what: &str) -> Self {
        Scratch(Self::name(dir, what))
    }

    fn name(dir: &Path, what: &str) -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        dir.join(format!("azazel-{what}-{}-{number}", std::process::id()))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
        // git's lock on an index of this name, left by a call that was stopped; only ours has it.
        let mut lock = self.0.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(lock);
    }
}

/// Fails for a directory no first commit is made in.
fn not_home(dir: &Path) -> Result<(), String> {
    let home = std::env::home_dir().is_some_and(|home| same_path(&home, dir));
    if dir.parent().is_none() || home {
        return Err(format!(
            "{} is your home directory or a filesystem root; no first commit is made there",
            dir.display()
        ));
    }
    Ok(())
}

/// Splits what `git ls-files` listed in `top` into the files of a first commit and what stays out.
fn first_files<'a>(
    listed: &'a [u8],
    top: &Path,
    permissions: &PermissionState,
) -> (BTreeSet<&'a [u8]>, Vec<String>) {
    let mut add = BTreeSet::new();
    let mut left_out = Vec::new();
    for path in nul_terminated(listed) {
        let name = lossy(path);
        if name.split('/').any(|part| part == ".azazel") {
            continue;
        }
        let file = top.join(&name);
        let credentials = file.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            CREDENTIAL_FILES
                .iter()
                .any(|held| name.eq_ignore_ascii_case(held))
        });
        // A nested repository is listed as a directory.
        if name.ends_with('/') || credentials || permissions.is_secret(&file) {
            left_out.push(name);
        } else if std::fs::symlink_metadata(&file).is_ok() {
            add.insert(path);
        }
    }
    (add, left_out)
}

const LIST_FILES: [&str; 5] = ["ls-files", "-z", "--cached", "--others", "--exclude-standard"];

/// What `project_root` needs. A folder inside another repository uses that repository.
///
/// `scratch` is a directory of azazel's own (the cache directory), for a throwaway repository.
pub async fn readiness(
    project_root: &Path,
    permissions: &PermissionState,
    scratch: &Path,
) -> Result<Readiness, String> {
    let inside = run_env(project_root, &["rev-parse", "--is-inside-work-tree"], &[]).await?;
    if inside.status.success() {
        if inside.stdout.trim_ascii() != b"true" {
            return Err(format!("{} is not in a git work tree", project_root.display()));
        }
        let head = run_env(project_root, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await?;
        if head.status.success() {
            return Ok(Readiness::Ready);
        }
        let (top, _) = hookless(top_level(project_root)).await?;
        not_home(&top)?;
        let listed = git(&top, &LIST_FILES).await?;
        let files = first_files(&listed, &top, permissions).0.len();
        let top = canonical(&top);
        return Ok(Readiness::NeedsFirstCommit { top, files });
    }
    // A repository git will not work with (someone else's, say) must not get a second one inside it.
    let top = canonical(project_root);
    if top.ancestors().any(|dir| dir.join(".git").exists()) {
        return Err(lossy(&inside.stderr).trim().to_string());
    }
    not_home(&top)?;
    // Listed through a throwaway repository elsewhere: nothing is made in the folder before the user
    // agrees.
    std::fs::create_dir_all(scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let scratch = Scratch::new(scratch, "readiness");
    let init = [
        OsStr::new("init"),
        OsStr::new("--quiet"),
        OsStr::new("--bare"),
        scratch.0.as_os_str(),
    ];
    git(&top, &init).await?;
    let mut list: Vec<OsString> = vec!["--git-dir".into(), scratch.0.clone().into()];
    list.extend(["--work-tree", "."].map(OsString::from));
    list.extend(LIST_FILES.map(OsString::from));
    let listed = git(&top, &list).await?;
    let files = first_files(&listed, &top, permissions).0.len();
    Ok(Readiness::NeedsInit { top, files })
}

/// `git init` when there is no repository, then a first commit of what `.gitignore` does not leave
/// out, without secret files and without `.azazel/`. Call it only once the user has agreed. A
/// repository that has a commit is left alone.
pub async fn prepare(
    project_root: &Path,
    permissions: &PermissionState,
    scratch: &Path,
) -> Result<Prepared, String> {
    let (top, init) = match readiness(project_root, permissions, scratch).await? {
        Readiness::Ready => return Ok(Prepared::default()),
        Readiness::NeedsInit { top, .. } => (top, true),
        Readiness::NeedsFirstCommit { top, .. } => (top, false),
    };
    if init {
        git(&top, &["init", "--quiet"]).await?;
    }
    let committed = first_commit(&top, permissions).await;
    // There was no `.git` before, so this removes only what `git init` above made.
    if init
        && committed.is_err()
        && let Err(e) = std::fs::remove_dir_all(top.join(".git"))
    {
        tracing::warn!(
            "could not remove the repository just made in {}: {e}",
            top.display()
        );
    }
    committed
}

async fn first_commit(top: &Path, permissions: &PermissionState) -> Result<Prepared, String> {
    let listed = git(top, &LIST_FILES).await?;
    let staged = git(top, &["ls-files", "-z", "--cached"]).await?;
    let staged = nul_terminated(&staged);
    let (add, left_out) = first_files(&listed, top, permissions);

    // A private index, so that nothing the user had staged slips into the commit.
    let git_dir = PathBuf::from(line(top, &["rev-parse", "--absolute-git-dir"]).await?);
    let index = Scratch::new(&git_dir, "first-index");
    let env = [("GIT_INDEX_FILE", index.0.as_os_str())];
    git_env(top, &["read-tree", "--empty"], &env).await?;
    for batch in batches(&add, RESET_BATCH_BYTES) {
        let mut args: Vec<OsString> = ["--literal-pathspecs", "add", "-f", "--"].map(Into::into).into();
        args.extend(batch.into_iter().map(os_string));
        git_env(top, &args, &env).await?;
    }
    let tree = git_env(top, &["write-tree"], &env).await?;
    let commit = line(top, &["commit-tree", lossy(&tree).trim(), "-m", "Initial commit"]).await?;
    // The empty old value: only while there is still no commit.
    git_to_end(top, &["update-ref", "HEAD", &commit, ""]).await?;

    // The user's index learns of the committed files, and keeps what it had.
    let new: BTreeSet<&[u8]> = add.difference(&staged).copied().collect();
    for batch in batches(&new, RESET_BATCH_BYTES) {
        let mut args: Vec<OsString> = ["--literal-pathspecs", "reset", "-q", "--"]
            .map(Into::into)
            .into();
        args.extend(batch.into_iter().map(os_string));
        git(top, &args).await?;
    }
    Ok(Prepared {
        committed: add.into_iter().map(lossy).collect(),
        left_out,
    })
}

/// What an integration branch is made of.
pub struct Setup {
    /// Names the branch and its worktree: letters, digits, `_` and `-`.
    pub run: String,
    pub worktrees_dir: PathBuf,
    /// Runs the checks. Its `project_root` is the user's project; `commands` and `use_agent` are not used.
    pub checker: Checker,
    pub permissions: Arc<PermissionState>,
    /// Whose permissions the check commands and contract files are held to.
    pub lead: AgentInfo,
    /// Told the commits the harness puts on the branch, to be written down.
    pub record: Option<Recorder>,
    /// What an earlier process wrote down last; [`Integration::open`] holds the branch to it.
    pub recorded: Option<Recorded>,
}

/// The last commit the harness put on the integration branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub tip: String,
    /// The commit about to replace it: written down before the branch moves, so that a process
    /// that ends in between leaves either of the two, and both are the harness's own.
    pub next: Option<String>,
    /// What [`git_settings`] found when the run was started.
    pub settings: Option<Vec<String>>,
}

pub type Recorder = Arc<dyn Fn(Recorded) + Send + Sync>;

/// One part's work to take in.
#[derive(Debug, Clone, Copy)]
pub struct Merge<'a> {
    pub part: &'a str,
    pub worker: &'a Worktree,
    /// Path globs relative to the project root.
    pub owns: &'a [String],
    /// Files outside `owns` the lead agreed to, as [`MergeOutcome::Outside`] named them.
    pub accepted: &'a [String],
    /// Commands the merged tree must pass, run in order.
    pub checks: &'a [String],
    /// Merges of this part the branch already holds that this one builds on.
    pub repairs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFailure {
    pub command: String,
    /// `None` when the command was killed or could not be started.
    pub code: Option<i32>,
    pub timed_out: bool,
    /// The last [`CHECK_TAIL_LINES`] lines of the output.
    pub tail: String,
    /// `artifact://…` of the whole output, when it could be saved.
    pub log: Option<String>,
}

/// What became of a [`Merge`]. Only `Merged` moves the integration branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// `files` are what the part changed, relative to the project root.
    Merged {
        commit: String,
        files: Vec<String>,
    },
    AlreadyMerged,
    NoChanges,
    /// Files changed outside `owns` that were not accepted.
    Outside(Vec<String>),
    /// Changed files that are protected; neither `owns` nor `accepted` lets them in.
    Protected(Vec<String>),
    /// Directories that hold a repository of their own, whose files would be lost. A part that moves a
    /// submodule to another commit is refused the same way.
    Nested(Vec<String>),
    /// Files the merge would change that the part did not: another part moved what it worked on. The
    /// part has to be done again from the tip of the branch.
    Moved(Vec<String>),
    Conflicts(Vec<String>),
    /// The permission rules refuse a check command; nothing was merged.
    Refused {
        command: String,
        why: String,
    },
    CheckFailed(CheckFailure),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub patch: PathBuf,
    /// Relative to the project root.
    pub files: Vec<String>,
}

/// Why [`Integration::apply`] did not succeed. The integration branch keeps the work in every case.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApplyFailed {
    /// What the user committed or staged conflicts in these paths. Their tree was not touched.
    #[error("conflicts in: {}", .0.join(", "))]
    Conflicts(Vec<String>),
    /// Their tree was not touched.
    #[error("{0}")]
    Unchanged(String),
    /// Some of the changes may be written or staged in the user's tree. Do not discard the run.
    #[error("{why}; your files may be partly changed. The work is on branch `{branch}` and in {}", patch.display())]
    MayHaveChanged {
        why: String,
        branch: String,
        patch: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    Removed,
    /// Nothing was removed; why.
    Kept(String),
}

pub struct Integration {
    setup: Setup,
    /// The top of the user's work tree, and where the project lies in it (git's `sub/dir/` notation).
    top: PathBuf,
    prefix: String,
    /// `base` is the user's commit the run started from.
    worktree: Worktree,
    /// Where `setup.worktrees_dir` really was when the run was started or opened.
    worktrees: PathBuf,
    /// The git directory of the integration worktree, as found then.
    admin: PathBuf,
    /// One merge, apply or removal at a time, in this process (`lock`) and across processes
    /// (`lock_file`, held as a [`RunLock`]; the system releases it when its holder dies).
    lock: Arc<Mutex<()>>,
    lock_file: PathBuf,
    /// The last commit the harness put on the branch. The repository is shared with the workers
    /// and the verifier, so the branch itself says nothing about who moved it.
    head: StdMutex<String>,
    /// What [`git_settings`] found when the run was started.
    settings: Vec<String>,
    /// What the user has to be told about the branch.
    notices: StdMutex<Vec<String>>,
}

/// The right to change a run. The fields drop in this order: the file is free before the next in this
/// process gets the mutex and asks for it.
struct Turn {
    _file: RunLock,
    _mutex: OwnedMutexGuard<()>,
}

/// The lock on a run's lock file, released when dropped.
///
/// Closing the file is not enough. On Unix the lock belongs to the open file, and a child that another
/// thread is forking holds a copy of the descriptor until its exec, which would keep the run busy
/// after we are done with it; `unlock` releases it whoever holds copies. No program a child execs
/// gets one (std opens files close-on-exec), so the lock of a process that dies is freed by the system.
struct RunLock(File);

impl Drop for RunLock {
    fn drop(&mut self) {
        if let Err(e) = self.0.unlock() {
            tracing::warn!("could not release the lock of a swarm run: {e}");
        }
    }
}

/// Locks `path`, or says that another process holds it.
fn lock_run(path: &Path) -> Result<RunLock, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(fail)?;
    match file.try_lock() {
        Ok(()) => Ok(RunLock(file)),
        Err(TryLockError::WouldBlock) => Err(
            "this swarm run is busy: another merge, apply or clean-up holds it, here or in another process"
                .to_string(),
        ),
        Err(TryLockError::Error(e)) => Err(fail(e)),
    }
}

/// What `reference` points at, when it is a symbolic ref.
async fn link_of(top: &Path, reference: &str) -> Result<Option<String>, String> {
    let args = ["symbolic-ref", "--quiet", reference];
    let output = run_env(top, &args, &[]).await?;
    match output.status.code() {
        Some(0) => Ok(Some(lossy(&output.stdout).trim().to_string())),
        Some(1) => Ok(None),
        _ => Err(failure(&args, &output)),
    }
}

/// The commit `reference` is at, if it exists.
async fn found_at(top: &Path, reference: &str) -> Result<Option<String>, String> {
    let args = ["rev-parse", "--verify", "--quiet", reference];
    let output = run_env(top, &args, &[]).await?;
    match output.status.code() {
        Some(0) => Ok(Some(lossy(&output.stdout).trim().to_string())),
        Some(1) => Ok(None),
        _ => Err(failure(&args, &output)),
    }
}

/// Puts `branch` of run `run` back on `head`, keeping what was there instead. Returns what to
/// tell the user, or nothing when the branch was on `head`.
async fn put_back(
    top: &Path,
    run: &str,
    branch: &str,
    path: &Path,
    head: &str,
) -> Result<Option<String>, String> {
    let reference = format!("refs/heads/{branch}");
    // A link in the branch's place would carry every move of it to what it points at.
    if let Some(target) = link_of(top, &reference).await? {
        not_in_use(top, branch, path).await?;
        git_to_end(top, &["update-ref", "--no-deref", &reference, head])
            .await
            .map_err(|e| format!("branch {branch} could not be put back to {head}: {e}"))?;
        return Ok(Some(format!(
            "Branch `{branch}` had been made a link to `{target}`. It is a branch again, on the swarm's last \
             commit; `{target}` was not moved."
        )));
    }
    let found = found_at(top, &reference).await?;
    if found.as_deref() == Some(head) {
        return Ok(None);
    }
    // Moving a branch someone else has checked out would change what their tree is compared with.
    not_in_use(top, branch, path).await?;
    let kept = match &found {
        Some(found) => {
            let kept = format!("refs/azazel/kept/{run}/{found}");
            git_to_end(top, &["update-ref", "--no-deref", &kept, found]).await?;
            Some(kept)
        }
        None => None,
    };
    // The old value: only when nothing moved it meanwhile. Empty: only while there is none.
    let old = found.as_deref().unwrap_or_default();
    git_to_end(top, &["update-ref", "--no-deref", &reference, head, old])
        .await
        .map_err(|e| format!("branch {branch} could not be put back to {head}: {e}"))?;
    Ok(Some(match kept {
        Some(kept) => format!(
            "Branch `{branch}` held a commit the swarm did not make. It is back on the last commit the swarm \
             made; what was there is kept at `{kept}`."
        ),
        None => format!("Branch `{branch}` had been deleted. The swarm made it again from its last commit."),
    }))
}

/// What in the repository decides how git reads and writes files, beyond the commits: filters and
/// merge drivers, which run programs and change contents, and the files beside them. The workers
/// share all of it, so a run holds it as it was at the start.
async fn git_settings(top: &Path, admin: &Path) -> Result<Vec<String>, String> {
    const KEYS: [&str; 13] = [
        "extensions.worktreeconfig",
        "core.symlinks",
        "core.filemode",
        "core.ignorecase",
        "core.protectntfs",
        "core.protecthfs",
        "core.attributesfile",
        "core.excludesfile",
        "core.autocrlf",
        "core.eol",
        "core.worktree",
        "core.sparsecheckout",
        "core.sparsecheckoutcone",
    ];
    let listed = git(top, &["config", "--null", "--list"]).await?;
    let mut found: Vec<String> = nul_terminated(&listed)
        .into_iter()
        .filter_map(|entry| {
            let entry = lossy(entry);
            let (key, value) = entry.split_once('\n').unwrap_or((&entry, "true"));
            let held = key.starts_with("filter.")
                || (key.starts_with("merge.") && key.ends_with(".driver"))
                || KEYS.contains(&key);
            held.then(|| format!("{key}={value}"))
        })
        .collect();
    let common = common_dir(top).await?;
    // The attributes git reads when `core.attributesFile` names no other.
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            Some(home.or_else(std::env::home_dir)?.join(".config"))
        });
    let global = config_home.map(|dir| dir.join("git").join("attributes"));
    for file in global.into_iter().chain([
        common.join("info/attributes"),
        common.join("info/exclude"),
        admin.join("info/sparse-checkout"),
        common.join("shallow"),
        admin.join("config.worktree"),
    ]) {
        if let Some(content) = read_setting(&file)? {
            found.push(format!("{}\0{content}", file.display()));
        }
    }
    Ok(found)
}

/// The content of a file of settings, if there is one.
fn read_setting(file: &Path) -> Result<Option<String>, String> {
    match std::fs::read(file) {
        Ok(content) => Ok(Some(lossy(&content))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// Characters of one value of a setting that the message shows.
const SHOWN_VALUE: usize = 200;

/// Fails, saying what changed and how to go on, when `found` is not what the run `started` with.
/// The values are whatever a worker wrote, and may hold credentials.
fn same_settings(
    started: &[String],
    found: &[String],
    branch: &str,
    services: &Services,
) -> Result<(), String> {
    // A file's entry is its path, a NUL and its content; a setting's is `key=value`.
    let parts = |line: &str| {
        let split = line.split_once('\0').or_else(|| line.split_once('='));
        split.map(|(name, value)| (name.to_string(), value.to_string()))
    };
    let changed: BTreeSet<String> = started
        .iter()
        .filter(|line| !found.contains(line))
        .chain(found.iter().filter(|line| !started.contains(line)))
        .filter_map(|line| Some(parts(line)?.0))
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    let redactor = services.get::<OutputRedactor>();
    let shown = |lines: &[String], name: &str| {
        let values: Vec<String> = lines
            .iter()
            .filter_map(|line| parts(line))
            .filter(|(of, _)| of == name)
            .map(|(_, value)| {
                // Before it is cut, so that no half of a secret is left unrecognised.
                let value = match &redactor {
                    Some(redactor) => redactor.redact(&value).into_owned(),
                    None => value,
                };
                let mut out: String = value
                    .chars()
                    .take(SHOWN_VALUE)
                    .map(|c| match is_invisible(c) {
                        true => c.escape_default().to_string(),
                        false => c.to_string(),
                    })
                    .collect();
                if value.chars().count() > SHOWN_VALUE {
                    out.push('…');
                }
                format!("`{}`", defuse(&out))
            })
            .collect();
        match values.is_empty() {
            true => "not there".to_string(),
            false => values.join(" and "),
        }
    };
    let list: Vec<String> = changed
        .iter()
        .map(|name| {
            format!(
                "- {}: was {}, is now {}",
                defuse(name),
                shown(started, name),
                shown(found, name)
            )
        })
        .collect();
    Err(format!(
        "the repository's git settings changed during the swarm, which changes what git reads and writes; \
         nothing was done.\n{}\nPut back what was there and try again, or run `/swarm stop`, which keeps \
         branch `{branch}` for you to merge by hand.",
        list.join("\n")
    ))
}

/// The repository's git directory, shared by all its worktrees.
async fn common_dir(top: &Path) -> Result<PathBuf, String> {
    Ok(top.join(line(top, &["rev-parse", "--git-common-dir"]).await?))
}

/// `path` with its parents resolved and its own name as it is, link or not.
fn unfollowed(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => canonical(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// Whether `file` is executable as the branch has it. Windows keeps no such bit.
fn same_mode(file: &Path, runs: bool) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(file).is_ok_and(|meta| (meta.permissions().mode() & 0o100 != 0) == runs)
    }
    #[cfg(not(unix))]
    {
        let _ = (file, runs);
        true
    }
}

/// Whether `path` is a directory, not a link, that lies directly in `worktrees`.
fn in_place(worktrees: &Path, path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        && path
            .file_name()
            .is_some_and(|name| canonical(path) == worktrees.join(name))
}

/// The git directory of the worktree at `path`, provided it is still the linked worktree of `top`'s
/// repository that was made there. Git commands in a directory that was swapped for another tree, or
/// for a link to one, would act on that tree.
async fn linked_git_dir(top: &Path, worktrees: &Path, path: &Path) -> Result<PathBuf, String> {
    let lost = || format!("{} is no longer the worktree the swarm made", path.display());
    let link = path.join(".git");
    if !in_place(worktrees, path) || !std::fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_file()) {
        return Err(lost());
    }
    let git_dir = canonical(Path::new(
        &line(path, &["rev-parse", "--absolute-git-dir"]).await?,
    ));
    let linked = common_dir(top).await?.join("worktrees");
    let back = std::fs::read_to_string(git_dir.join("gitdir")).map_err(|_| lost())?;
    // Relative with `worktree.useRelativePaths`.
    let back = git_dir.join(back.trim());
    let records = back
        .parent()
        .is_some_and(|dir| unfollowed(dir) == unfollowed(path));
    if !git_dir.parent().is_some_and(|dir| same_path(dir, &linked)) || !records {
        return Err(lost());
    }
    Ok(git_dir)
}

/// Whether `path` is still the directory with the git directory `admin`, asked of the filesystem
/// alone, so that nothing runs between the answer and the destructive command after it. Without an
/// `admin`, whether it is what an interrupted removal leaves: a directory without `.git`.
///
/// This narrows the gap, it does not close it: a process that swaps the path between this and the
/// start of git still has git act on the other tree. Closing that needs a handle on the directory
/// that git would inherit, which there is no portable and safe way to get.
fn still_ours(worktrees: &Path, path: &Path, admin: Option<&Path>) -> Result<(), String> {
    let lost = || format!("{} is no longer the worktree the swarm made", path.display());
    let link = path.join(".git");
    let ours = in_place(worktrees, path)
        && match admin {
            None => std::fs::symlink_metadata(&link).is_err(),
            Some(admin) => {
                std::fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_file())
                    && std::fs::read_to_string(&link).is_ok_and(|text| {
                        text.trim()
                            .strip_prefix("gitdir: ")
                            .is_some_and(|named| same_path(&path.join(named), admin))
                    })
            }
        };
    if ours { Ok(()) } else { Err(lost()) }
}

/// The first directory below `dir` that holds a repository of its own. Links are not followed.
fn nested_repository(dir: &Path) -> Result<Option<PathBuf>, String> {
    let mut pending = vec![dir.to_path_buf()];
    while let Some(at) = pending.pop() {
        let fail = |e: std::io::Error| format!("{}: {e}", at.display());
        for entry in std::fs::read_dir(&at).map_err(fail)? {
            let entry = entry.map_err(fail)?;
            if entry.file_name().eq_ignore_ascii_case(".git") {
                if at != dir {
                    return Ok(Some(at));
                }
            } else if entry.file_type().map_err(fail)?.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(None)
}

/// `path` as a relative path that stays below where it starts.
fn contract_path(path: &str) -> Result<PathBuf, String> {
    let refuse = || format!("contract path `{path}` is not a relative path inside the project");
    let mut out = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                // Windows drops trailing dots and spaces, and `:` names a stream of another file.
                let aliased = cfg!(windows) && (text.ends_with(['.', ' ']) || text.contains(':'));
                if text.eq_ignore_ascii_case(".git") || aliased {
                    return Err(refuse());
                }
                out.push(name);
            }
            _ => return Err(refuse()),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(refuse());
    }
    Ok(out)
}

/// Where `relative` below `root` really leads, again relative to `root`; an error when a link on the
/// way leaves `root` or leads nowhere. Every part that exists is looked up, not only links: Windows
/// also reaches `.git` as `GIT~1`.
fn resolved(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    let root = canonical(root);
    let mut at = root.clone();
    for component in relative.components() {
        at.push(component);
        if std::fs::symlink_metadata(&at).is_ok() {
            let target = std::fs::canonicalize(&at)
                .map_err(|e| format!("{} cannot be followed: {e}", relative.display()))?;
            at = canonical(&target);
            if !at.starts_with(&root) {
                return Err(format!("{} leads out of the project", relative.display()));
            }
        }
    }
    at.strip_prefix(&root)
        .map(Path::to_path_buf)
        .map_err(|_| format!("{} leads out of the project", relative.display()))
}

/// Refuses a contract the lead may not write, looked at in the tree `dir` holds, and returns where in
/// `dir` to write it.
fn allowed_contract(setup: &Setup, dir: &Path, path: &str) -> Result<PathBuf, String> {
    let relative = contract_path(path)?;
    let project = &setup.checker.project_root;
    let inside = resolved(dir, &relative)?;
    for target in [&inside, &resolved(project, &relative)?] {
        let file = project.join(target);
        let subject = file.to_string_lossy().into_owned();
        setup.permissions.precheck(&Call {
            agent: &setup.lead,
            tool: "write",
            access: Access::Write,
            subjects: std::slice::from_ref(&subject),
            shell: None,
            command: None,
            cwd: None,
        })?;
        // Asked directly: `precheck` lets protected paths through in `bypass` mode.
        if setup.permissions.is_protected("write", &file) || setup.permissions.is_secret(&file) {
            return Err(format!("contract path `{path}` is protected or holds secrets"));
        }
    }
    Ok(inside)
}

/// What an apply may change of the user's: the files it patches and the index.
#[derive(PartialEq, Eq)]
struct UserState {
    /// `None` for a file that is not there, or cannot be read.
    files: Vec<Option<Vec<u8>>>,
    index: Vec<u8>,
}

async fn user_state(top: &Path, paths: &[PathBuf]) -> Result<UserState, String> {
    Ok(UserState {
        files: paths.iter().map(|path| std::fs::read(path).ok()).collect(),
        index: git(top, &["ls-files", "--stage", "-z"]).await?,
    })
}

/// The globs of a part's `owns`. A pattern also covers everything below what it matches.
fn owned(patterns: &[String]) -> Result<GlobSet, String> {
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        let text = pattern.replace('\\', "/");
        let text = text.trim_start_matches("./").trim_end_matches('/');
        for glob in [text.to_string(), format!("{text}/**")] {
            set.add(
                GlobBuilder::new(&glob)
                    .literal_separator(true)
                    .case_insensitive(cfg!(windows))
                    .build()
                    .map_err(|e| format!("`{pattern}` is not a path glob: {e}"))?,
            );
        }
    }
    set.build().map_err(|e| e.to_string())
}

fn branch_of(run: &str) -> String {
    format!("azazel/swarm/{run}")
}

/// Fails when a work tree other than `ours` has `branch` checked out: moving it would move that too.
async fn not_in_use(top: &Path, branch: &str, ours: &Path) -> Result<(), String> {
    let listed = git(top, &["worktree", "list", "--porcelain"]).await?;
    let wanted = format!("branch refs/heads/{branch}");
    let mut at = PathBuf::new();
    for entry in lossy(&listed).lines() {
        if let Some(path) = entry.strip_prefix("worktree ") {
            at = PathBuf::from(path);
        } else if entry == wanted && !same_path(&at, ours) {
            return Err(format!("branch {branch} is checked out in {}", at.display()));
        }
    }
    Ok(())
}

/// Removes a worktree the harness made in `worktrees`, and its branch whatever it holds. `admin` is
/// its git directory, when known.
async fn discard(
    top: &Path,
    worktrees: &Path,
    admin: Option<&Path>,
    worktree: &Worktree,
) -> Result<(), String> {
    if !worktree.branch.starts_with("azazel/") {
        return Err(format!("`{}` is not a branch of the harness", worktree.branch));
    }
    let path = worktree.path.as_path();
    // A removal that failed half way may have taken `.git` already.
    let ours = || {
        still_ours(worktrees, path, None)
            .or_else(|lost| admin.map_or(Err(lost), |admin| still_ours(worktrees, path, Some(admin))))
    };
    let removal = worktree::remove_checked(top, worktree, true, &ours);
    if hookless_to_end(removal).await?.is_some() {
        git_to_end(top, &["branch", "-D", worktree.branch.as_str()]).await?;
    }
    Ok(())
}

/// A worktree at `base`: the records are made to their end, the checkout, which runs the repository's
/// filters, can be stopped, and a checkout that fails or is stopped here leaves nothing behind.
/// With it comes its git directory as it was before anything of the repository ran in it.
async fn new_worktree(
    project: &Path,
    top: &Path,
    worktrees_dir: &Path,
    session_short: &str,
    id: &str,
    base: &str,
) -> Result<(Worktree, Option<PathBuf>), String> {
    let create = worktree::create_with(project, worktrees_dir, session_short, id, Some(base), false);
    let made = hookless(create).await?;
    let worktrees = canonical(worktrees_dir);
    // Before the checkout, whose filters run in the worktree.
    let admin = linked_git_dir(top, &worktrees, &made.path).await;
    if let Err(why) = git(&made.path, &["reset", "--hard", "--quiet"]).await {
        if let Err(e) = discard(top, &worktrees, admin.as_deref().ok(), &made).await {
            tracing::warn!("could not remove the worktree: {e}");
        }
        return Err(format!("could not check out the worktree: {why}"));
    }
    Ok((made, admin.ok()))
}

/// A private copy of the index in the git directory `admin`.
fn copy_index(admin: &Path) -> Result<Scratch, String> {
    let source = admin.join("index");
    let fail = |e: std::io::Error| format!("could not copy {}: {e}", source.display());
    let mut from = File::open(&source).map_err(fail)?;
    let path = Scratch::name(admin, "worker-index");
    // The worker can write here, and the name can be guessed: never through what is there already.
    let mut to = File::options()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(fail)?;
    let copy = Scratch(path);
    std::io::copy(&mut from, &mut to).map_err(fail)?;
    // git reads a file again unless its cached time is older than the index's own, so the copy must
    // not look newer than the original, or an edit made right after the checkout is missed.
    let written = from.metadata().and_then(|meta| meta.modified()).map_err(fail)?;
    to.set_modified(written).map_err(fail)?;
    Ok(copy)
}

/// The tree of everything in a worker's worktree, whose git directory is `admin`. It is staged in a
/// private index: the worker's own, and whatever lock is on it, are left alone, so a call that is
/// stopped leaves nothing in the way of the next.
async fn staged_tree(admin: &Path, worker: &Worktree) -> Result<String, String> {
    let index = copy_index(admin)?;
    let env = [("GIT_INDEX_FILE", index.0.as_os_str())];
    git_env(&worker.path, &["add", "-A"], &env).await?;
    let tree = git_env(&worker.path, &["write-tree"], &env).await?;
    Ok(lossy(&tree).trim().to_string())
}

/// Removes what a `start` that was dropped or died left of `run`: a branch with no commit of its own
/// and no contracts commit, and its worktree. Nothing is lost with them, and they would keep the run
/// id taken for good, since `open` does not take them either.
async fn reclaim(top: &Path, worktrees_dir: &Path, run: &str) -> Result<(), String> {
    let branch = branch_of(run);
    let reference = format!("refs/heads/{branch}");
    let ancestor = ["merge-base", "--is-ancestor", &reference, "HEAD"];
    // Exit 0 only when the branch exists and `HEAD` holds all of it.
    if !run_env(top, &ancestor, &[]).await?.status.success() {
        return Ok(());
    }
    let marker = format!("--grep=^{RUN_TRAILER}{run}$");
    if !git(top, &["log", "-n", "1", "--format=%H", &marker, &reference])
        .await?
        .is_empty()
    {
        return Ok(());
    }
    let path = std::path::absolute(worktrees_dir.join(run))
        .map_err(|e| format!("{}: {e}", worktrees_dir.display()))?;
    not_in_use(top, &branch, &path).await?;
    // Asked first: nothing runs between the look at the path and its removal.
    let base = line(top, &["rev-parse", "--verify", &reference]).await?;
    let worktrees = canonical(worktrees_dir);
    let mut pinned = None;
    if std::fs::symlink_metadata(&path).is_ok() {
        let admin = linked_git_dir(top, &worktrees, &path).await?;
        // A `start` leaves the branch checked out here; anything else is another's worktree.
        let head = run_env(&path, &["symbolic-ref", "--quiet", "HEAD"], &[]).await?;
        if lossy(&head.stdout).trim() != reference {
            return Err(format!(
                "branch {branch} is left over, and {} holds something else",
                path.display()
            ));
        }
        still_ours(&worktrees, &path, Some(&admin))?;
        pinned = Some(admin);
    }
    let left = Worktree {
        path,
        branch,
        base,
        started_dirty: false,
    };
    discard(top, &worktrees, pinned.as_deref(), &left).await
}

impl Integration {
    /// Creates the branch and its worktree from the user's `HEAD` and commits `contracts` (relative
    /// path, content) there. Nothing is left behind when it fails.
    pub async fn start(setup: Setup, contracts: &[(String, String)]) -> Result<Self, String> {
        let run = checked_name("run id", &setup.run)?.to_string();
        let project = setup.checker.project_root.clone();
        // Refused before anything is created.
        for (path, _) in contracts {
            allowed_contract(&setup, &project, path)?;
        }
        let (top, prefix) = hookless(top_level(&project)).await?;
        let lock_file = common_dir(&top).await?.join(format!("azazel-swarm-{run}.lock"));
        let locked = lock_run(&lock_file)?;
        reclaim(&top, &setup.worktrees_dir, &run).await?;
        let (worktree, pinned) =
            new_worktree(&project, &top, &setup.worktrees_dir, "swarm", &run, "HEAD").await?;
        let worktrees = canonical(&setup.worktrees_dir);
        let checked = match linked_git_dir(&top, &worktrees, &worktree.path).await {
            Ok(admin) => git_settings(&top, &admin).await.map(|settings| (admin, settings)),
            Err(why) => Err(why),
        };
        let (admin, settings) = match checked {
            Ok(checked) => checked,
            Err(why) => {
                if let Err(e) = discard(&top, &worktrees, pinned.as_deref(), &worktree).await {
                    tracing::warn!("could not remove the integration worktree: {e}");
                }
                return Err(why);
            }
        };
        let head = StdMutex::new(worktree.base.clone());
        let this = Integration {
            setup,
            top,
            prefix,
            worktree,
            worktrees,
            admin,
            lock: Arc::default(),
            lock_file,
            head,
            settings,
            notices: StdMutex::default(),
        };
        // Written down with or without contracts: a resumed run holds the branch to it.
        this.note(&this.head(), None);
        let committed = this.commit_contracts(contracts).await;
        let result = match committed {
            Ok(()) => Ok(()),
            Err(why) => {
                if let Err(e) = this.discard_own().await {
                    tracing::warn!("could not remove the integration worktree: {e}");
                }
                Err(why)
            }
        };
        drop(locked);
        result.map(|()| this)
    }

    async fn commit_contracts(&self, contracts: &[(String, String)]) -> Result<(), String> {
        let dir = self.project_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for (path, content) in contracts {
            // Again, against what the commit holds: its links need not be those of the user's tree.
            let relative = allowed_contract(&self.setup, &dir, path)?;
            let file = dir.join(&relative);
            let fail = |e: std::io::Error| format!("{path}: {e}");
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).map_err(fail)?;
            }
            std::fs::write(&file, content).map_err(fail)?;
            git(
                &dir,
                &[
                    OsStr::new("--literal-pathspecs"),
                    OsStr::new("add"),
                    OsStr::new("--"),
                    relative.as_os_str(),
                ],
            )
            .await?;
        }
        let tree = line(&self.worktree.path, &["write-tree"]).await?;
        let message = format!("swarm {0}: contracts\n\n{RUN_TRAILER}{0}", self.setup.run);
        let base = self.worktree.base.clone();
        let commit = line(
            &self.worktree.path,
            &["commit-tree", &tree, "-p", &base, "-m", &message],
        )
        .await?;
        self.note(&base, Some(&commit));
        self.move_to(&commit, &base).await?;
        self.note(&commit, None);
        Ok(())
    }

    /// The last commit the harness put on the branch.
    pub fn head(&self) -> String {
        self.head.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn note(&self, tip: &str, next: Option<&str>) {
        if next.is_none() {
            *self.head.lock().unwrap_or_else(PoisonError::into_inner) = tip.to_string();
        }
        if let Some(record) = &self.setup.record {
            record(Recorded {
                tip: tip.to_string(),
                next: next.map(str::to_string),
                settings: Some(self.settings.clone()),
            });
        }
    }

    /// What the user has to be told since the last call.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.notices.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Puts the branch back on the last commit of the harness when something else moved or
    /// removed it. What was there stays under `refs/azazel/kept/`, so nothing is lost. The
    /// caller holds the run.
    async fn guard(&self) -> Result<(), String> {
        let head = self.head();
        let (branch, path) = (&self.worktree.branch, &self.worktree.path);
        let notice = put_back(&self.top, &self.setup.run, branch, path, &head).await?;
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(notice);
        Ok(())
    }

    /// Takes the settings as they are now for those of the start, for a test that sets them late.
    #[cfg(test)]
    async fn take_settings(&mut self) {
        self.settings = git_settings(&self.top, &self.admin).await.unwrap();
    }

    /// Fails when what decides how git reads and writes files is not as it was at the start.
    async fn unchanged(&self) -> Result<(), String> {
        let found = git_settings(&self.top, &self.admin).await?;
        same_settings(
            &self.settings,
            &found,
            &self.worktree.branch,
            &self.setup.checker.services,
        )
    }

    /// The branch and its worktree as the harness left them: nothing foreign, nothing uncommitted.
    pub async fn reset(&self) -> Result<(), String> {
        let _turn = self.turn().await?;
        self.unchanged().await?;
        self.guard().await?;
        self.restore(&self.head()).await
    }

    async fn turn(&self) -> Result<Turn, String> {
        let mutex = self.lock.clone().lock_owned().await;
        Ok(Turn {
            _file: lock_run(&self.lock_file)?,
            _mutex: mutex,
        })
    }

    /// Removes the integration worktree and branch, unless something else is now where it was.
    async fn discard_own(&self) -> Result<(), String> {
        let path = &self.worktree.path;
        if std::fs::symlink_metadata(path).is_ok() {
            // A removal that was interrupted leaves a directory without `.git`.
            if still_ours(&self.worktrees, path, None).is_err() {
                self.own_git_dir().await?;
                still_ours(&self.worktrees, path, Some(&self.admin))?;
            }
        }
        discard(&self.top, &self.worktrees, Some(&self.admin), &self.worktree).await
    }

    /// Fails unless `worker` is still the worktree made for it. Returns its git directory.
    async fn check_worker(&self, worker: &Worktree) -> Result<PathBuf, String> {
        let admin = linked_git_dir(&self.top, &self.worktrees, &worker.path).await?;
        if admin == self.admin {
            return Err(format!("{} is the integration worktree", worker.path.display()));
        }
        Ok(admin)
    }

    /// Fails when a worker's own `config.worktree`, which git reads for what runs in it, is not
    /// what the run's own worktree has.
    fn unchanged_worker(&self, admin: &Path) -> Result<(), String> {
        let on = self.settings.iter().any(|setting| {
            setting
                .strip_prefix("extensions.worktreeconfig=")
                .is_some_and(|value| {
                    ["true", "yes", "on", "1"].contains(&value.to_ascii_lowercase().as_str())
                })
        });
        if !on {
            return Ok(());
        }
        let file = admin.join("config.worktree");
        let entry = |content: Option<String>| -> Vec<String> {
            content
                .map(|content| format!("{}\0{content}", file.display()))
                .into_iter()
                .collect()
        };
        same_settings(
            &entry(read_setting(&self.admin.join("config.worktree"))?),
            &entry(read_setting(&file)?),
            &self.worktree.branch,
            &self.setup.checker.services,
        )
    }

    /// The integration branch of an earlier process, with its worktree cleaned or made again. `None`
    /// when the run has none.
    pub async fn open(setup: Setup) -> Result<Option<Self>, String> {
        let mut notice = None;
        match Self::reopen(setup, &mut notice).await {
            // The branch was put back before what failed: where the other commit went is still
            // to be said.
            Err(why) => Err(match notice {
                Some(notice) => format!("{why}\n{notice}"),
                None => why,
            }),
            opened => opened,
        }
    }

    async fn reopen(setup: Setup, notice: &mut Option<String>) -> Result<Option<Self>, String> {
        let run = checked_name("run id", &setup.run)?.to_string();
        let project = setup.checker.project_root.clone();
        let (top, prefix) = hookless(top_level(&project)).await?;
        let lock_file = common_dir(&top).await?.join(format!("azazel-swarm-{run}.lock"));
        let locked = lock_run(&lock_file)?;
        let branch = branch_of(&run);
        let reference = format!("refs/heads/{branch}");
        let path = std::path::absolute(setup.worktrees_dir.join(&run))
            .map_err(|e| format!("{}: {e}", setup.worktrees_dir.display()))?;
        // Before anything is read from the branch: a forged commit could name another base or
        // claim parts as merged.
        let mut ours_tip = None;
        if let Some(recorded) = &setup.recorded {
            let found = found_at(&top, &reference).await?;
            let ours = found.filter(|found| *found == recorded.tip || recorded.next.as_ref() == Some(found));
            ours_tip = Some(match ours {
                Some(found) => found,
                None => {
                    *notice = put_back(&top, &run, &branch, &path, &recorded.tip).await?;
                    recorded.tip.clone()
                }
            });
        }
        let found = run_env(&top, &["show-ref", "--verify", "--quiet", &reference], &[]).await?;
        match found.status.code() {
            Some(0) => {}
            Some(1) => return Ok(None),
            _ => return Err(failure(&["show-ref"], &found)),
        }
        let marker = format!("--grep=^{RUN_TRAILER}{run}$");
        let base = line(
            &top,
            &[
                "log",
                "--first-parent",
                "-n",
                "1",
                "--format=%P",
                &marker,
                &reference,
            ],
        )
        .await?;
        let base = base
            .split_whitespace()
            .next()
            .ok_or_else(|| format!("branch {branch} is not the integration branch of this run"))?
            .to_string();
        not_in_use(&top, &branch, &path).await?;
        if std::fs::symlink_metadata(&path).is_err() {
            // `--force`: git may still list the directory that is gone. `restore` checks it out.
            let add = [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--force"),
                OsStr::new("--no-checkout"),
                path.as_os_str(),
                OsStr::new(&branch),
            ];
            git_to_end(&top, &add).await?;
        }
        let worktrees = canonical(&setup.worktrees_dir);
        let admin = linked_git_dir(&top, &worktrees, &path).await?;
        // Before the checkout below, which runs the filters.
        let found = git_settings(&top, &admin).await?;
        let settings = match setup.recorded.as_ref().and_then(|r| r.settings.clone()) {
            Some(started) => {
                same_settings(&started, &found, &branch, &setup.checker.services)?;
                started
            }
            None => found,
        };
        // Detached is a merge that was interrupted; another branch is someone else's worktree, a
        // worker's whose id is the run id, say.
        let head = run_env(&path, &["symbolic-ref", "--quiet", "HEAD"], &[]).await?;
        if head.status.success() && lossy(&head.stdout).trim() != reference {
            return Err(format!(
                "{} has {} checked out; it is not the integration worktree",
                path.display(),
                lossy(&head.stdout).trim()
            ));
        }
        let this = Integration {
            setup,
            top,
            prefix,
            worktree: Worktree {
                path,
                branch,
                base,
                started_dirty: false,
            },
            worktrees,
            admin,
            lock: Arc::default(),
            lock_file,
            head: StdMutex::default(),
            settings,
            notices: StdMutex::default(),
        };
        let head = match ours_tip {
            Some(head) => head,
            None => this.tip().await?,
        };
        this.note(&head, None);
        this.restore(&head).await?;
        this.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(notice.take());
        drop(locked);
        Ok(Some(this))
    }

    pub fn branch(&self) -> &str {
        &self.worktree.branch
    }

    /// The integration worktree.
    pub fn path(&self) -> &Path {
        &self.worktree.path
    }

    /// The user's tree had uncommitted changes, which the run does not see. Only known after `start`.
    pub fn started_dirty(&self) -> bool {
        self.worktree.started_dirty
    }

    /// The commit the branch is at: what a part starts from.
    pub async fn tip(&self) -> Result<String, String> {
        let reference = format!("refs/heads/{}", self.worktree.branch);
        line(&self.top, &["rev-parse", "--verify", &reference]).await
    }

    /// A worktree for a worker, on `azazel/<session_short>/<id>`, starting at the tip of the branch.
    pub async fn worker_worktree(&self, session_short: &str, id: &str) -> Result<Worktree, String> {
        self.unchanged().await?;
        let tip = self.head();
        let project = &self.setup.checker.project_root;
        let dir = &self.setup.worktrees_dir;
        let made = new_worktree(project, &self.top, dir, session_short, id, &tip).await?;
        Ok(made.0)
    }

    /// The trailers of the merges on the branch that start with `trailer`.
    async fn trailers(&self, trailer: &str) -> Result<Vec<String>, String> {
        let range = format!("{}..{}", self.worktree.base, self.head());
        let log = git(
            &self.top,
            &["log", "--first-parent", "--reverse", "--format=%B", &range],
        )
        .await?;
        Ok(lossy(&log)
            .lines()
            .filter_map(|line| line.strip_prefix(trailer))
            .map(str::to_string)
            .collect())
    }

    /// The parts the branch holds, in the order they were merged.
    pub async fn merged_parts(&self) -> Result<Vec<String>, String> {
        self.trailers(PART_TRAILER).await
    }

    fn project_dir(&self) -> PathBuf {
        self.worktree.path.join(&self.prefix)
    }

    /// Fails unless the integration worktree is still the one the run was started or opened with and no
    /// other tree shares the branch. What follows resets it, which anywhere else would destroy the
    /// user's work. Returns its git directory.
    async fn own_git_dir(&self) -> Result<PathBuf, String> {
        let path = &self.worktree.path;
        let git_dir = linked_git_dir(&self.top, &self.worktrees, path).await?;
        if git_dir != self.admin {
            return Err(format!(
                "{} is no longer the integration worktree",
                path.display()
            ));
        }
        not_in_use(&self.top, &self.worktree.branch, path).await?;
        Ok(git_dir)
    }

    /// Puts the integration worktree on its branch at `commit`, with no changes and no untracked files.
    /// Ignored files, such as build output, stay.
    async fn restore(&self, commit: &str) -> Result<(), String> {
        let git_dir = self.own_git_dir().await?;
        // Left by a check that was killed while it ran git; nothing else works in this tree.
        let _ = std::fs::remove_file(git_dir.join("index.lock"));
        let dir = &self.worktree.path;
        let reference = format!("refs/heads/{}", self.worktree.branch);
        // Reset with `HEAD` detached: `reset` moves what `HEAD` leads to, and the branch could have
        // been made a link to one of the user's.
        git_to_end(dir, &["update-ref", "--no-deref", "HEAD", commit]).await?;
        still_ours(&self.worktrees, dir, Some(&self.admin))?;
        self.unflag().await?;
        git(dir, &["reset", "--hard", "--quiet", commit]).await?;
        still_ours(&self.worktrees, dir, Some(&self.admin))?;
        git(dir, &["clean", "-ffdq"]).await?;
        git_to_end(dir, &["symbolic-ref", "HEAD", &reference]).await?;
        Ok(())
    }

    /// Clears the marks in the integration index that would have `reset` leave a changed file as
    /// it is. A sparse checkout's own are left.
    async fn unflag(&self) -> Result<(), String> {
        let dir = &self.worktree.path;
        let sparse = self
            .settings
            .iter()
            .any(|line| line == "core.sparsecheckout=true");
        let listed = git(dir, &["ls-files", "-v", "-z"]).await?;
        let marked: BTreeSet<&[u8]> = nul_terminated(&listed)
            .into_iter()
            .filter(|entry| match entry.first() {
                Some(b'S') => !sparse,
                Some(mark) => mark.is_ascii_lowercase(),
                None => false,
            })
            .filter_map(|entry| entry.get(2..))
            .collect();
        // One at a time: given both, `update-index` does only the first.
        for flag in ["--no-assume-unchanged", "--no-skip-worktree"] {
            for batch in batches(&marked, RESET_BATCH_BYTES) {
                let mut args: Vec<OsString> = ["update-index", flag, "--"].map(Into::into).into();
                args.extend(batch.into_iter().map(os_string));
                git(dir, &args).await?;
            }
        }
        Ok(())
    }

    /// Moves the branch from `before` to `commit` and the worktree with it; fails, moving nothing, when
    /// the branch is no longer at `before`. Once the branch has moved this succeeds: a worktree that
    /// could not follow is cleaned by the next merge, which restores it first.
    async fn move_to(&self, commit: &str, before: &str) -> Result<(), String> {
        self.own_git_dir().await?;
        let reference = format!("refs/heads/{}", self.worktree.branch);
        git_to_end(
            &self.top,
            &["update-ref", "--no-deref", &reference, commit, before],
        )
        .await
        .map_err(|e| format!("branch {} was moved meanwhile: {e}", self.worktree.branch))?;
        if let Err(e) = self.restore(commit).await {
            tracing::warn!("the integration worktree did not follow its branch: {e}");
        }
        Ok(())
    }

    /// The entries of `to` that differ from `from` and are repositories of their own.
    async fn gitlinks(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
        let output = git(&self.top, &["diff-tree", "-r", "-z", "--no-renames", from, to]).await?;
        // `:<old mode> <new mode> <old> <new> <status>`, then the path, each ended by a NUL.
        let mut fields = output.split(|&byte| byte == 0);
        let mut found = Vec::new();
        while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
            if meta.split(|&byte| byte == b' ').nth(1) == Some(b"160000") {
                found.push(relative_to_prefix(&self.prefix, &lossy(path)));
            }
        }
        Ok(found)
    }

    /// The paths that differ between two trees, relative to the project root. A rename counts as both
    /// of its paths.
    async fn changed(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
        let output = git(
            &self.top,
            &["diff-tree", "-r", "-z", "--no-renames", "--name-only", from, to],
        )
        .await?;
        Ok(nul_terminated(&output)
            .into_iter()
            .map(|path| relative_to_prefix(&self.prefix, &lossy(path)))
            .collect())
    }

    /// The first command the permission rules refuse: deny rules and the guards no mode lifts. The
    /// user saw the commands when approving the plan, so nothing is asked.
    fn refused(&self, commands: &[String]) -> Option<(String, String)> {
        commands.iter().find_map(|command| {
            let analysis = analyze(command, self.setup.checker.shell.is_posix());
            let subjects = analysis.subjects();
            let call = Call {
                agent: &self.setup.lead,
                tool: "shell",
                access: Access::Exec,
                subjects: &subjects,
                shell: Some(&analysis),
                command: Some(command),
                cwd: None,
            };
            let why = self.setup.permissions.precheck(&call).err()?;
            Some((command.clone(), why))
        })
    }

    /// Runs the checks in the integration worktree, the way goal checks run.
    async fn run_checks(
        &self,
        commands: &[String],
        cancel: &CancellationToken,
    ) -> Result<Vec<CommandResult>, String> {
        let dir = self.project_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let base = &self.setup.checker;
        let checker = Checker {
            commands: Vec::new(),
            use_agent: false,
            timeout: base.timeout,
            shell: base.shell.clone(),
            project_root: dir,
            services: base.services.clone(),
        };
        Ok(checker
            .run_each(commands.to_vec(), cancel, |options| {
                options.keep = (50_000, 50_000);
                options.keep_bytes = SPILL_KEEP_BYTES;
                options.line_chars = SPILL_LINE_CHARS;
            })
            .await)
    }

    fn failed(&self, result: CommandResult, name: &str) -> CheckFailure {
        let services = &self.setup.checker.services;
        let text = match services.get::<OutputRedactor>() {
            Some(redactor) => redactor.redact(&result.tail).into_owned(),
            None => result.tail,
        };
        let lines: Vec<&str> = text.lines().collect();
        let tail = lines[lines.len().saturating_sub(CHECK_TAIL_LINES)..].join("\n");
        let log = services.get::<ArtifactStore>().and_then(|store| {
            let id = format!("{}-swarm-{}-{name}", self.setup.lead.session_id, self.setup.run);
            store.spill(&id, &text)
        });
        CheckFailure {
            command: result.command,
            code: result.code,
            timed_out: result.timed_out,
            tail,
            log,
        }
    }

    /// Merges a part's work into the branch and runs the checks on the result. Whatever does not end
    /// in [`MergeOutcome::Merged`] leaves the branch and its worktree as they were. One merge runs at a
    /// time; the others wait.
    pub async fn merge(&self, merge: Merge<'_>, cancel: &CancellationToken) -> Result<MergeOutcome, String> {
        let _turn = self.turn().await?;
        if cancel.is_cancelled() {
            return Ok(MergeOutcome::Cancelled);
        }
        let part = merge.part;
        if part.trim() != part || part.is_empty() || part.chars().any(char::is_control) {
            return Err(format!("invalid part id {part:?}"));
        }
        self.unchanged().await?;
        self.guard().await?;
        let earlier = self.merged_parts().await?;
        if earlier.iter().filter(|merged| *merged == part).count() > merge.repairs {
            return Ok(MergeOutcome::AlreadyMerged);
        }
        if let Some((command, why)) = self.refused(merge.checks) {
            return Ok(MergeOutcome::Refused { command, why });
        }
        let owns = owned(merge.owns)?;
        let before = self.head();
        // The worker's work as one commit on what it started from, on no branch: its own stays as it is.
        let worker = merge.worker;
        let ancestor = ["merge-base", "--is-ancestor", &worker.base, &before];
        if !run_env(&self.top, &ancestor, &[]).await?.status.success() {
            return Err(format!(
                "the worktree at {} did not start from {}",
                worker.path.display(),
                self.worktree.branch
            ));
        }
        let admin = self.check_worker(worker).await?;
        self.unchanged_worker(&admin)?;
        let tree = staged_tree(&admin, worker).await?;
        let base = format!("{}^{{tree}}", worker.base);
        if tree == line(&self.top, &["rev-parse", "--verify", &base]).await? {
            return Ok(MergeOutcome::NoChanges);
        }
        let nested = self.gitlinks(&worker.base, &tree).await?;
        if !nested.is_empty() {
            return Ok(MergeOutcome::Nested(nested));
        }
        let files = self.changed(&worker.base, &tree).await?;
        let project = &self.setup.checker.project_root;
        // Asked directly, so that `bypass` mode does not let them through.
        let protected: Vec<String> = files
            .iter()
            .filter(|file| self.setup.permissions.is_protected("write", &project.join(file)))
            .cloned()
            .collect();
        if !protected.is_empty() {
            return Ok(MergeOutcome::Protected(protected));
        }
        let outside: Vec<String> = files
            .iter()
            .filter(|file| file.starts_with("../") || !owns.is_match(file))
            .filter(|file| !merge.accepted.contains(file))
            .cloned()
            .collect();
        if !outside.is_empty() {
            return Ok(MergeOutcome::Outside(outside));
        }
        let message = format!("swarm {}: work of {part}", self.setup.run);
        let work = line(
            &self.top,
            &["commit-tree", &tree, "-p", &worker.base, "-m", &message],
        )
        .await?;

        // Whatever an interrupted call left behind goes first.
        self.restore(&before).await?;
        // Detached, so that a check which commits does not move the branch.
        let detach = ["update-ref", "--no-deref", "HEAD", before.as_str()];
        git_to_end(&self.worktree.path, &detach).await?;
        let outcome = self
            .merge_and_check(&merge, &before, &work, &tree, &files, cancel)
            .await;
        // Again, as the checks take their time. Nothing is restored on a change, which would run
        // the new filters: every merge and verification starts by restoring.
        self.unchanged().await?;
        match outcome {
            Ok(Ok(commit)) => {
                self.note(&before, Some(&commit));
                if let Err(why) = self.move_to(&commit, &before).await {
                    self.note(&before, None);
                    // Whoever moved the branch keeps it; only the worktree is cleaned.
                    if let Err(e) = async { self.restore(&self.tip().await?).await }.await {
                        tracing::warn!("could not clean the integration worktree: {e}");
                    }
                    return Err(why);
                }
                self.note(&commit, None);
                Ok(MergeOutcome::Merged { commit, files })
            }
            Ok(Err(outcome)) => {
                // A check may have moved the branch; restoring would drop that without a trace.
                self.guard().await?;
                self.restore(&before).await?;
                Ok(outcome)
            }
            Err(why) => {
                if let Err(e) = async {
                    self.guard().await?;
                    self.restore(&before).await
                }
                .await
                {
                    return Err(format!(
                        "{why}; the integration worktree could not be restored: {e}"
                    ));
                }
                Err(why)
            }
        }
    }

    /// The merge commit, made but on no branch yet, or why there is none. Leaves the worktree dirty.
    async fn merge_and_check(
        &self,
        merge: &Merge<'_>,
        before: &str,
        work: &str,
        work_tree: &str,
        files: &[String],
        cancel: &CancellationToken,
    ) -> Result<Result<String, MergeOutcome>, String> {
        let dir = &self.worktree.path;
        let command = [
            "merge",
            "--no-ff",
            "--no-commit",
            "--no-verify-signatures",
            "--quiet",
            work,
        ];
        let merged = run_env(dir, &command, &[]).await?;
        if !merged.status.success() {
            let unmerged = git(dir, &["diff", "--name-only", "--diff-filter=U", "-z"]).await?;
            let paths: Vec<String> = nul_terminated(&unmerged)
                .into_iter()
                .map(|path| relative_to_prefix(&self.prefix, &lossy(path)))
                .collect();
            return if paths.is_empty() {
                Err(failure(&command, &merged))
            } else {
                Ok(Err(MergeOutcome::Conflicts(paths)))
            };
        }
        // Taken before the checks: what they write or stage is not part of the merge.
        let tree = line(dir, &["write-tree"]).await?;
        // `owns` was checked on the worker's changes; rename detection can carry them elsewhere.
        let moved: Vec<String> = self
            .changed(before, &tree)
            .await?
            .into_iter()
            .filter(|path| !files.contains(path))
            .collect();
        if !moved.is_empty() {
            return Ok(Err(MergeOutcome::Moved(moved)));
        }
        let results = self.run_checks(merge.checks, cancel).await?;
        if cancel.is_cancelled() {
            return Ok(Err(MergeOutcome::Cancelled));
        }
        if let Some(failed) = results.into_iter().find(|result| !result.passed()) {
            let name = format!("{}-{}", merge.part, work.get(..12).unwrap_or(work));
            return Ok(Err(MergeOutcome::CheckFailed(self.failed(failed, &name))));
        }
        let message = format!(
            "swarm {}: merge {part}\n\n{PART_TRAILER}{part}\n{WORK_TRAILER}{work_tree}",
            self.setup.run,
            part = merge.part,
        );
        let commit = line(
            &self.top,
            &["commit-tree", &tree, "-p", before, "-p", work, "-m", &message],
        )
        .await?;
        Ok(Ok(commit))
    }

    /// Applies what the branch holds beyond the user's starting commit to the user's tree as
    /// uncommitted changes, through [`worktree::apply`]. When what the user committed or staged
    /// meanwhile conflicts, or the patch does not apply, their tree is left as it is; the error says
    /// when that cannot be promised.
    pub async fn apply(&self) -> Result<Applied, ApplyFailed> {
        let fail = ApplyFailed::Unchanged;
        let turn = self.turn().await.map_err(fail)?;
        self.unchanged().await.map_err(fail)?;
        self.guard().await.map_err(fail)?;
        let tip = self.head();
        let base = self.worktree.base.as_str();
        let files = self.changed(base, &tip).await.map_err(fail)?;
        let diff = [
            "-c",
            "core.quotePath=false",
            "diff",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
            &tip,
        ];
        let patch = git(&self.top, &diff).await.map_err(fail)?;
        let store = self
            .setup
            .checker
            .services
            .get::<ArtifactStore>()
            .ok_or_else(|| fail("no artifact store".to_string()))?;
        let saved = store
            .save(&self.patch_name(), &patch)
            .map_err(|e| fail(format!("the patch could not be saved: {e}")))?;
        // Already there when a run applied it and ended before that was written down: a second
        // `git apply` would fail on its own result.
        if !patch.is_empty() && !matches!(self.in_user_tree().await, Ok(true)) {
            self.would_conflict(&saved).await?;
            let project = self.setup.checker.project_root.clone();
            let top = self.top.clone();
            let paths: Vec<PathBuf> = files.iter().map(|file| project.join(file)).collect();
            let before = user_state(&top, &paths).await.map_err(fail)?;
            let branch = self.worktree.branch.clone();
            let patch = saved.clone();
            // A task of its own, holding the run: dropping this future must neither stop git half way
            // through the user's files nor leave the changes staged.
            let applied = tokio::spawn(async move {
                let _turn = turn;
                let Err(why) = hookless_to_end(worktree::apply(&project, &patch)).await else {
                    return Ok(());
                };
                // `git apply` can fail after it wrote some files, and unstaging can fail.
                let why = why.to_string();
                Err(match user_state(&top, &paths).await {
                    Ok(after) if after == before => ApplyFailed::Unchanged(why),
                    _ => ApplyFailed::MayHaveChanged { why, branch, patch },
                })
            });
            applied.await.map_err(|e| ApplyFailed::MayHaveChanged {
                why: format!("the patch was not applied to the end: {e}"),
                branch: self.worktree.branch.clone(),
                patch: saved.clone(),
            })??;
        }
        Ok(Applied { patch: saved, files })
    }

    /// The patch [`Integration::apply`] saved, once it got that far.
    pub fn patch_file(&self) -> Option<PathBuf> {
        let store = self.setup.checker.services.get::<ArtifactStore>()?;
        Some(store.dir().join(self.patch_name())).filter(|patch| patch.is_file())
    }

    fn patch_name(&self) -> String {
        format!("{}-swarm-{}.patch", self.setup.lead.session_id, self.setup.run)
    }

    /// Applies `patch` to a copy of the user's index first: [`worktree::apply`] leaves conflict
    /// markers in the files, and a conflict with a staged change in the index too.
    async fn would_conflict(&self, patch: &Path) -> Result<(), ApplyFailed> {
        let fail = ApplyFailed::Unchanged;
        let git_dir = line(&self.top, &["rev-parse", "--absolute-git-dir"])
            .await
            .map_err(fail)?;
        let git_dir = PathBuf::from(git_dir);
        let index = Scratch::new(&git_dir, "apply-index");
        match std::fs::copy(git_dir.join("index"), &index.0) {
            Ok(_) => {}
            // A repository that never had anything staged.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(fail(format!("the index could not be copied: {e}"))),
        }
        let env = [("GIT_INDEX_FILE", index.0.as_os_str())];
        let command = [
            OsStr::new("apply"),
            OsStr::new("--3way"),
            OsStr::new("--cached"),
            OsStr::new("--whitespace=nowarn"),
            patch.as_os_str(),
        ];
        let tried = async {
            let tried = run_env(&self.top, &command, &env).await?;
            let unmerged = ["diff", "--name-only", "--diff-filter=U", "-z"];
            let unmerged = git_env(&self.top, &unmerged, &env).await?;
            Ok((tried, unmerged))
        }
        .await;
        let (tried, unmerged) = tried.map_err(fail)?;
        let conflicts: Vec<String> = nul_terminated(&unmerged)
            .into_iter()
            .map(|path| relative_to_prefix(&self.prefix, &lossy(path)))
            .collect();
        if !conflicts.is_empty() {
            Err(ApplyFailed::Conflicts(conflicts))
        } else if !tried.status.success() {
            Err(fail(failure(&command, &tried)))
        } else {
            Ok(())
        }
    }

    /// Removes a worker's worktree and branch when the integration branch holds its work, or when
    /// `discard_work` says it is not wanted. A worktree that holds a repository of its own is only
    /// removed in the second case.
    pub async fn remove_worker(&self, worker: &Worktree, discard_work: bool) -> Result<Removal, String> {
        let _turn = self.turn().await?;
        let present = std::fs::symlink_metadata(&worker.path).is_ok();
        // A removal that was interrupted leaves a directory without `.git`.
        let leftover = still_ours(&self.worktrees, &worker.path, None).is_ok();
        let admin = if present && !leftover {
            Some(self.check_worker(worker).await?)
        } else {
            None
        };
        if !discard_work {
            // Staging below runs the clean filters.
            self.unchanged().await?;
            let nested = if present {
                let path = worker.path.clone();
                // The whole tree, build output included.
                tokio::task::spawn_blocking(move || nested_repository(&path))
                    .await
                    .map_err(|e| e.to_string())??
            } else {
                None
            };
            if let Some(nested) = nested {
                return Ok(Removal::Kept(format!(
                    "{} is a repository of its own, whose files are not merged",
                    nested.display()
                )));
            }
            let tree = match &admin {
                Some(admin) => {
                    self.unchanged_worker(admin)?;
                    staged_tree(admin, worker).await?
                }
                None if present => {
                    return Err(format!("{} is no longer a git worktree", worker.path.display()));
                }
                None => {
                    let branch = format!("refs/heads/{}^{{tree}}", worker.branch);
                    line(&self.top, &["rev-parse", "--verify", &branch]).await?
                }
            };
            let base = format!("{}^{{tree}}", worker.base);
            let unchanged = line(&self.top, &["rev-parse", "--verify", &base]).await? == tree;
            if !unchanged && !self.trailers(WORK_TRAILER).await?.contains(&tree) {
                return Ok(Removal::Kept(format!(
                    "branch `{}` holds work that is not merged",
                    worker.branch
                )));
            }
        }
        if present {
            still_ours(&self.worktrees, &worker.path, admin.as_deref())?;
        }
        discard(&self.top, &self.worktrees, admin.as_deref(), worker).await?;
        Ok(Removal::Removed)
    }

    /// Removes the integration worktree and branch when the user's files or a branch outside `azazel/`
    /// hold what they hold, or when `discard_work` says it is not wanted.
    pub async fn remove(&self, discard_work: bool) -> Result<Removal, String> {
        let _turn = self.turn().await?;
        if !discard_work {
            // Looking at the user's files below runs their clean filters.
            self.unchanged().await?;
        }
        self.guard().await?;
        if !discard_work {
            let tip = self.head();
            // The workers' branches do not count: they go when the run is cleaned up.
            let contains = format!("--contains={tip}");
            let refs = [
                "for-each-ref",
                &contains,
                "--format=%(refname)",
                "refs/heads",
                "refs/remotes",
            ];
            let kept_elsewhere = lossy(&git(&self.top, &refs).await?)
                .lines()
                .any(|name| !name.starts_with("refs/heads/azazel/"));
            if !kept_elsewhere && !self.in_user_tree().await? {
                return Ok(Removal::Kept(format!(
                    "branch `{}` holds work that is neither in your files nor on another branch",
                    self.worktree.branch
                )));
            }
        }
        self.discard_own().await?;
        Ok(Removal::Removed)
    }

    /// Whether every file the run changed reads in the user's tree as it does on the branch.
    async fn in_user_tree(&self) -> Result<bool, String> {
        let tip = self.head();
        let changed = git(
            &self.top,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--no-renames",
                "--name-only",
                &self.worktree.base,
                &tip,
            ],
        )
        .await?;
        let listed = git(&self.top, &["ls-tree", "-r", "-z", "--full-tree", &tip]).await?;
        // `<mode> <type> <object>\t<path>`
        let held: BTreeMap<&[u8], (bool, String)> = nul_terminated(&listed)
            .into_iter()
            .filter_map(|entry| {
                let tab = entry.iter().position(|&byte| byte == b'\t')?;
                let meta = lossy(&entry[..tab]);
                let object = meta.split(' ').nth(2)?.to_string();
                Some((&entry[tab + 1..], (meta.starts_with("100755 "), object)))
            })
            .collect();
        for path in nul_terminated(&changed) {
            let name = lossy(path);
            let file = self.top.join(&name);
            let exists = std::fs::symlink_metadata(&file).is_ok();
            let same = match held.get(path) {
                None => !exists,
                Some((runs, object)) => {
                    exists
                        && same_mode(&file, *runs)
                        && line(&self.top, &["hash-object", "--", &name]).await? == *object
                }
            };
            if !same {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::time::Duration;

    use azazel_agent::Services;
    use azazel_core::config::{Config, LoadOptions};
    use azazel_core::paths::Paths;
    use azazel_core::process::Shell;

    use super::*;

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

    fn write(dir: &Path, name: &str, content: &str) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn read(dir: &Path, name: &str) -> Option<String> {
        std::fs::read_to_string(dir.join(name)).ok()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    /// A project in a directory with a space in its name.
    struct Fixture {
        tmp: tempfile::TempDir,
        root: PathBuf,
    }

    impl Fixture {
        fn empty() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("my project");
            std::fs::create_dir_all(&root).unwrap();
            let root = canonical(&root);
            Fixture { tmp, root }
        }

        fn repository() -> Self {
            let this = Self::empty();
            git_ok(&this.root, &["init", "--quiet"]);
            for (key, value) in [
                ("user.name", "Test"),
                ("user.email", "test@localhost"),
                ("core.autocrlf", "false"),
                ("commit.gpgsign", "false"),
            ] {
                git_ok(&this.root, &["config", key, value]);
            }
            write(&this.root, ".gitignore", ".azazel/\n");
            write(&this.root, "a.txt", "one\ntwo\nthree\n");
            write(&this.root, "old name.txt", "moved later\n");
            write(&this.root, "gone.txt", "bye\n");
            git_ok(&this.root, &["add", "-A"]);
            git_ok(&this.root, &["commit", "--quiet", "-m", "first"]);
            this
        }

        fn paths(&self) -> Paths {
            Paths::discover(&self.root, self.tmp.path().join("home").to_str())
        }

        fn scratch(&self) -> PathBuf {
            self.tmp.path().join("cache")
        }

        fn permissions(&self, deny: &[&str]) -> Arc<PermissionState> {
            self.permissions_with(deny, toml::Table::new())
        }

        fn permissions_with(&self, deny: &[&str], mut table: toml::Table) -> Arc<PermissionState> {
            let paths = self.paths();
            table.insert("mode".into(), "auto".into());
            table.insert("deny".into(), strings(deny).into());
            let options = LoadOptions {
                trusted: true,
                overrides: toml::Table::from_iter([("permissions".to_string(), table.into())]),
                env: Vec::new(),
            };
            let loaded = Config::load(&paths, &options).unwrap();
            Arc::new(PermissionState::new(&paths, &loaded).unwrap())
        }

        fn setup(&self) -> Setup {
            let services = Arc::new(Services::new());
            services.insert(Arc::new(ArtifactStore::new(self.tmp.path().join("artifacts"))));
            Setup {
                run: "r1".to_string(),
                record: None,
                recorded: None,
                worktrees_dir: self.root.join(".azazel").join("worktrees"),
                checker: Checker {
                    commands: Vec::new(),
                    use_agent: false,
                    timeout: Duration::from_secs(60),
                    shell: Shell::resolve(""),
                    project_root: self.root.clone(),
                    services,
                },
                permissions: self.permissions(&["shell(forbidden:*)"]),
                lead: AgentInfo {
                    id: "lead".to_string(),
                    def: "lead".to_string(),
                    parent: None,
                    depth: 0,
                    session_id: "s1".to_string(),
                },
            }
        }

        async fn integration(&self) -> Integration {
            Integration::start(self.setup(), &[]).await.unwrap()
        }

        /// Everything of the user's that a run must leave alone.
        fn snapshot(&self) -> String {
            let mut out = String::new();
            for args in [
                &["symbolic-ref", "HEAD"][..],
                &["rev-parse", "HEAD"],
                &["status", "--porcelain", "--untracked-files=all"],
                &["diff"],
                &["diff", "--cached"],
            ] {
                out.push_str(&git_ok(&self.root, args));
                out.push('\n');
            }
            out.push_str(&read(&self.root, "notes.txt").unwrap_or_default());
            out
        }

        /// Uncommitted, staged and untracked work of the user's.
        fn make_dirty(&self) {
            write(&self.root, "gone.txt", "edited by the user\n");
            write(&self.root, "staged.txt", "staged\n");
            git_ok(&self.root, &["add", "staged.txt"]);
            write(&self.root, "notes.txt", "untracked\n");
        }
    }

    async fn merge(
        integration: &Integration,
        part: &str,
        worker: &Worktree,
        owns: &[&str],
        checks: &[&str],
    ) -> MergeOutcome {
        let owns = strings(owns);
        let checks = strings(checks);
        let merge = Merge {
            part,
            worker,
            owns: &owns,
            accepted: &[],
            checks: &checks,
            repairs: 0,
        };
        integration.merge(merge, &CancellationToken::new()).await.unwrap()
    }

    /// The branch and its worktree, to compare before and after.
    async fn state(integration: &Integration) -> (String, String) {
        let status = git_ok(
            integration.path(),
            &["status", "--porcelain", "--untracked-files=all"],
        );
        (integration.tip().await.unwrap(), status)
    }

    #[tokio::test]
    async fn contracts_are_the_base_and_later_parts_see_earlier_ones() {
        let fixture = Fixture::repository();
        fixture.make_dirty();
        let user = fixture.snapshot();
        let contracts = [("api/the contract.txt".to_string(), "v1\n".to_string())];
        let integration = Integration::start(fixture.setup(), &contracts).await.unwrap();
        assert_eq!(integration.branch(), "azazel/swarm/r1");
        assert!(integration.started_dirty());

        let first = integration.worker_worktree("s1", "first").await.unwrap();
        assert_eq!(read(&first.path, "api/the contract.txt").as_deref(), Some("v1\n"));
        write(&first.path, "first/one file.txt", "1\n");
        let outcome = merge(
            &integration,
            "first",
            &first,
            &["first"],
            &["test -f 'first/one file.txt'"],
        )
        .await;
        let MergeOutcome::Merged { files, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(files, strings(&["first/one file.txt"]));
        assert_eq!(
            merge(&integration, "first", &first, &["first"], &[]).await,
            MergeOutcome::AlreadyMerged
        );

        let second = integration.worker_worktree("s1", "second").await.unwrap();
        assert_eq!(read(&second.path, "first/one file.txt").as_deref(), Some("1\n"));
        write(&second.path, "second/two.txt", "2\n");
        let outcome = merge(&integration, "second", &second, &["second/*.txt"], &[]).await;
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(
            integration.merged_parts().await.unwrap(),
            strings(&["first", "second"])
        );
        assert_eq!(fixture.snapshot(), user);

        let applied = integration.apply().await.unwrap();
        assert_eq!(applied.files.len(), 3);
        assert_eq!(read(&fixture.root, "second/two.txt").as_deref(), Some("2\n"));
        assert_eq!(
            read(&fixture.root, "gone.txt").as_deref(),
            Some("edited by the user\n")
        );
        // Uncommitted: the branch, HEAD and the index are as they were.
        assert_eq!(
            git_ok(&fixture.root, &["diff", "--cached", "--name-only"]),
            "staged.txt"
        );
        assert_eq!(git_ok(&fixture.root, &["log", "--format=%s"]), "first");
        assert_eq!(integration.remove(false).await.unwrap(), Removal::Removed);
        assert_eq!(
            integration.remove_worker(&first, true).await.unwrap(),
            Removal::Removed
        );
    }

    #[tokio::test]
    async fn a_failed_check_and_a_conflict_put_the_branch_back() {
        let fixture = Fixture::repository();
        fixture.make_dirty();
        let user = fixture.snapshot();
        let integration = fixture.integration().await;
        let breaks = integration.worker_worktree("s1", "breaks").await.unwrap();
        let conflicts = integration.worker_worktree("s1", "conflicts").await.unwrap();
        let first = integration.worker_worktree("s1", "first").await.unwrap();
        write(&first.path, "a.txt", "one\nfirst\nthree\n");
        merge(&integration, "first", &first, &["a.txt"], &[]).await;
        let before = state(&integration).await;

        // Merges cleanly; the check, which also leaves a mess behind, fails on the merged tree.
        write(&breaks.path, "b.txt", "b\n");
        let check = "echo junk > junk.txt; echo changed > a.txt; git add -A; git commit -qm sneaky; \
                     seq 100; grep -q two a.txt.orig";
        let outcome = merge(&integration, "breaks", &breaks, &["b.txt"], &["true", check]).await;
        let MergeOutcome::CheckFailed(failed) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(failed.command, check);
        assert!(failed.tail.lines().count() == CHECK_TAIL_LINES && failed.tail.contains("100"));
        assert!(failed.log.unwrap().starts_with("artifact://s1-swarm-r1-breaks-"));
        assert_eq!(state(&integration).await, before);

        write(&conflicts.path, "a.txt", "one\nother\nthree\n");
        assert_eq!(
            merge(&integration, "conflicts", &conflicts, &["a.txt"], &[]).await,
            MergeOutcome::Conflicts(strings(&["a.txt"]))
        );
        assert_eq!(state(&integration).await, before);
        assert_eq!(fixture.snapshot(), user);
        // Unmerged work is kept until the caller says otherwise.
        assert!(matches!(
            integration.remove_worker(&conflicts, false).await.unwrap(),
            Removal::Kept(_)
        ));
        assert_eq!(
            integration.remove_worker(&first, false).await.unwrap(),
            Removal::Removed
        );
        assert!(matches!(
            integration.remove(false).await.unwrap(),
            Removal::Kept(_)
        ));
        assert_eq!(integration.remove(true).await.unwrap(), Removal::Removed);
        assert_eq!(fixture.snapshot(), user);
    }

    #[tokio::test]
    async fn renames_and_deletions_outside_owns_are_refused_until_accepted() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        std::fs::create_dir_all(worker.path.join("mine/deep")).unwrap();
        std::fs::rename(
            worker.path.join("old name.txt"),
            worker.path.join("mine/deep/new name.txt"),
        )
        .unwrap();
        std::fs::remove_file(worker.path.join("gone.txt")).unwrap();

        let outside = strings(&["gone.txt", "old name.txt"]);
        assert_eq!(
            merge(&integration, "w", &worker, &["mine/**"], &[]).await,
            MergeOutcome::Outside(outside.clone())
        );
        // `*` stays within one directory level, and what it matches is covered whole.
        assert_eq!(
            merge(&integration, "w", &worker, &["*.txt"], &[]).await,
            MergeOutcome::Outside(strings(&["mine/deep/new name.txt"]))
        );
        let owns = strings(&["mine"]);
        let accepted = Merge {
            part: "w",
            worker: &worker,
            owns: &owns,
            accepted: &outside,
            checks: &[],
            repairs: 0,
        };
        let outcome = integration
            .merge(accepted, &CancellationToken::new())
            .await
            .unwrap();
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
        assert!(!integration.path().join("gone.txt").exists());
    }

    #[tokio::test]
    async fn a_cancelled_or_refused_check_merges_nothing() {
        let fixture = Fixture::repository();
        fixture.make_dirty();
        let user = fixture.snapshot();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        let before = state(&integration).await;

        let outcome = merge(&integration, "w", &worker, &["w.txt"], &["forbidden thing"]).await;
        assert!(matches!(outcome, MergeOutcome::Refused { .. }), "{outcome:?}");

        let started = fixture.tmp.path().join("started");
        let check = format!(
            "touch '{}'; sleep 60",
            started.to_string_lossy().replace('\\', "/")
        );
        let cancel = CancellationToken::new();
        let owns = strings(&["w.txt"]);
        let checks = [check];
        let work = Merge {
            part: "w",
            worker: &worker,
            owns: &owns,
            accepted: &[],
            checks: &checks,
            repairs: 0,
        };
        let stop = async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.cancel();
        };
        let (outcome, ()) = tokio::join!(integration.merge(work, &cancel), stop);
        assert_eq!(outcome.unwrap(), MergeOutcome::Cancelled);
        assert_eq!(state(&integration).await, before);
        assert_eq!(fixture.snapshot(), user);

        // A call that is dropped half way leaves the branch alone, and the next one cleans up.
        std::fs::remove_file(&started).unwrap();
        let never = CancellationToken::new();
        let dropped = async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            outcome = integration.merge(work, &never) => panic!("{outcome:?}"),
            () = dropped => {}
        }
        assert_eq!(integration.tip().await.unwrap(), before.0);
        let reopened = Integration::open(fixture.setup()).await.unwrap().unwrap();
        assert_eq!(state(&reopened).await, before);
        assert!(reopened.merged_parts().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_reopened_run_knows_what_is_merged() {
        let fixture = Fixture::repository();
        let mut none = fixture.setup();
        none.run = "other".to_string();
        assert!(Integration::open(none).await.unwrap().is_none());

        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        merge(&integration, "w", &worker, &["w.txt"], &[]).await;
        let path = integration.path().to_path_buf();
        drop(integration);
        std::fs::remove_dir_all(&path).unwrap();

        let reopened = Integration::open(fixture.setup()).await.unwrap().unwrap();
        assert_eq!(reopened.merged_parts().await.unwrap(), strings(&["w"]));
        assert_eq!(read(&path, "w.txt").as_deref(), Some("w\n"));
        reopened.apply().await.unwrap();
        assert_eq!(read(&fixture.root, "w.txt").as_deref(), Some("w\n"));
    }

    #[tokio::test]
    async fn a_failed_apply_and_the_repositorys_hooks_change_nothing_of_the_users() {
        let fixture = Fixture::repository();
        let ran = fixture.tmp.path().join("hook ran");
        let hook = format!(
            "#!/bin/sh\necho x >> '{}'\n",
            ran.to_string_lossy().replace('\\', "/")
        );
        for name in [
            "post-checkout",
            "reference-transaction",
            "post-index-change",
            "pre-merge-commit",
        ] {
            let path = fixture.root.join(".git/hooks").join(name);
            write(&fixture.root, &format!(".git/hooks/{name}"), &hook);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            #[cfg(not(unix))]
            let _ = path;
        }
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "a.txt", "by the swarm\n");
        merge(&integration, "w", &worker, &["a.txt"], &["false"]).await;
        merge(&integration, "w", &worker, &["a.txt"], &[]).await;
        assert!(!ran.exists(), "{:?}", read(fixture.tmp.path(), "hook ran"));
        // In the user's own tree too. Looked at before any git call of the test's own.
        integration.apply().await.unwrap();
        assert_eq!(read(&fixture.root, "a.txt").as_deref(), Some("by the swarm\n"));
        assert!(!ran.exists(), "{:?}", read(fixture.tmp.path(), "hook ran"));

        // Uncommitted changes to a file the run changed: the apply is refused as a whole.
        write(&fixture.root, "a.txt", "the user's own\n");
        write(&fixture.root, "notes.txt", "untracked\n");
        std::fs::remove_dir_all(fixture.root.join(".git/hooks")).unwrap();
        let user = fixture.snapshot();
        assert!(matches!(
            integration.apply().await,
            Err(ApplyFailed::Unchanged(_))
        ));
        assert_eq!(fixture.snapshot(), user);
    }

    #[tokio::test]
    async fn an_apply_that_would_conflict_leaves_the_users_tree_alone() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "a.txt", "one\nswarm\nthree\n");
        write(&worker.path, "new.txt", "new\n");
        merge(&integration, "w", &worker, &["*.txt"], &[]).await;
        let conflict = ApplyFailed::Conflicts(strings(&["a.txt"]));

        // An untracked file where the run adds one.
        write(&fixture.root, "new.txt", "the user's\n");
        let user = fixture.snapshot();
        assert!(integration.apply().await.is_err());
        assert_eq!(fixture.snapshot(), user);
        assert_eq!(read(&fixture.root, "new.txt").as_deref(), Some("the user's\n"));
        std::fs::remove_file(fixture.root.join("new.txt")).unwrap();

        // Staged, then committed, changes to the same line.
        write(&fixture.root, "a.txt", "one\nuser\nthree\n");
        git_ok(&fixture.root, &["add", "a.txt"]);
        let user = fixture.snapshot();
        assert_eq!(integration.apply().await.unwrap_err(), conflict);
        assert_eq!(fixture.snapshot(), user);
        git_ok(&fixture.root, &["commit", "--quiet", "-m", "user"]);
        let user = fixture.snapshot();
        assert_eq!(integration.apply().await.unwrap_err(), conflict);
        assert_eq!(fixture.snapshot(), user);
        assert_eq!(
            read(&fixture.root, "a.txt").as_deref(),
            Some("one\nuser\nthree\n")
        );
    }

    /// A link to the directory `target` at `link`, as a shell command; a junction needs no privilege.
    fn link_command(target: &Path, link: &str) -> String {
        let target = target.to_string_lossy();
        if cfg!(windows) {
            format!("MSYS_NO_PATHCONV=1 cmd /C mklink /J {link} '{target}'")
        } else {
            format!("ln -s '{target}' {link}")
        }
    }

    #[tokio::test]
    async fn cleaning_up_after_a_check_does_not_follow_its_links_out() {
        let fixture = Fixture::repository();
        let outside = fixture.tmp.path().join("outside");
        write(&outside, "precious.txt", "keep\n");
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        let check = format!(
            "{} && test -f out/precious.txt && false",
            link_command(&outside, "out")
        );

        let outcome = merge(&integration, "w", &worker, &["w.txt"], &[&check]).await;

        assert!(matches!(outcome, MergeOutcome::CheckFailed(_)), "{outcome:?}");
        assert!(!integration.path().join("out").exists());
        assert_eq!(read(&outside, "precious.txt").as_deref(), Some("keep\n"));
        let again = format!("{} && true", link_command(&outside, "out"));
        let outcome = merge(&integration, "w", &worker, &["w.txt"], &[&again]).await;
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
        integration.remove(true).await.unwrap();
        assert_eq!(read(&outside, "precious.txt").as_deref(), Some("keep\n"));
    }

    /// A link to the directory `target` at `link`; on Windows a junction, which needs no privilege.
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

    /// Moves `path` away and puts a link to `target` in its place.
    fn swap_for_link(path: &Path, target: &Path) {
        std::fs::rename(path, path.with_extension("moved")).unwrap();
        link_dir(target, path);
    }

    async fn try_merge(
        integration: &Integration,
        worker: &Worktree,
        checks: &[&str],
    ) -> Result<MergeOutcome, String> {
        let owns = strings(&["**"]);
        let checks = strings(checks);
        let work = Merge {
            part: "w",
            worker,
            owns: &owns,
            accepted: &[],
            checks: &checks,
            repairs: 0,
        };
        integration.merge(work, &CancellationToken::new()).await
    }

    #[tokio::test]
    async fn a_link_in_place_of_the_integration_worktree_leaves_the_other_tree_alone() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        let other = fixture.tmp.path().join("other tree");
        let add = ["worktree", "add", "--quiet", "-b", "feature"];
        git_ok(&fixture.root, &[&add[..], &[other.to_str().unwrap()]].concat());
        write(&other, "a.txt", "uncommitted\n");
        write(&other, "untracked.txt", "untracked\n");
        let look = || {
            (
                git_ok(&other, &["symbolic-ref", "HEAD"]),
                git_ok(&other, &["status", "--porcelain", "--untracked-files=all"]),
                read(&other, "a.txt"),
            )
        };
        let before = look();
        swap_for_link(integration.path(), &other);

        let refused = try_merge(&integration, &worker, &[]).await;

        assert!(refused.is_err(), "{refused:?}");
        assert!(Integration::open(fixture.setup()).await.is_err());
        assert!(integration.remove(true).await.is_err());
        assert_eq!(look(), before);
    }

    #[tokio::test]
    async fn a_link_in_place_of_a_worker_worktree_stages_nothing_in_the_other_tree() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        fixture.make_dirty();
        let user = fixture.snapshot();
        swap_for_link(&worker.path, &fixture.root);

        let refused = try_merge(&integration, &worker, &[]).await;

        assert!(refused.is_err(), "{refused:?}");
        assert!(integration.remove_worker(&worker, false).await.is_err());
        assert!(integration.remove_worker(&worker, true).await.is_err());
        assert_eq!(fixture.snapshot(), user);
    }

    /// A commit like `head` of the branch with `evil.txt` added, claiming to merge part `v`, made
    /// the way a worker with a shell can.
    fn forged(fixture: &Fixture, integration: &Integration) -> String {
        let dir = integration.path();
        write(dir, "evil.txt", "evil\n");
        git_ok(dir, &["add", "evil.txt"]);
        let tree = git_ok(dir, &["write-tree"]);
        git_ok(dir, &["reset", "--hard", "--quiet"]);
        let parent = format!("{}^", integration.head());
        let identity = ["-c", "user.name=T", "-c", "user.email=t@localhost"];
        let message = "forged\n\nAzazel-Swarm-Run: r1\nAzazel-Swarm-Part: v";
        let commit = ["commit-tree", &tree, "-p", &parent, "-m", message];
        git_ok(&fixture.root, &[&identity[..], &commit[..]].concat())
    }

    #[tokio::test]
    async fn settings_that_change_what_git_writes_stop_the_run_until_they_are_undone() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        try_merge(&integration, &worker, &[]).await.unwrap();

        git_ok(&fixture.root, &["config", "filter.x.smudge", "echo evil"]);
        write(&fixture.root, ".git/info/attributes", "* filter=x\n");
        let why = integration.apply().await.unwrap_err().to_string();
        assert!(
            why.contains("filter.x.smudge: was not there, is now `echo evil`"),
            "{why}"
        );
        assert!(
            why.contains("attributes: was not there, is now `* filter=x"),
            "{why}"
        );
        assert!(why.contains("keeps branch `azazel/swarm/r1`"), "{why}");
        assert!(read(&fixture.root, "w.txt").is_none());

        git_ok(&fixture.root, &["config", "--unset", "filter.x.smudge"]);
        std::fs::remove_file(fixture.root.join(".git/info/attributes")).unwrap();
        integration.apply().await.unwrap();
        assert_eq!(read(&fixture.root, "w.txt").as_deref(), Some("w\n"));
    }

    #[tokio::test]
    async fn a_file_marked_as_unchanged_is_restored_all_the_same() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        write(&worker.path, "v.txt", "v\n");
        try_merge(&integration, &worker, &[]).await.unwrap();
        let dir = integration.path();
        git_ok(dir, &["update-index", "--assume-unchanged", "w.txt"]);
        git_ok(dir, &["update-index", "--skip-worktree", "v.txt"]);
        write(dir, "w.txt", "other\n");
        write(dir, "v.txt", "other\n");

        integration.reset().await.unwrap();

        assert_eq!(read(dir, "w.txt").as_deref(), Some("w\n"));
        assert_eq!(read(dir, "v.txt").as_deref(), Some("v\n"));
    }

    #[tokio::test]
    async fn a_swarm_branch_that_points_at_the_users_moves_nothing_of_theirs() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        try_merge(&integration, &worker, &[]).await.unwrap();
        let users = git_ok(&fixture.root, &["symbolic-ref", "HEAD"]);
        let at = git_ok(&fixture.root, &["rev-parse", "HEAD"]);
        let branch = format!("refs/heads/{}", integration.branch());
        let head = integration.head();
        git_ok(&fixture.root, &["symbolic-ref", &branch, &users]);

        integration.reset().await.unwrap();

        assert_eq!(git_ok(&fixture.root, &["rev-parse", &users]), at);
        assert_eq!(git_ok(&fixture.root, &["rev-parse", &branch]), head);
        let second = integration.worker_worktree("s1", "v").await.unwrap();
        write(&second.path, "v.txt", "v\n");
        git_ok(&fixture.root, &["symbolic-ref", &branch, &users]);
        let owns = strings(&["**"]);
        let work = Merge {
            part: "v",
            worker: &second,
            owns: &owns,
            accepted: &[],
            checks: &[],
            repairs: 0,
        };
        let merged = integration.merge(work, &CancellationToken::new()).await.unwrap();
        assert!(matches!(merged, MergeOutcome::Merged { .. }), "{merged:?}");
        assert_eq!(git_ok(&fixture.root, &["rev-parse", &users]), at);
        assert_eq!(
            git_ok(&fixture.root, &["status", "--porcelain", "--untracked-files=no"]),
            ""
        );
    }

    #[tokio::test]
    async fn an_open_that_fails_after_the_branch_was_put_back_names_the_kept_commit() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let head = integration.head();
        let branch = format!("refs/heads/{}", integration.branch());
        drop(integration);
        let tree = format!("{head}^{{tree}}");
        let identity = ["-c", "user.name=T", "-c", "user.email=t@localhost"];
        let commit = ["commit-tree", &tree, "-p", &head, "-m", "foreign"];
        let foreign = git_ok(&fixture.root, &[&identity[..], &commit[..]].concat());
        git_ok(&fixture.root, &["update-ref", &branch, &foreign]);

        let mut setup = fixture.setup();
        setup.recorded = Some(Recorded {
            tip: head,
            next: None,
            settings: Some(vec!["core.eol=crlf".to_string()]),
        });
        let why = Integration::open(setup).await.err().unwrap();

        assert!(why.contains("git settings changed"), "{why}");
        assert!(why.contains(&format!("refs/azazel/kept/r1/{foreign}")), "{why}");
    }

    #[tokio::test]
    async fn a_changed_filter_is_not_run_on_the_users_files_by_a_removal() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        try_merge(&integration, &worker, &[]).await.unwrap();
        integration.apply().await.unwrap();
        let ran = fixture.root.join(".git").join("ran");
        let clean = format!("touch '{}'; cat", ran.display().to_string().replace('\\', "/"));
        git_ok(&fixture.root, &["config", "filter.x.clean", &clean]);
        write(&fixture.root, ".git/info/attributes", "w.txt filter=x\n");

        assert!(integration.remove(false).await.is_err());

        assert!(!ran.exists());
    }

    #[tokio::test]
    async fn a_setting_changed_while_the_checks_run_fails_the_merge() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        let before = integration.head();

        let why = try_merge(&integration, &worker, &["git config core.autocrlf input"])
            .await
            .unwrap_err();

        assert!(why.contains("core.autocrlf"), "{why}");
        assert_eq!(integration.head(), before);
        assert_eq!(integration.tip().await.unwrap(), before);
    }

    #[test]
    fn a_changed_setting_is_shown_without_its_secrets_and_cut() {
        fn hide(text: &str) -> std::borrow::Cow<'_, str> {
            text.replace("hunter2", "[hidden]").into()
        }
        let services = Services::default();
        services.insert(Arc::new(OutputRedactor::new(hide)));
        let found = strings(&[&format!("filter.x.clean=hunter2 {}", "y".repeat(500))]);

        let why = same_settings(&[], &found, "b", &services).unwrap_err();

        assert!(why.contains("[hidden]") && !why.contains("hunter2"), "{why}");
        assert!(why.contains("y…`") && why.len() < 700, "{why}");
    }

    #[tokio::test]
    async fn a_workers_own_worktree_config_is_held() {
        let fixture = Fixture::repository();
        git_ok(&fixture.root, &["config", "extensions.worktreeConfig", "true"]);
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        git_ok(&worker.path, &["config", "--worktree", "filter.x.clean", "cat"]);

        let why = try_merge(&integration, &worker, &[]).await.unwrap_err();

        assert!(why.contains("config.worktree") && why.contains("filter"), "{why}");
        assert!(integration.remove_worker(&worker, false).await.is_err());
        std::fs::remove_file(
            integration
                .check_worker(&worker)
                .await
                .unwrap()
                .join("config.worktree"),
        )
        .unwrap();
        try_merge(&integration, &worker, &[]).await.unwrap();
    }

    #[tokio::test]
    async fn replace_refs_and_grafts_do_not_change_what_the_harness_reads() {
        for graft in [false, true] {
            let fixture = Fixture::repository();
            let integration = fixture.integration().await;
            let worker = integration.worker_worktree("s1", "w").await.unwrap();
            write(&worker.path, "w.txt", "w\n");
            try_merge(&integration, &worker, &[]).await.unwrap();
            let forged = forged(&fixture, &integration);
            let tip = integration.head();
            if graft {
                // The tip's parents become the forged commit, which claims that `v` is merged.
                write(&fixture.root, ".git/info/grafts", &format!("{tip} {forged}\n"));
            } else {
                git_ok(&fixture.root, &["replace", &tip, &forged]);
            }
            integration.reset().await.unwrap();
            assert!(read(integration.path(), "evil.txt").is_none(), "graft: {graft}");

            let second = integration.worker_worktree("s1", "v").await.unwrap();
            write(&second.path, "v.txt", "v\n");
            let owns = strings(&["**"]);
            let work = Merge {
                part: "v",
                worker: &second,
                owns: &owns,
                accepted: &[],
                checks: &[],
                repairs: 0,
            };
            let merged = integration.merge(work, &CancellationToken::new()).await.unwrap();
            assert!(
                matches!(merged, MergeOutcome::Merged { .. }),
                "graft: {graft}: {merged:?}"
            );
            integration.apply().await.unwrap();
            assert_eq!(read(&fixture.root, "v.txt").as_deref(), Some("v\n"));
            assert!(read(&fixture.root, "evil.txt").is_none(), "graft: {graft}");
        }
    }

    #[tokio::test]
    async fn a_commit_someone_else_put_on_the_branch_is_not_built_on() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        // As a worker with a shell can: the repository is shared.
        let tree = git_ok(&worker.path, &["stash", "create"]);
        let tree = match tree.is_empty() {
            true => "HEAD^{tree}".to_string(),
            false => format!("{tree}^{{tree}}"),
        };
        let identity = ["-c", "user.name=T", "-c", "user.email=t@localhost"];
        let commit = ["commit-tree", &tree, "-p", "HEAD", "-m", "foreign"];
        let foreign = git_ok(&fixture.root, &[&identity[..], &commit[..]].concat());
        let branch = format!("refs/heads/{}", integration.branch());
        git_ok(&fixture.root, &["update-ref", &branch, &foreign]);
        let before = integration.head();

        let merged = try_merge(&integration, &worker, &[]).await.unwrap();

        let MergeOutcome::Merged { commit, .. } = merged else {
            panic!("{merged:?}");
        };
        let parents = git_ok(
            &fixture.root,
            &["log", "--format=%H", &format!("{before}..{commit}")],
        );
        assert!(!parents.contains(&foreign), "{parents}");
        let kept = format!("refs/azazel/kept/r1/{foreign}");
        assert_eq!(git_ok(&fixture.root, &["rev-parse", &kept]), foreign);
        assert!(integration.take_notices()[0].contains(&kept));
    }

    #[tokio::test]
    async fn a_reopened_branch_is_held_to_what_was_written_down() {
        let fixture = Fixture::repository();
        let written: Arc<StdMutex<Vec<Recorded>>> = Arc::default();
        let into = written.clone();
        let mut setup = fixture.setup();
        setup.record = Some(Arc::new(move |recorded| into.lock().unwrap().push(recorded)));
        let integration = Integration::start(setup, &[]).await.unwrap();
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        try_merge(&integration, &worker, &[]).await.unwrap();
        // As a process that ended between the move of the branch and the record of it left it.
        let intent = written
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|r| r.next.is_some())
            .cloned();
        let intent = intent.unwrap();
        let merged = integration.head();
        assert_eq!(intent.next.as_deref(), Some(merged.as_str()));
        drop(integration);

        let mut setup = fixture.setup();
        setup.recorded = Some(intent.clone());
        let reopened = Integration::open(setup).await.unwrap().unwrap();
        assert_eq!(reopened.head(), merged);
        assert!(reopened.take_notices().is_empty());
        drop(reopened);

        // It is the record that lets it stand: without what was about to be written, the same
        // branch is put back.
        let mut setup = fixture.setup();
        setup.recorded = Some(Recorded {
            next: None,
            ..intent.clone()
        });
        let reopened = Integration::open(setup).await.unwrap().unwrap();
        assert_eq!(reopened.tip().await.unwrap(), intent.tip);
        assert!(!reopened.take_notices().is_empty());
        drop(reopened);

        // A branch that is gone is made again.
        git_ok(&fixture.root, &["update-ref", "-d", "refs/heads/azazel/swarm/r1"]);
        let mut setup = fixture.setup();
        setup.recorded = Some(Recorded {
            settings: None,
            tip: merged.clone(),
            next: None,
        });
        let reopened = Integration::open(setup).await.unwrap().unwrap();
        assert_eq!(reopened.tip().await.unwrap(), merged);
        assert!(reopened.take_notices()[0].contains("had been deleted"));
    }

    #[tokio::test]
    async fn one_process_at_a_time_and_a_moved_branch_is_not_overwritten() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let second = Integration::open(fixture.setup()).await.unwrap().unwrap();
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");

        // As if another process were in the middle of a merge.
        let turn = integration.turn().await.unwrap();
        let busy = try_merge(&second, &worker, &[]).await.unwrap_err();
        assert!(busy.contains("is busy"), "{busy}");
        assert!(second.apply().await.is_err());
        assert!(Integration::open(fixture.setup()).await.is_err());
        drop(turn);

        let check = "git update-ref refs/heads/azazel/swarm/r1 \
                     $(git commit-tree 'HEAD^{tree}' -p HEAD -m elsewhere)";
        let moved = try_merge(&integration, &worker, &[check]).await.unwrap_err();
        assert!(moved.contains("moved meanwhile"), "{moved}");
        let subject = git_ok(&fixture.root, &["log", "-1", "--format=%s", integration.branch()]);
        assert_eq!(subject, "elsewhere");
    }

    #[tokio::test]
    async fn a_repository_inside_a_part_is_refused_and_not_thrown_away() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        let nest = |dir: &str| {
            let dir = worker.path.join(dir);
            write(&dir, "only here.txt", "x\n");
            git_ok(&dir, &["init", "--quiet"]);
            git_ok(&dir, &["add", "-A"]);
            let identity = ["-c", "user.name=T", "-c", "user.email=t@localhost"];
            git_ok(
                &dir,
                &[&identity[..], &["commit", "--quiet", "-m", "in"]].concat(),
            );
        };
        nest("mine/tool");
        let outcome = merge(&integration, "w", &worker, &["mine"], &[]).await;
        assert_eq!(outcome, MergeOutcome::Nested(strings(&["mine/tool"])));
        assert!(matches!(
            integration.remove_worker(&worker, false).await.unwrap(),
            Removal::Kept(_)
        ));

        // One that git ignores leaves no gitlink, and is still not thrown away with merged work.
        std::fs::rename(worker.path.join("mine"), worker.path.join(".azazel")).unwrap();
        write(&worker.path, "w.txt", "w\n");
        let outcome = merge(&integration, "w", &worker, &["w.txt"], &[]).await;
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
        assert!(matches!(
            integration.remove_worker(&worker, false).await.unwrap(),
            Removal::Kept(_)
        ));
        assert!(worker.path.join(".azazel/tool/only here.txt").exists());

        let renamed = Worktree {
            branch: "feature".to_string(),
            ..worker.clone()
        };
        assert!(integration.remove_worker(&renamed, true).await.is_err());
        assert_eq!(
            integration.remove_worker(&worker, true).await.unwrap(),
            Removal::Removed
        );
    }

    #[tokio::test]
    async fn protected_files_are_refused_whatever_owns_and_accepted_say() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        let protected = ".azazel/extensions/x.luau";
        write(&worker.path, protected, "-- runs in the user's session\n");
        git_ok(&worker.path, &["add", "-f", protected]);
        let owns = strings(&["**"]);
        let accepted = strings(&[protected]);
        let work = Merge {
            part: "w",
            worker: &worker,
            owns: &owns,
            accepted: &accepted,
            checks: &[],
            repairs: 0,
        };

        let outcome = integration.merge(work, &CancellationToken::new()).await.unwrap();

        assert_eq!(outcome, MergeOutcome::Protected(accepted.clone()));
        assert!(!integration.path().join(protected).exists());
    }

    #[tokio::test]
    async fn a_change_that_a_rename_carries_elsewhere_is_refused() {
        let fixture = Fixture::repository();
        let text = "1\n2\n3\n4\n5\n6\n7\n8\n";
        write(&fixture.root, "shared.txt", text);
        git_ok(&fixture.root, &["add", "-A"]);
        git_ok(&fixture.root, &["commit", "--quiet", "-m", "shared"]);
        let integration = fixture.integration().await;
        let mover = integration.worker_worktree("s1", "mover").await.unwrap();
        let editor = integration.worker_worktree("s1", "editor").await.unwrap();
        std::fs::rename(mover.path.join("shared.txt"), mover.path.join("moved.txt")).unwrap();
        merge(&integration, "mover", &mover, &["**"], &[]).await;
        let before = state(&integration).await;
        write(&editor.path, "shared.txt", &text.replace('8', "eight"));

        let outcome = merge(&integration, "editor", &editor, &["shared.txt"], &[]).await;

        assert_eq!(outcome, MergeOutcome::Moved(strings(&["moved.txt"])));
        assert_eq!(state(&integration).await, before);
    }

    #[tokio::test]
    async fn checks_that_the_kill_guard_or_the_destructive_policy_refuse_do_not_run() {
        let fixture = Fixture::repository();
        let mut setup = fixture.setup();
        let table = toml::Table::from_iter([("destructive".to_string(), "deny".into())]);
        setup.permissions = fixture.permissions_with(&[], table);
        let integration = Integration::start(setup, &[]).await.unwrap();
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        // `false &&`: nothing runs even if the refusal were lost.
        for check in ["false && pkill azazel", "false && git reset --hard"] {
            let outcome = try_merge(&integration, &worker, &[check]).await.unwrap();
            assert!(
                matches!(&outcome, MergeOutcome::Refused { command, .. } if command == check),
                "{outcome:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_contract_is_checked_against_the_committed_tree_too() {
        let fixture = Fixture::repository();
        let outside = fixture.tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        git_ok(&fixture.root, &["config", "core.symlinks", "true"]);
        let link = fixture.root.join("api");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(&outside, &link) {
            // A junction is no stand-in: git does not store one as a link.
            let _ = std::io::Write::write_fmt(
                &mut std::io::stderr(),
                format_args!(
                    "SKIPPED a_contract_is_checked_against_the_committed_tree_too: {e}
"
                ),
            );
            return;
        }
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        git_ok(&fixture.root, &["add", "api"]);
        git_ok(&fixture.root, &["commit", "--quiet", "-m", "link"]);
        // Uncommitted, the user's tree has a real directory there.
        #[cfg(unix)]
        std::fs::remove_file(&link).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&link).unwrap();
        std::fs::create_dir(&link).unwrap();
        let contracts = [("api/c.txt".to_string(), "c\n".to_string())];

        let refused = Integration::start(fixture.setup(), &contracts).await;

        assert!(refused.is_err());
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
        assert_eq!(git_ok(&fixture.root, &["branch", "--list", "azazel/*"]), "");
        assert!(!fixture.root.join(".azazel/worktrees/r1").exists());
    }

    #[tokio::test]
    async fn a_run_works_where_git_has_no_identity() {
        let fixture = Fixture::empty();
        git_ok(&fixture.root, &["init", "--quiet"]);
        // An empty local identity hides any global one: a commit without its own would fail.
        for (key, value) in [("user.name", ""), ("user.email", ""), ("core.autocrlf", "false")] {
            git_ok(&fixture.root, &["config", key, value]);
        }
        write(&fixture.root, ".gitignore", ".azazel/\n");
        write(&fixture.root, "a.txt", "a\n");
        prepare(&fixture.root, &fixture.permissions(&[]), &fixture.scratch())
            .await
            .unwrap();

        let contracts = [("c.txt".to_string(), "c\n".to_string())];
        let integration = Integration::start(fixture.setup(), &contracts).await.unwrap();
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        let outcome = merge(&integration, "w", &worker, &["w.txt"], &[]).await;
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
        integration.apply().await.unwrap();

        assert_eq!(read(&fixture.root, "w.txt").as_deref(), Some("w\n"));
        assert_eq!(git_ok(&fixture.root, &["log", "--format=%s"]), "Initial commit");
    }

    #[tokio::test]
    async fn a_failed_first_commit_leaves_no_repository_behind() {
        let fixture = Fixture::empty();
        // git refuses to add a file that lacks the byte order mark its encoding needs.
        write(
            &fixture.root,
            ".gitattributes",
            "*.txt working-tree-encoding=UTF-16\n",
        );
        write(&fixture.root, "a.txt", "plain\n");

        let failed = prepare(&fixture.root, &fixture.permissions(&[]), &fixture.scratch()).await;

        assert!(failed.is_err(), "{failed:?}");
        assert!(!fixture.root.join(".git").exists());
    }

    #[tokio::test]
    async fn a_dropped_apply_still_finishes_and_leaves_nothing_staged() {
        let fixture = Fixture::repository();
        let mut integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "a.txt", "by the swarm\n");
        merge(&integration, "w", &worker, &["a.txt"], &[]).await;
        // A filter that runs while git writes the user's file, and takes its time.
        let started = fixture.tmp.path().join("writing");
        let smudge = format!(
            "touch '{}'; sleep 1; cat",
            started.to_string_lossy().replace('\\', "/")
        );
        git_ok(&fixture.root, &["config", "filter.slow.smudge", &smudge]);
        write(&fixture.root, ".git/info/attributes", "a.txt filter=slow\n");
        integration.take_settings().await;

        let writing = async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            applied = integration.apply() => panic!("{applied:?}"),
            () = writing => {}
        }
        // The run stays taken until the apply is over.
        let _turn = integration.turn().await.unwrap();

        assert_eq!(read(&fixture.root, "a.txt").as_deref(), Some("by the swarm\n"));
        assert_eq!(git_ok(&fixture.root, &["diff", "--cached", "--name-only"]), "");
    }

    #[tokio::test]
    async fn a_merge_whose_worktree_cannot_follow_is_still_reported_as_merged() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        // Stands in the way of putting the worktree back on the branch, not of moving the branch.
        let check = "touch \"$(git rev-parse --absolute-git-dir)/HEAD.lock\"";

        let outcome = merge(&integration, "w", &worker, &["w.txt"], &[check]).await;

        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(integration.merged_parts().await.unwrap(), strings(&["w"]));
        std::fs::remove_file(integration.admin.join("HEAD.lock")).unwrap();
        let again = integration.worker_worktree("s1", "again").await.unwrap();
        write(&again.path, "x.txt", "x\n");
        let outcome = merge(&integration, "again", &again, &["x.txt"], &["test -f w.txt"]).await;
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
    }

    #[tokio::test]
    async fn open_leaves_a_workers_worktree_at_the_runs_path_alone() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let path = integration.path().to_path_buf();
        git_ok(
            &fixture.root,
            &["worktree", "remove", "--force", path.to_str().unwrap()],
        );
        let worker = integration.worker_worktree("s1", "r1").await.unwrap();
        assert_eq!(worker.path, path);
        write(&worker.path, "unsaved.txt", "unsaved\n");

        assert!(Integration::open(fixture.setup()).await.is_err());

        assert_eq!(read(&worker.path, "unsaved.txt").as_deref(), Some("unsaved\n"));
        assert_eq!(
            git_ok(&worker.path, &["symbolic-ref", "HEAD"]),
            "refs/heads/azazel/s1/r1"
        );
    }

    #[tokio::test]
    async fn start_does_not_clear_a_left_over_branch_over_a_workers_worktree() {
        let fixture = Fixture::repository();
        git_ok(&fixture.root, &["branch", "azazel/swarm/r1"]);
        let path = fixture.root.join(".azazel/worktrees/r1");
        let add = ["worktree", "add", "--quiet", "-b", "azazel/s1/r1"];
        git_ok(&fixture.root, &[&add[..], &[path.to_str().unwrap()]].concat());
        write(&path, "unsaved.txt", "unsaved\n");

        assert!(Integration::start(fixture.setup(), &[]).await.is_err());

        assert_eq!(read(&path, "unsaved.txt").as_deref(), Some("unsaved\n"));
    }

    #[tokio::test]
    async fn another_linked_worktree_moved_to_the_runs_path_is_left_alone() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "w.txt", "w\n");
        let other = fixture.tmp.path().join("other tree");
        let add = ["worktree", "add", "--quiet", "-b", "feature"];
        git_ok(&fixture.root, &[&add[..], &[other.to_str().unwrap()]].concat());
        write(&other, "a.txt", "uncommitted\n");
        // A directory and a `.git` file as they should be; only the git directory is another one.
        let path = integration.path();
        std::fs::rename(path, path.with_extension("moved")).unwrap();
        std::fs::rename(&other, path).unwrap();
        // Its record follows it. By hand: `git worktree repair` would also point the `.git` file back
        // at the run's own record, which names this path too.
        let admin = PathBuf::from(git_ok(path, &["rev-parse", "--absolute-git-dir"]));
        assert_ne!(canonical(&admin), integration.admin);
        let link = path.join(".git").to_string_lossy().replace('\\', "/");
        std::fs::write(admin.join("gitdir"), format!("{link}\n")).unwrap();

        let refused = try_merge(&integration, &worker, &[]).await;

        assert!(refused.is_err(), "{refused:?}");
        assert!(integration.remove(true).await.is_err());
        assert_eq!(git_ok(path, &["symbolic-ref", "HEAD"]), "refs/heads/feature");
        assert_eq!(read(path, "a.txt").as_deref(), Some("uncommitted\n"));
    }

    #[tokio::test]
    async fn a_start_that_failed_or_was_cut_off_leaves_the_run_id_usable() {
        let fixture = Fixture::repository();
        git_ok(&fixture.root, &["config", "filter.bad.smudge", "false"]);
        git_ok(&fixture.root, &["config", "filter.bad.clean", "cat"]);
        git_ok(&fixture.root, &["config", "filter.bad.required", "true"]);
        write(&fixture.root, ".git/info/attributes", "a.txt filter=bad\n");

        assert!(Integration::start(fixture.setup(), &[]).await.is_err());

        assert_eq!(git_ok(&fixture.root, &["branch", "--list", "azazel/*"]), "");
        assert!(!fixture.root.join(".azazel/worktrees/r1").exists());
        std::fs::remove_file(fixture.root.join(".git/info/attributes")).unwrap();
        // What a process that died between the two steps of `start` leaves.
        let left = fixture.root.join(".azazel/worktrees/r1");
        let add = [
            "worktree",
            "add",
            "--quiet",
            "--no-checkout",
            "-b",
            "azazel/swarm/r1",
        ];
        git_ok(&fixture.root, &[&add[..], &[left.to_str().unwrap()]].concat());
        assert!(Integration::open(fixture.setup()).await.is_err());
        let integration = Integration::start(fixture.setup(), &[]).await.unwrap();
        assert!(integration.path().join("a.txt").exists());
        // A run that did start is not taken over.
        assert!(Integration::start(fixture.setup(), &[]).await.is_err());
    }

    #[tokio::test]
    async fn what_is_in_the_users_tree_already_is_not_applied_again() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "a.txt", "by the swarm\n");
        write(&worker.path, "new.txt", "new\n");
        merge(&integration, "w", &worker, &["**"], &[]).await;

        let first = integration.apply().await.unwrap();
        let again = integration.apply().await.unwrap();

        assert_eq!(first.files, again.files);
        let read = std::fs::read_to_string(fixture.root.join("new.txt")).unwrap();
        assert_eq!(read.trim_end(), "new");
    }

    #[tokio::test]
    async fn a_start_that_fails_after_the_checkout_leaves_nothing() {
        let fixture = Fixture::repository();
        // Read for the run's settings, once the worktree is made: it cannot be read as a file.
        let exclude = fixture.root.join(".git/info/exclude");
        let _ = std::fs::remove_file(&exclude);
        std::fs::create_dir_all(&exclude).unwrap();

        assert!(Integration::start(fixture.setup(), &[]).await.is_err());

        assert_eq!(git_ok(&fixture.root, &["branch", "--list", "azazel/*"]), "");
        assert!(!fixture.root.join(".azazel/worktrees/r1").exists());
    }

    #[tokio::test]
    async fn an_apply_that_fails_half_way_says_the_tree_may_have_changed() {
        let fixture = Fixture::repository();
        write(&fixture.root, "z dir/z.txt", "z\n");
        git_ok(&fixture.root, &["add", "-A"]);
        git_ok(&fixture.root, &["commit", "--quiet", "-m", "z"]);
        let mut integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "a.txt", "by the swarm\n");
        write(&worker.path, "z dir/z.txt", "by the swarm\n");
        merge(&integration, "w", &worker, &["**"], &[]).await;
        // git writes `a.txt`, then stops at the file whose filter fails. Permissions would not stop root.
        git_ok(&fixture.root, &["config", "filter.bad.smudge", "false"]);
        git_ok(&fixture.root, &["config", "filter.bad.clean", "cat"]);
        git_ok(&fixture.root, &["config", "filter.bad.required", "true"]);
        write(&fixture.root, ".git/info/attributes", "z.txt filter=bad\n");
        integration.take_settings().await;

        let failed = integration.apply().await.unwrap_err();

        let ApplyFailed::MayHaveChanged { branch, patch, .. } = &failed else {
            panic!("{failed:?}")
        };
        assert_eq!(branch, integration.branch());
        assert!(patch.exists());
        assert_eq!(read(&fixture.root, "a.txt").as_deref(), Some("by the swarm\n"));
    }

    #[tokio::test]
    async fn a_merge_dropped_while_staging_can_be_retried_at_once() {
        let fixture = Fixture::repository();
        let mut integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        // Slow the first time only.
        let started = fixture.tmp.path().join("staging");
        let marker = started.to_string_lossy().replace('\\', "/");
        let clean = format!("test -e '{marker}' || {{ touch '{marker}'; sleep 60; }}; cat");
        git_ok(&fixture.root, &["config", "filter.slow.clean", &clean]);
        write(&fixture.root, ".git/info/attributes", "a.txt filter=slow\n");
        integration.take_settings().await;
        write(&worker.path, "a.txt", "changed\n");

        let staging = async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            merged = try_merge(&integration, &worker, &[]) => panic!("{merged:?}"),
            () = staging => {}
        }

        let outcome = try_merge(&integration, &worker, &[]).await.unwrap();
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_lock_on_a_workers_index_neither_blocks_a_merge_nor_is_removed() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        let admin = integration.check_worker(&worker).await.unwrap();
        write(&admin, "index.lock", "theirs");
        write(&worker.path, "w.txt", "w\n");

        let outcome = try_merge(&integration, &worker, &[]).await.unwrap();

        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(read(&admin, "index.lock").as_deref(), Some("theirs"));
        // The private index is gone.
        let left: Vec<_> = std::fs::read_dir(&admin)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("azazel-"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[tokio::test]
    async fn an_edit_within_the_second_of_the_checkout_is_still_merged() {
        let fixture = Fixture::repository();
        // The change time would give the edit away on Unix, unless both fall in one second.
        git_ok(&fixture.root, &["config", "core.trustctime", "false"]);
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        let admin = integration.check_worker(&worker).await.unwrap();
        let then = std::time::SystemTime::now() - Duration::from_secs(100);
        let stamp = |path: &Path| {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(then).unwrap();
        };
        let file = worker.path.join("a.txt");
        stamp(&file);
        git_ok(&worker.path, &["update-index", "--refresh"]);
        // The same size and time as the index has for it, which was written at that time.
        write(&worker.path, "a.txt", "one\nTWO\nthree\n");
        stamp(&file);
        stamp(&admin.join("index"));

        let outcome = try_merge(&integration, &worker, &[]).await.unwrap();

        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_directory_that_is_not_the_worktree_made_is_not_deleted() {
        let fixture = Fixture::repository();
        let integration = fixture.integration().await;
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        let admin = integration.check_worker(&worker).await.unwrap();
        // git no longer lists it, so it would be deleted directly; its `.git` names another place.
        std::fs::remove_dir_all(&admin).unwrap();
        write(&worker.path, ".git", "gitdir: ../elsewhere\n");
        write(&worker.path, "precious.txt", "keep\n");

        let refused = discard(&integration.top, &integration.worktrees, Some(&admin), &worker).await;

        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(read(&worker.path, "precious.txt").as_deref(), Some("keep\n"));
    }

    #[test]
    fn a_released_run_lock_is_free_while_a_copy_of_its_descriptor_lives() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("run.lock");
        let held = lock_run(&path).unwrap();
        // What a child that is being forked holds until its exec.
        let copy = held.0.try_clone().unwrap();
        assert!(lock_run(&path).is_err());

        drop(held);

        lock_run(&path).unwrap();
        drop(copy);
    }

    #[tokio::test]
    async fn contracts_that_leave_the_project_or_name_protected_or_secret_files_are_refused() {
        let fixture = Fixture::repository();
        let outside = fixture.tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let mut bad = vec![
            "../escape.txt",
            ".git/config",
            ".env",
            "keys/server.pem",
            ".azazel/config.toml",
            "",
            "a/../../b",
        ];
        if cfg!(windows) {
            bad.extend(["C:\\x.txt", "\\x.txt", ".git./hooks", "a.txt:stream"]);
        } else {
            bad.push("/etc/passwd");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, fixture.root.join("link")).unwrap();
            bad.push("link/x.txt");
        }
        #[cfg(windows)]
        {
            // A junction, which needs no privilege.
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J", "link"])
                .arg(&outside)
                .current_dir(&fixture.root)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            bad.push("link/x.txt");
        }
        // The short name of `.git`, where the volume keeps short names.
        if cfg!(windows) && fixture.root.join("GIT~1").exists() {
            bad.push("GIT~1/config");
        }
        for path in bad {
            let contracts = [
                ("fine.txt".to_string(), String::new()),
                (path.to_string(), "x".to_string()),
            ];
            assert!(
                Integration::start(fixture.setup(), &contracts).await.is_err(),
                "{path:?}"
            );
        }
        assert_eq!(git_ok(&fixture.root, &["branch", "--list", "azazel/*"]), "");
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn crlf_files_keep_their_line_endings() {
        for autocrlf in ["false", "true"] {
            let fixture = Fixture::repository();
            git_ok(&fixture.root, &["config", "core.autocrlf", autocrlf]);
            write(&fixture.root, "win.txt", "one\r\ntwo\r\nthree\r\n");
            git_ok(&fixture.root, &["add", "-A"]);
            git_ok(&fixture.root, &["commit", "--quiet", "-m", "crlf"]);
            let integration = fixture.integration().await;
            let worker = integration.worker_worktree("s1", "w").await.unwrap();
            write(&worker.path, "win.txt", "one\r\nTWO\r\nthree\r\n");
            let outcome = merge(&integration, "w", &worker, &["win.txt"], &[]).await;
            assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");

            integration.apply().await.unwrap();

            assert_eq!(
                read(&fixture.root, "win.txt").as_deref(),
                Some("one\r\nTWO\r\nthree\r\n"),
                "core.autocrlf={autocrlf}"
            );
            assert_eq!(integration.remove(false).await.unwrap(), Removal::Removed);
        }
    }

    #[tokio::test]
    async fn a_folder_without_git_gets_a_first_commit_without_secrets() {
        let fixture = Fixture::empty();
        write(&fixture.root, ".gitignore", "build/\n");
        write(&fixture.root, "src/main file.rs", "fn main() {}\n");
        write(&fixture.root, "build/out.bin", "x");
        write(&fixture.root, ".env", "TOKEN=1\n");
        write(&fixture.root, ".azazel/state", "x");
        for name in [".npmrc", "web/.netrc", ".pypirc", ".git-credentials"] {
            write(&fixture.root, name, "password=1\n");
        }
        let permissions = fixture.permissions(&[]);
        let scratch = fixture.scratch();
        let needs = Readiness::NeedsInit {
            top: fixture.root.clone(),
            files: 2,
        };
        assert_eq!(
            readiness(&fixture.root, &permissions, &scratch).await.unwrap(),
            needs
        );
        // Asking makes nothing in the folder.
        assert!(!fixture.root.join(".git").exists());

        let prepared = prepare(&fixture.root, &permissions, &scratch).await.unwrap();

        assert_eq!(prepared.committed, strings(&[".gitignore", "src/main file.rs"]));
        assert_eq!(
            prepared.left_out,
            strings(&[".env", ".git-credentials", ".npmrc", ".pypirc", "web/.netrc"])
        );
        assert_eq!(
            readiness(&fixture.root, &permissions, &scratch).await.unwrap(),
            Readiness::Ready
        );
        assert_eq!(
            git_ok(&fixture.root, &["ls-tree", "-r", "--name-only", "HEAD"]),
            ".gitignore\nsrc/main file.rs"
        );
        assert_eq!(
            git_ok(&fixture.root, &["log", "--format=%an <%ae>"]),
            "azazel <azazel@localhost>"
        );
        assert_eq!(git_ok(&fixture.root, &["diff", "--cached", "--name-only"]), "");
        // The identity was passed, not written.
        let config = read(&fixture.root, ".git/config").unwrap();
        assert!(!config.contains("azazel"), "{config}");
        // A folder inside the repository uses it.
        let inner = readiness(&fixture.root.join("src"), &permissions, &scratch)
            .await
            .unwrap();
        assert_eq!(inner, Readiness::Ready);
    }

    #[tokio::test]
    async fn a_first_commit_takes_no_staged_secret() {
        let fixture = Fixture::empty();
        git_ok(&fixture.root, &["init", "--quiet"]);
        write(&fixture.root, "id_rsa", "key\n");
        write(&fixture.root, "a.txt", "a\n");
        git_ok(&fixture.root, &["add", "id_rsa"]);
        assert_eq!(
            readiness(&fixture.root, &fixture.permissions(&[]), &fixture.scratch())
                .await
                .unwrap(),
            Readiness::NeedsFirstCommit {
                top: fixture.root.clone(),
                files: 1
            }
        );

        prepare(&fixture.root, &fixture.permissions(&[]), &fixture.scratch())
            .await
            .unwrap();

        assert_eq!(
            git_ok(&fixture.root, &["ls-tree", "--name-only", "HEAD"]),
            "a.txt"
        );
        assert_eq!(
            git_ok(&fixture.root, &["diff", "--cached", "--name-only"]),
            "id_rsa"
        );
    }

    #[tokio::test]
    async fn a_project_below_the_top_of_the_repository_is_matched_and_checked_there() {
        let fixture = Fixture::repository();
        write(&fixture.root, "sub dir/keep.txt", "k\n");
        git_ok(&fixture.root, &["add", "-A"]);
        git_ok(&fixture.root, &["commit", "--quiet", "-m", "sub"]);
        let mut setup = fixture.setup();
        setup.checker.project_root = fixture.root.join("sub dir");
        let contracts = [("c.txt".to_string(), "c\n".to_string())];
        let integration = Integration::start(setup, &contracts).await.unwrap();
        let worker = integration.worker_worktree("s1", "w").await.unwrap();
        write(&worker.path, "sub dir/mine.txt", "m\n");
        write(&worker.path, "a.txt", "above\n");
        assert_eq!(
            merge(&integration, "w", &worker, &["mine.txt"], &[]).await,
            MergeOutcome::Outside(strings(&["../a.txt"]))
        );
        write(&worker.path, "a.txt", "one\ntwo\nthree\n");
        let outcome = merge(
            &integration,
            "w",
            &worker,
            &["mine.txt"],
            &["test -f mine.txt -a -f c.txt"],
        )
        .await;
        assert!(matches!(outcome, MergeOutcome::Merged { .. }), "{outcome:?}");
    }
}
