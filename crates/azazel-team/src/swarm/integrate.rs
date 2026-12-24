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
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use azazel_agent::{Access, AgentInfo, ArtifactSink, OutputRedactor};
use azazel_core::artifacts::ArtifactStore;
use azazel_core::paths::canonical;
use azazel_core::permissions::shell::analyze;
use azazel_core::permissions::{Call, PermissionState};
use azazel_core::process::{SPILL_KEEP_BYTES, SPILL_LINE_CHARS};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::checker::{Checker, CommandResult};
use crate::worktree::{
    self, ApplyError, RESET_BATCH_BYTES, Worktree, batches, checked_name, failure, hookless, nul_terminated,
    os_string, relative_to_prefix, same_path, top_level,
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

async fn run_env<S: AsRef<OsStr>>(
    dir: &Path,
    args: &[S],
    env: &[(&str, &OsStr)],
) -> Result<std::process::Output, String> {
    let mut vars: Vec<(&str, &OsStr)> = IDENTITY
        .iter()
        .map(|(key, value)| (*key, OsStr::new(value)))
        .collect();
    vars.extend_from_slice(env);
    hookless(worktree::run_env(dir, args, &vars)).await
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// No git repository: `git init` and a first commit.
    NeedsInit,
    /// A repository without a commit: a first commit.
    NeedsFirstCommit,
}

/// What [`prepare`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prepared {
    /// Files of the first commit, from the top of the repository.
    pub committed: Vec<String>,
    /// Secret files and nested repositories that were not added.
    pub left_out: Vec<String>,
}

/// What `project_root` needs. A folder inside another repository uses that repository.
pub async fn readiness(project_root: &Path) -> Result<Readiness, String> {
    let inside = worktree::run(project_root, &["rev-parse", "--is-inside-work-tree"]).await?;
    if inside.status.success() {
        if inside.stdout.trim_ascii() != b"true" {
            return Err(format!("{} is not in a git work tree", project_root.display()));
        }
        let head = worktree::run(project_root, &["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
        return Ok(if head.status.success() {
            Readiness::Ready
        } else {
            Readiness::NeedsFirstCommit
        });
    }
    // A repository git will not work with (someone else's, say) must not get a second one inside it.
    if canonical(project_root)
        .ancestors()
        .any(|dir| dir.join(".git").exists())
    {
        return Err(lossy(&inside.stderr).trim().to_string());
    }
    Ok(Readiness::NeedsInit)
}

/// `git init` when there is no repository, then a first commit of what `.gitignore` does not leave
/// out, without secret files and without `.azazel/`. Call it only once the user has agreed. A
/// repository that has a commit is left alone.
pub async fn prepare(project_root: &Path, permissions: &PermissionState) -> Result<Prepared, String> {
    let needs = readiness(project_root).await?;
    if needs == Readiness::Ready {
        return Ok(Prepared::default());
    }
    let root = canonical(project_root);
    let refuse = |dir: &Path| {
        let home = std::env::home_dir().is_some_and(|home| same_path(&home, dir));
        if dir.parent().is_none() || home {
            return Err(format!(
                "{} is your home directory or a filesystem root; no first commit is made there",
                dir.display()
            ));
        }
        Ok(())
    };
    if needs == Readiness::NeedsInit {
        refuse(&root)?;
        git(&root, &["init", "--quiet"]).await?;
    }
    let (top, _) = top_level(&root).await?;
    refuse(&top)?;
    let listed = git(
        &top,
        &["ls-files", "-z", "--cached", "--others", "--exclude-standard"],
    )
    .await?;
    let staged = git(&top, &["ls-files", "-z", "--cached"]).await?;
    let staged = nul_terminated(&staged);

    let mut prepared = Prepared::default();
    let mut add = BTreeSet::new();
    for path in nul_terminated(&listed) {
        let name = lossy(path);
        if name.split('/').any(|part| part == ".azazel") {
            continue;
        }
        let file = top.join(&name);
        // A nested repository is listed as a directory.
        if name.ends_with('/') || permissions.is_secret(&file) {
            prepared.left_out.push(name);
        } else if std::fs::symlink_metadata(&file).is_ok() {
            add.insert(path);
            prepared.committed.push(name);
        }
    }

    // A private index, so that nothing the user had staged slips into the commit.
    let git_dir = PathBuf::from(line(&top, &["rev-parse", "--absolute-git-dir"]).await?);
    let index = git_dir.join("azazel-first-index");
    let env = [("GIT_INDEX_FILE", index.as_os_str())];
    let committed = async {
        git_env(&top, &["read-tree", "--empty"], &env).await?;
        for batch in batches(&add, RESET_BATCH_BYTES) {
            let mut args: Vec<OsString> = ["--literal-pathspecs", "add", "-f", "--"].map(Into::into).into();
            args.extend(batch.into_iter().map(os_string));
            git_env(&top, &args, &env).await?;
        }
        let tree = git_env(&top, &["write-tree"], &env).await?;
        let commit = line(
            &top,
            &["commit-tree", lossy(&tree).trim(), "-m", "Initial commit"],
        )
        .await?;
        // The empty old value: only while there is still no commit.
        git(&top, &["update-ref", "HEAD", &commit, ""]).await
    }
    .await;
    let _ = std::fs::remove_file(&index);
    committed?;

    // The user's index learns of the committed files, and keeps what it had.
    let new: BTreeSet<&[u8]> = add.difference(&staged).copied().collect();
    for batch in batches(&new, RESET_BATCH_BYTES) {
        let mut args: Vec<OsString> = ["--literal-pathspecs", "reset", "-q", "--"]
            .map(Into::into)
            .into();
        args.extend(batch.into_iter().map(os_string));
        git(&top, &args).await?;
    }
    Ok(prepared)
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
}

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
    /// One merge, apply or removal at a time.
    lock: Mutex<()>,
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
        })?;
        // Asked directly: `precheck` lets protected paths through in `bypass` mode.
        if setup.permissions.is_protected("write", &file) || setup.permissions.is_secret(&file) {
            return Err(format!("contract path `{path}` is protected or holds secrets"));
        }
    }
    Ok(inside)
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

