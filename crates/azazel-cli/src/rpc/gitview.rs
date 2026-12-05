//! The git repository of the session's folder, read-only, for the Git views of the page: status,
//! the log and one commit. Git runs with the helpers of `crate::git` (no shell); every value that
//! comes from the browser is checked before it reaches git, and secret files are left out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use azazel_core::paths::canonical;
use azazel_protocol::{
    ChangedFile, GitCommit, GitCommitDetail, GitCommitted, GitDone, GitFileStatus, GitLog, GitStatus,
};

use super::files::{IsSecret, written_path};
use crate::git;

const DEFAULT_LOG: u32 = 50;
const MAX_LOG: u32 = 200;
/// Entries of `git_status` that are listed; the page is told when there were more.
const MAX_STATUS_FILES: usize = 2000;
/// An untracked file larger than this has no line count.
const MAX_COUNTED_BYTES: u64 = 256_000;
const LOG_FORMAT: &str = "%H%x1f%h%x1f%P%x1f%an%x1f%aI%x1f%s%x1f%D";

/// The repository's top and the session folder's place in it, as a prefix (empty, or ending in `/`).
async fn repo(root: &Path) -> Result<(PathBuf, String, PathBuf), String> {
    let not_a_repo = || "not_a_repo: the session's folder is not in a git repository".to_string();
    let top = git::toplevel(root).await.ok_or_else(not_a_repo)?;
    let root_real = canonical(root);
    let prefix = root_real
        .strip_prefix(canonical(&top))
        .map_err(|_| not_a_repo())?
        .to_string_lossy()
        .replace('\\', "/");
    let prefix = if prefix.is_empty() {
        prefix
    } else {
        format!("{prefix}/")
    };
    Ok((top, prefix, root_real))
}

/// Whether the file `inside` the repository (a path from its top) may be named to the browser.
fn shown(top: &Path, root_real: &Path, inside: &str, is_secret: IsSecret<'_>) -> bool {
    let written = top.join(inside);
    if is_secret(&written) || inside.split('/').any(|p| p.eq_ignore_ascii_case(".git")) {
        return false;
    }
    // A link in the folder may lead out of it, or to a secret.
    azazel_core::paths::resolve(&written)
        .map_or(true, |real| real.starts_with(root_real) && !is_secret(&real))
}

/// `added\tremoved\tpath` entries of `git diff --numstat -z --no-renames`.
fn numstat(text: &str) -> HashMap<String, (u64, u64)> {
    text.split('\0')
        .filter_map(|entry| {
            let mut parts = entry.splitn(3, '\t');
            let (a, r, path) = (parts.next()?, parts.next()?, parts.next()?);
            Some((path.to_string(), (a.parse().unwrap_or(0), r.parse().unwrap_or(0))))
        })
        .collect()
}

fn lines_of(path: &Path) -> u64 {
    let Ok(meta) = std::fs::metadata(path) else {
        return 0;
    };
    if !meta.is_file() || meta.len() > MAX_COUNTED_BYTES {
        return 0;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return 0;
    };
    if bytes.contains(&0) {
        return 0;
    }
    let newlines = bytes.iter().filter(|b| **b == b'\n').count() as u64;
    newlines + u64::from(bytes.last().is_some_and(|b| *b != b'\n'))
}