/// Removes a worktree the harness made, and its branch whatever it holds.
async fn discard(top: &Path, worktree: &Worktree) -> Result<(), String> {
    if hookless(worktree::remove(top, worktree, true)).await?.is_some() {
        git(top, &["branch", "-D", worktree.branch.as_str()]).await?;
    }
    Ok(())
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
        let create = worktree::create_at(&project, &setup.worktrees_dir, "swarm", &run, Some("HEAD"));
        let worktree = hookless(create).await?;
        let (top, prefix) = top_level(&project).await?;
        let this = Integration {
            setup,
            top,
            prefix,
            worktree,
            lock: Mutex::new(()),
        };
        match this.commit_contracts(contracts).await {
            Ok(()) => Ok(this),
            Err(why) => {
                if let Err(e) = discard(&this.top, &this.worktree).await {
                    tracing::warn!("could not remove the integration worktree: {e}");
                }
                Err(why)
            }
        }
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
        self.move_to(&commit).await
    }

    /// The integration branch of an earlier process, with its worktree cleaned or made again. `None`
    /// when the run has none.
    pub async fn open(setup: Setup) -> Result<Option<Self>, String> {
        let run = checked_name("run id", &setup.run)?.to_string();
        let project = setup.checker.project_root.clone();
        let (top, prefix) = top_level(&project).await?;
        let branch = branch_of(&run);
        let reference = format!("refs/heads/{branch}");
        let found = worktree::run(&top, &["show-ref", "--verify", "--quiet", &reference]).await?;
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
        let path = std::path::absolute(setup.worktrees_dir.join(&run))
            .map_err(|e| format!("{}: {e}", setup.worktrees_dir.display()))?;
        not_in_use(&top, &branch, &path).await?;
        if !path.exists() {
            // `--force`: git may still list the directory that is gone.
            let add = [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--force"),
                path.as_os_str(),
                OsStr::new(&branch),
            ];
            git(&top, &add).await?;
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
            lock: Mutex::new(()),
        };
        let tip = this.tip().await?;
        this.restore(&tip).await?;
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
        let tip = self.tip().await?;
        let project = &self.setup.checker.project_root;
        let dir = &self.setup.worktrees_dir;
        hookless(worktree::create_at(project, dir, session_short, id, Some(&tip))).await
    }

    /// The trailers of the merges on the branch that start with `trailer`.
    async fn trailers(&self, trailer: &str) -> Result<Vec<String>, String> {
        let range = format!("{}..refs/heads/{}", self.worktree.base, self.worktree.branch);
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

    /// Fails unless the integration worktree is still a linked worktree of the user's repository that
    /// no other tree shares the branch with. What follows resets it, which anywhere else would destroy
    /// the user's work. Returns its git directory.
    async fn own_git_dir(&self) -> Result<PathBuf, String> {
        let path = &self.worktree.path;
        let lost = || format!("{} is no longer the integration worktree", path.display());
        let link = path.join(".git");
        if !std::fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_file()) {
            return Err(lost());
        }
        let git_dir = PathBuf::from(line(path, &["rev-parse", "--absolute-git-dir"]).await?);
        let common = self
            .top
            .join(line(&self.top, &["rev-parse", "--git-common-dir"]).await?);
        let back = std::fs::read_to_string(git_dir.join("gitdir")).map_err(|_| lost())?;
        let ours = git_dir
            .parent()
            .and_then(Path::parent)
            .is_some_and(|dir| same_path(dir, &common));
        if !ours || !same_path(Path::new(back.trim()), &link) {
            return Err(lost());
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
        git(dir, &["symbolic-ref", "HEAD", &reference]).await?;
        git(dir, &["reset", "--hard", "--quiet", commit]).await?;
        git(dir, &["clean", "-ffdq"]).await?;
        Ok(())
    }

    /// Moves the branch to `commit` and the worktree with it.
    async fn move_to(&self, commit: &str) -> Result<(), String> {
        self.own_git_dir().await?;
        let reference = format!("refs/heads/{}", self.worktree.branch);
        git(&self.top, &["update-ref", &reference, commit]).await?;
        self.restore(commit).await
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
            Some(redactor) => (redactor.0)(&result.tail).into_owned(),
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
        let _turn = self.lock.lock().await;
        if cancel.is_cancelled() {
            return Ok(MergeOutcome::Cancelled);
        }
        let part = merge.part;
        if part.trim() != part || part.is_empty() || part.chars().any(char::is_control) {
            return Err(format!("invalid part id {part:?}"));
        }
        if self.merged_parts().await?.iter().any(|merged| merged == part) {
            return Ok(MergeOutcome::AlreadyMerged);
        }
        if let Some((command, why)) = self.refused(merge.checks) {
            return Ok(MergeOutcome::Refused { command, why });
        }
        let owns = owned(merge.owns)?;
        let before = self.tip().await?;
        // The worker's work as one commit on what it started from, on no branch: its own stays as it is.
        let worker = merge.worker;
        let ancestor = ["merge-base", "--is-ancestor", &worker.base, &before];
        if !worktree::run(&self.top, &ancestor).await?.status.success() {
            return Err(format!(
                "the worktree at {} did not start from {}",
                worker.path.display(),
                self.worktree.branch
            ));
        }
        if hookless(worktree::changes(worker)).await?.is_none() {
            return Ok(MergeOutcome::NoChanges);
        }
        let tree = line(&worker.path, &["write-tree"]).await?;
        let files = self.changed(&worker.base, &tree).await?;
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
        git(&self.worktree.path, &detach).await?;
        let outcome = self.merge_and_check(&merge, &before, &work, &tree, cancel).await;
        match outcome {
            Ok(Ok(commit)) => {
                self.move_to(&commit).await?;
                Ok(MergeOutcome::Merged { commit, files })
            }
            Ok(Err(outcome)) => {
                self.restore(&before).await?;
                Ok(outcome)
            }
            Err(why) => {
                if let Err(e) = self.restore(&before).await {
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
    /// meanwhile conflicts, or the patch does not apply, their tree is left as it is.
    pub async fn apply(&self) -> Result<Applied, ApplyError> {
        let _turn = self.lock.lock().await;
        let tip = self.tip().await.map_err(ApplyError::Failed)?;
        let base = self.worktree.base.as_str();
        let files = self.changed(base, &tip).await.map_err(ApplyError::Failed)?;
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
        let patch = git(&self.top, &diff).await.map_err(ApplyError::Failed)?;
        let store = self
            .setup
            .checker
            .services
            .get::<ArtifactStore>()
            .ok_or_else(|| ApplyError::Failed("no artifact store".to_string()))?;
        let name = format!("{}-swarm-{}.patch", self.setup.lead.session_id, self.setup.run);
        let saved = store
            .save(&name, &patch)
            .map_err(|e| ApplyError::Failed(format!("the patch could not be saved: {e}")))?;
        if !patch.is_empty() {
            self.would_conflict(&saved).await?;
            hookless(worktree::apply(&self.setup.checker.project_root, &saved)).await?;
        }
        Ok(Applied { patch: saved, files })
    }

    /// Applies `patch` to a copy of the user's index first: [`worktree::apply`] leaves conflict
    /// markers in the files, and a conflict with a staged change in the index too.
    async fn would_conflict(&self, patch: &Path) -> Result<(), ApplyError> {
        let fail = ApplyError::Failed;
        let git_dir = line(&self.top, &["rev-parse", "--absolute-git-dir"])
            .await
            .map_err(fail)?;
        let git_dir = PathBuf::from(git_dir);
        let index = git_dir.join("azazel-apply-index");
        match std::fs::copy(git_dir.join("index"), &index) {
            Ok(_) => {}
            // A repository that never had anything staged.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = std::fs::remove_file(&index);
            }
            Err(e) => return Err(fail(format!("the index could not be copied: {e}"))),
        }
        let env = [("GIT_INDEX_FILE", index.as_os_str())];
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
        let _ = std::fs::remove_file(&index);
        let (tried, unmerged) = tried.map_err(fail)?;
        let conflicts: Vec<String> = nul_terminated(&unmerged)
            .into_iter()
            .map(|path| relative_to_prefix(&self.prefix, &lossy(path)))
            .collect();
        if !conflicts.is_empty() {
            Err(ApplyError::Conflicts(conflicts))
        } else if !tried.status.success() {
            Err(fail(failure(&command, &tried)))
        } else {
            Ok(())
        }
    }

    /// Removes a worker's worktree and branch when the integration branch holds its work, or when
    /// `discard_work` says it is not wanted.
    pub async fn remove_worker(&self, worker: &Worktree, discard_work: bool) -> Result<Removal, String> {
        let _turn = self.lock.lock().await;
        if !discard_work {
            let tree = if worker.path.exists() {
                hookless(worktree::changes(worker)).await?;
                line(&worker.path, &["write-tree"]).await?
            } else {
                let branch = format!("refs/heads/{}^{{tree}}", worker.branch);
                line(&self.top, &["rev-parse", "--verify", &branch]).await?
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
        discard(&self.top, worker).await?;
        Ok(Removal::Removed)
    }

    /// Removes the integration worktree and branch when the user's files or a branch outside `azazel/`
    /// hold what they hold, or when `discard_work` says it is not wanted.
    pub async fn remove(&self, discard_work: bool) -> Result<Removal, String> {
        let _turn = self.lock.lock().await;
        if !discard_work {
            let tip = self.tip().await?;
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
        discard(&self.top, &self.worktree).await?;
        Ok(Removal::Removed)
    }

    /// Whether every file the run changed reads in the user's tree as it does on the branch.
    async fn in_user_tree(&self) -> Result<bool, String> {
        let tip = self.tip().await?;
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
        let held: BTreeMap<&[u8], String> = nul_terminated(&listed)
            .into_iter()
            .filter_map(|entry| {
                let tab = entry.iter().position(|&byte| byte == b'\t')?;
                let object = lossy(&entry[..tab]).split(' ').nth(2)?.to_string();
                Some((&entry[tab + 1..], object))
            })
            .collect();
        for path in nul_terminated(&changed) {
            let name = lossy(path);
            let file = self.top.join(&name);
            let exists = std::fs::symlink_metadata(&file).is_ok();
            let same = match held.get(path) {
                None => !exists,
                Some(object) => exists && line(&self.top, &["hash-object", "--", &name]).await? == *object,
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

        fn permissions(&self, deny: &[&str]) -> Arc<PermissionState> {
            let paths = self.paths();
            let mut table = toml::Table::new();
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

        // Uncommitted changes to a file the run changed: the apply is refused as a whole.
        write(&fixture.root, "a.txt", "the user's own\n");
        write(&fixture.root, "notes.txt", "untracked\n");
        std::fs::remove_dir_all(fixture.root.join(".git/hooks")).unwrap();
        let user = fixture.snapshot();
        assert!(matches!(integration.apply().await, Err(ApplyError::Failed(_))));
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
        let conflict = ApplyError::Conflicts(strings(&["a.txt"]));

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
        merge(&integration, "w", &worker, &["w.txt"], &[&again]).await;
        integration.remove(true).await.unwrap();
        assert_eq!(read(&outside, "precious.txt").as_deref(), Some("keep\n"));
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
        assert_eq!(readiness(&fixture.root).await.unwrap(), Readiness::NeedsInit);
        let permissions = fixture.permissions(&[]);

        let prepared = prepare(&fixture.root, &permissions).await.unwrap();

        assert_eq!(prepared.committed, strings(&[".gitignore", "src/main file.rs"]));
        assert_eq!(prepared.left_out, strings(&[".env"]));
        assert_eq!(readiness(&fixture.root).await.unwrap(), Readiness::Ready);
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
        assert_eq!(
            readiness(&fixture.root.join("src")).await.unwrap(),
            Readiness::Ready
        );
    }

    #[tokio::test]
    async fn a_first_commit_takes_no_staged_secret() {
        let fixture = Fixture::empty();
        git_ok(&fixture.root, &["init", "--quiet"]);
        write(&fixture.root, "id_rsa", "key\n");
        write(&fixture.root, "a.txt", "a\n");
        git_ok(&fixture.root, &["add", "id_rsa"]);
        assert_eq!(
            readiness(&fixture.root).await.unwrap(),
            Readiness::NeedsFirstCommit
        );

        prepare(&fixture.root, &fixture.permissions(&[])).await.unwrap();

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