pub(crate) async fn status(
    root: &Path,
    is_secret: impl Fn(&Path) -> bool + Send + Sync + 'static,
) -> Result<GitStatus, String> {
    let (top, prefix, root_real) = repo(root).await?;
    let raw = git::run(
        &top,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )
    .await?;
    let staged = numstat(&git::run(&top, &["diff", "--cached", "--numstat", "-z", "--no-renames"]).await?);
    let unstaged = numstat(&git::run(&top, &["diff", "--numstat", "-z", "--no-renames"]).await?);
    // Reading files and resolving links block: off the runtime's threads.
    tokio::task::spawn_blocking(move || {
        let mut out = GitStatus {
            branch: None,
            detached: false,
            head: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            files: Vec::new(),
            truncated: false,
        };
        let side = |c: char| if c == '.' { " ".to_string() } else { c.to_string() };
        let mut entries = raw.split('\0');
        while let Some(entry) = entries.next() {
            if let Some(header) = entry.strip_prefix("# ") {
                let (key, value) = header.split_once(' ').unwrap_or((header, ""));
                match key {
                    "branch.oid" => {
                        out.head = (value != "(initial)").then(|| value.chars().take(7).collect())
                    }
                    "branch.head" if value == "(detached)" => out.detached = true,
                    "branch.head" => out.branch = Some(value.to_string()),
                    "branch.upstream" => out.upstream = Some(value.to_string()),
                    "branch.ab" => {
                        let mut n = value
                            .split(' ')
                            .map(|v| v.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                        (out.ahead, out.behind) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
                    }
                    _ => {}
                }
                continue;
            }
            let kind = entry.chars().next();
            // `1`: ordinary, `2`: renamed or copied (the old name follows as its own entry), `u`:
            // unmerged, `?`: untracked. Ignored entries are not asked for.
            let (xy, path) = match kind {
                Some('1') => (entry.get(2..4), entry.splitn(9, ' ').nth(8)),
                Some('2') => {
                    entries.next();
                    (entry.get(2..4), entry.splitn(10, ' ').nth(9))
                }
                Some('u') => (entry.get(2..4), entry.splitn(11, ' ').nth(10)),
                Some('?') => (Some("??"), entry.get(2..)),
                _ => continue,
            };
            let (Some(xy), Some(path)) = (xy, path) else {
                continue;
            };
            let Some(inside) = path.strip_prefix(&prefix) else {
                continue;
            };
            if !shown(&top, &root_real, path, &is_secret) {
                continue;
            }
            if out.files.len() >= MAX_STATUS_FILES {
                out.truncated = true;
                break;
            }
            let mut chars = xy.chars();
            let (x, y) = (chars.next().unwrap_or('.'), chars.next().unwrap_or('.'));
            let (staged_n, unstaged_n) = (staged.get(path), unstaged.get(path));
            let untracked = kind == Some('?');
            let (added, removed) = if untracked {
                (lines_of(&top.join(path)), 0)
            } else {
                unstaged_n.copied().unwrap_or_default()
            };
            out.files.push(GitFileStatus {
                path: inside.to_string(),
                index: if untracked { "?".into() } else { side(x) },
                worktree: if untracked { "?".into() } else { side(y) },
                conflicted: kind == Some('u'),
                staged_added: staged_n.map_or(0, |n| n.0),
                staged_removed: staged_n.map_or(0, |n| n.1),
                added,
                removed,
            });
        }
        out
    })
    .await
    .map_err(|e| e.to_string())
}

fn commit_of(record: &str) -> Option<GitCommit> {
    let mut f = record.trim_start_matches(['\n', '\0']).split('\x1f');
    let hash = f.next().filter(|h| !h.is_empty())?.to_string();
    let short = f.next()?.to_string();
    let parents = f
        .next()?
        .split(' ')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let author = f.next()?.to_string();
    let date = f.next()?.to_string();
    let subject = f.next()?.to_string();
    let refs = f
        .next()
        .unwrap_or_default()
        .split(", ")
        .filter(|r| !r.is_empty())
        .map(|r| r.replace("HEAD -> ", "HEAD → "))
        .collect();
    Some(GitCommit {
        hash,
        short,
        parents,
        author,
        date,
        subject,
        refs,
    })
}

/// A commit named by a hex id or a ref name, as its full id. Anything git could take for an
/// option or a revision expression (`a..b`, `x:path`, `@{-1}`) is refused before git is run.
async fn resolve_commit(top: &Path, name: &str) -> Result<String, String> {
    let plain = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '^'])
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-' | '@' | '^' | '~'));
    if !plain {
        return Err(format!("`{name}` is not a commit id or a ref name"));
    }
    let spec = format!("{name}^{{commit}}");
    let found = git::run(
        top,
        &["rev-parse", "--verify", "--quiet", "--end-of-options", &spec],
    )
    .await;
    match found {
        Ok(id) if !id.trim().is_empty() => Ok(id.trim().to_string()),
        _ => Err(format!("no commit is named `{name}`")),
    }
}

pub(crate) async fn log(
    root: &Path,
    limit: Option<u32>,
    from: Option<&str>,
    skip: Option<u32>,
) -> Result<GitLog, String> {
    let (top, prefix, _) = repo(root).await?;
    let limit = limit.unwrap_or(DEFAULT_LOG).clamp(1, MAX_LOG) as usize;
    let start = match from {
        Some(from) => resolve_commit(&top, from).await?,
        None if git::run(&top, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .await
            .is_ok() =>
        {
            "HEAD".to_string()
        }
        // Before the first commit there is no history.
        None => {
            return Ok(GitLog {
                commits: Vec::new(),
                more: false,
            });
        }
    };
    // Pages are counted from a start the caller pins: `--skip` of a topological order stays
    // right across merges, where "the ancestors of the last commit" would leave commits out.
    // One more than asked for says whether there is a next page.
    let count = (limit + 1).to_string();
    let skip = skip.unwrap_or(0).to_string();
    let format = format!("--format={LOG_FORMAT}%x1e");
    // The log of the folder, not of the whole repository.
    let spec = format!(":(top,literal){prefix}");
    let mut args = vec![
        "log",
        "--topo-order",
        "--decorate=short",
        "--no-show-signature",
        "--skip",
        &skip,
        "-n",
        &count,
        &format,
        "--end-of-options",
        &start,
        "--",
    ];
    if !prefix.is_empty() {
        args.push(&spec);
    }
    let text = git::run(&top, &args).await?;
    let mut commits: Vec<GitCommit> = text.split('\x1e').filter_map(commit_of).collect();
    let more = commits.len() > limit;
    commits.truncate(limit);
    Ok(GitLog { commits, more })
}

pub(crate) async fn show(
    root: &Path,
    commit: &str,
    path: Option<&str>,
    is_secret: IsSecret<'_>,
) -> Result<GitCommitDetail, String> {
    let (top, prefix, root_real) = repo(root).await?;
    // Checked before git runs: a secret or outside path is refused, not merely not found.
    let wanted = match path {
        Some(path) => {
            let path = path.replace('\\', "/");
            let written = written_path(root, &path)?;
            if is_secret(&written) {
                return Err(format!("`{path}` is a secret file and is not shown"));
            }
            Some(format!("{prefix}{path}"))
        }
        None => None,
    };
    let id = resolve_commit(&top, commit).await?;
    let format = format!("--format={LOG_FORMAT}%x1f%b");
    let head = git::run(
        &top,
        &[
            "show",
            "-s",
            "--no-show-signature",
            "--decorate=short",
            &format,
            "--end-of-options",
            &id,
        ],
    )
    .await?;
    // The body is the eighth field; the first seven are the commit.
    let mut at = 0;
    for _ in 0..7 {
        at += head[at..].find('\x1f').ok_or("the commit could not be read")? + 1;
    }
    let commit = commit_of(&head[..at - 1]).ok_or("the commit could not be read")?;
    let body = head[at..].trim().to_string();
    // A merge is shown against its first parent; a root commit against the empty tree.
    let base = match commit.parents.first() {
        Some(parent) => parent.clone(),
        None => git::run(&top, &["hash-object", "-t", "tree", "--stdin"])
            .await?
            .trim()
            .to_string(),
    };
    let spec = format!(":(top,literal){}", wanted.as_deref().unwrap_or(&prefix));
    let narrowed = wanted.is_some() || !prefix.is_empty();
    let diff = |extra: &[&str]| {
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        args.extend(extra);
        args.extend([base.as_str(), id.as_str(), "--"]);
        if narrowed {
            args.push(spec.as_str());
        }
        let top = top.clone();
        let args: Vec<String> = args.into_iter().map(str::to_string).collect();
        async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            git::run(&top, &args).await
        }
    };
    if let Some(wanted) = wanted {
        let patch = git::split(&diff(&[]).await?)
            .into_iter()
            .find(|d| d.path == wanted)
            .map(|d| d.text);
        return Ok(GitCommitDetail {
            commit,
            body,
            files: Vec::new(),
            patch,
        });
    }
    if narrowed && diff(&["--name-only"]).await?.trim().is_empty() {
        return Err(format!(
            "the commit `{}` changes nothing in the session's folder",
            commit.short
        ));
    }
    let counts = numstat(&diff(&["--numstat", "-z"]).await?);
    let names = diff(&["--name-status", "-z"]).await?;
    let mut files = Vec::new();
    let mut it = names.split('\0');
    while let (Some(status), Some(path)) = (it.next(), it.next()) {
        let Some(inside) = path.strip_prefix(&prefix) else {
            continue;
        };
        if !shown(&top, &root_real, path, is_secret) {
            continue;
        }
        let (added, removed) = counts.get(path).copied().unwrap_or_default();
        files.push(ChangedFile {
            path: inside.to_string(),
            status: status.chars().take(1).collect(),
            added,
            removed,
        });
    }
    Ok(GitCommitDetail {
        commit,
        body,
        files,
        patch: None,
    })
}

/// The changed files that `paths` name (a file, or a folder and what is under it), with their
/// pathspecs from the repository's top. Only what the status shows can be named, so a folder
/// never reaches a secret file or a link that leaves the session's folder.
async fn named<S>(
    root: &Path,
    paths: &[String],
    is_secret: &S,
) -> Result<(PathBuf, Vec<GitFileStatus>, String), String>
where
    S: Fn(&Path) -> bool + Send + Sync + Clone + 'static,
{
    if paths.is_empty() || paths.len() > 500 {
        return Err("name between 1 and 500 paths".to_string());
    }
    let (top, prefix, _) = repo(root).await?;
    let mut wanted = Vec::new();
    for path in paths {
        let path = path.replace('\\', "/");
        let path = path.trim_end_matches('/').trim_start_matches("./");
        if path.is_empty() || path.starts_with('-') {
            return Err(format!("`{path}` is not a path of the session's folder"));
        }
        let written = written_path(root, path)?;
        if is_secret(&written) {
            return Err(format!("`{path}` is a secret file and is left alone"));
        }
        wanted.push(path.to_string());
    }
    let files: Vec<GitFileStatus> = status(root, is_secret.clone())
        .await?
        .files
        .into_iter()
        .filter(|f| {
            wanted
                .iter()
                .any(|w| w == "." || f.path == *w || f.path.starts_with(&format!("{w}/")))
        })
        .collect();
    if files.is_empty() {
        return Err("none of those paths has changes".to_string());
    }
    // A folder git lists with a trailing `/` is another repository: its files are not ours.
    if let Some(f) = files.iter().find(|f| f.path.ends_with('/')) {
        return Err(format!(
            "`{}` is a repository of its own and is left alone",
            f.path
        ));
    }
    Ok((top, files, prefix))
}

/// Runs `head -- <pathspecs>`, in several runs when the command line would pass what Windows
/// allows (about 32k characters).
async fn with_specs(top: &Path, head: &[&str], prefix: &str, files: &[&GitFileStatus]) -> Result<(), String> {
    const MAX_LINE: usize = 20_000;
    let specs: Vec<String> = files
        .iter()
        .map(|f| format!(":(top,literal){prefix}{}", f.path))
        .collect();
    with_pathspecs(top, head, &specs, MAX_LINE).await
}

async fn with_pathspecs(top: &Path, head: &[&str], specs: &[String], max_line: usize) -> Result<(), String> {
    let mut at = 0;
    while at < specs.len() {
        let mut end = at;
        let mut size = 0;
        while end < specs.len() && (end == at || size + specs[end].len() < max_line) {
            size += specs[end].len() + 1;
            end += 1;
        }
        let mut args: Vec<&str> = head.to_vec();
        args.push("--");
        args.extend(specs[at..end].iter().map(String::as_str));
        git::run(top, &args).await?;
        at = end;
    }
    Ok(())
}

async fn has_head(top: &Path) -> bool {
    git::run(top, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .await
        .is_ok()
}

pub(crate) async fn stage<S>(root: &Path, paths: &[String], is_secret: S) -> Result<GitDone, String>
where
    S: Fn(&Path) -> bool + Send + Sync + Clone + 'static,
{
    let (top, files, prefix) = named(root, paths, &is_secret).await?;
    with_specs(&top, &["add"], &prefix, &files.iter().collect::<Vec<_>>()).await?;
    Ok(GitDone {
        paths: files.len() as u64,
    })
}

pub(crate) async fn unstage<S>(root: &Path, paths: &[String], is_secret: S) -> Result<GitDone, String>
where
    S: Fn(&Path) -> bool + Send + Sync + Clone + 'static,
{
    let (top, files, prefix) = named(root, paths, &is_secret).await?;
    // Unstaging a conflicted file would drop the conflict.
    if let Some(f) = files.iter().find(|f| f.conflicted) {
        return Err(format!("`{}` is in conflict: resolve it in the terminal", f.path));
    }
    let mut specs: Vec<String> = files
        .iter()
        .map(|f| format!(":(top,literal){prefix}{}", f.path))
        .collect();
    // Before the first commit there is no `HEAD` to reset to.
    if has_head(&top).await {
        // A staged rename is two paths in the index: reset both, or it stays half staged.
        let names = git::run(&top, &["diff", "--cached", "--name-status", "-z", "-M", "-C"]).await?;
        let mut it = names.split('\0');
        while let Some(code) = it.next() {
            if code.starts_with(['R', 'C']) {
                let (Some(old), Some(new)) = (it.next(), it.next()) else {
                    break;
                };
                if let Some(inside) = new.strip_prefix(&prefix)
                    && files.iter().any(|f| f.path == inside)
                {
                    specs.push(format!(":(top,literal){old}"));
                }
            } else {
                it.next();
            }
        }
        with_pathspecs(&top, &["reset", "-q"], &specs, 20_000).await?;
    } else {
        with_pathspecs(
            &top,
            &["rm", "--cached", "-r", "-q", "--ignore-unmatch"],
            &specs,
            20_000,
        )
        .await?;
    }
    Ok(GitDone {
        paths: files.len() as u64,
    })
}

pub(crate) async fn discard<S>(
    root: &Path,
    paths: &[String],
    untracked: bool,
    busy: &(dyn Fn() -> bool + Send + Sync),
    is_secret: S,
) -> Result<GitDone, String>
where
    S: Fn(&Path) -> bool + Send + Sync + Clone + 'static,
{
    let (top, files, prefix) = named(root, paths, &is_secret).await?;
    if let Some(f) = files.iter().find(|f| f.conflicted) {
        return Err(format!("`{}` is in conflict: resolve it in the terminal", f.path));
    }
    let (new, tracked): (Vec<_>, Vec<_>) = files.iter().partition(|f| f.index == "?");
    if let Some(f) = new.first()
        && !untracked
    {
        return Err(format!(
            "`{}` is not tracked by git: discarding deletes it; pass `untracked: true` to do that",
            f.path
        ));
    }
    let tracked: Vec<&GitFileStatus> = tracked.into_iter().filter(|f| f.worktree != " ").collect();
    // The check of the caller came before the queue and the status: look again before changing files.
    if busy() {
        return Err("the agents are working: discard when they are idle".to_string());
    }
    with_specs(&top, &["restore", "--worktree"], &prefix, &tracked).await?;
    with_specs(&top, &["clean", "-f", "-q"], &prefix, &new).await?;
    Ok(GitDone {
        paths: files.len() as u64,
    })
}

pub(crate) async fn commit(
    root: &Path,
    message: &str,
    amend: bool,
    is_secret: impl Fn(&Path) -> bool + Send + Sync + 'static,
) -> Result<GitCommitted, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err("the commit message is empty".to_string());
    }
    if message.len() > 100_000 || message.contains('\0') {
        return Err("the commit message is not acceptable".to_string());
    }
    let (top, prefix, _) = repo(root).await?;
    let gitdir = git::run(&top, &["rev-parse", "--absolute-git-dir"]).await?;
    for (marker, what) in [
        ("MERGE_HEAD", "a merge"),
        ("rebase-merge", "a rebase"),
        ("rebase-apply", "a rebase"),
        ("CHERRY_PICK_HEAD", "a cherry-pick"),
        ("REVERT_HEAD", "a revert"),
    ] {
        if Path::new(gitdir.trim()).join(marker).exists() {
            return Err(format!("{what} is in progress: finish it in the terminal"));
        }
    }
    if amend && !has_head(&top).await {
        return Err("there is no commit to amend".to_string());
    }
    let staged = git::run(&top, &["diff", "--cached", "--name-only", "--no-renames", "-z"]).await?;
    let names: Vec<&str> = staged.split('\0').filter(|n| !n.is_empty()).collect();
    if names.is_empty() && !amend {
        return Err("nothing is staged".to_string());
    }
    for name in names {
        if !name.starts_with(&prefix) || is_secret(&top.join(name)) {
            return Err(
                "a staged file is outside the session's folder or is a secret file: unstage it in the terminal first"
                    .to_string(),
            );
        }
    }
    let done = git::commit_with(&top, message, false, amend).await;
    if done.status != "exit code: 0" {
        return Err(format!("{}\n{}", done.status, done.output).trim().to_string());
    }
    let hash = git::run(&top, &["rev-parse", "HEAD"]).await?.trim().to_string();
    let short = hash.chars().take(7).collect();
    Ok(GitCommitted { hash, short })
}
