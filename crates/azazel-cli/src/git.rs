//! What `/diff` and `/commit` need from git: the working tree's changes file by file, and a
//! commit made as the user. The terminal commands never amend a commit or push; the page's Git
//! panel (`azazel serve`) also switches branches, fetches, pulls (fast-forward only) and pushes,
//! through [`fetch`], [`pull`] and [`push`], each with a fixed command line and no prompts.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// A file's diff larger than this is cut; the viewer renders every row of what it is given.
const MAX_FILE_DIFF_BYTES: usize = 400_000;
/// An untracked file larger than this is named, not shown.
const MAX_UNTRACKED_BYTES: u64 = 256_000;
const MAX_UNTRACKED_FILES: usize = 300;
/// How much of the diff the model that drafts a commit message is given.
const MAX_DRAFT_DIFF_BYTES: usize = 40_000;
const CUT_NOTE: &str = "[diff cut here]";

/// The changes to one file.
#[derive(Debug, Clone, PartialEq)]
pub struct FileDiff {
    /// The path with what happened to it: `src/lib.rs  +3 −1`, `notes.md (new)  +12`.
    pub file: String,
    /// The path alone, `old → new` for a renamed file.
    pub path: String,
    /// What happened to the file, as `git status` says it: `M`, `A`, `D`, `R`, or `?` for a
    /// file git does not track.
    pub status: char,
    pub added: usize,
    pub removed: usize,
    /// The file's unified diff, from its `---` and `+++` lines on.
    pub text: String,
    /// A row that is a note ("N more untracked files"), not a file anyone can ask for.
    pub note: bool,
}

fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        // Paths as they are, not octal escapes, and never a pager. No fsmonitor hook: it is a
        // program from the repository's config. Filters (`filter.*.clean`, `.process`) have no
        // general off switch and do run on modified files in `git diff` and `git status`. A
        // clone cannot set them in `.git/config`, but it can carry a folder laid out as a bare
        // repository with a config of its own: `safe.bareRepository` keeps git from taking such
        // a folder for one.
        .args([
            "-c",
            "safe.bareRepository=explicit",
            "-c",
            "core.quotepath=false",
            "-c",
            "core.fsmonitor=false",
            "--no-pager",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .envs(azazel_core::process::no_prompts_env())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

/// The most of git's output that is read; a patch that large is cut anyway, and the rest is never
/// held in memory.
const MAX_OUTPUT_BYTES: usize = 32 << 20;

/// Runs git in `dir`; the output on success, what git said otherwise.
pub(crate) async fn run(dir: &Path, args: &[&str]) -> Result<String, String> {
    run_capped(dir, args, MAX_OUTPUT_BYTES).await
}

/// Like [`run`], but reads at most `max` bytes of output and stops git once it has them.
pub(crate) async fn run_capped(dir: &Path, args: &[&str], max: usize) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    let mut child = git(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git could not be started: {e}"))?;
    let (mut stdout, stderr) = match (child.stdout.take(), child.stderr.take()) {
        (Some(out), Some(err)) => (out, err),
        _ => return Err("git could not be started: no pipes".to_string()),
    };
    let errors = tokio::spawn(async move {
        let mut said = Vec::new();
        let _ = stderr.take(64_000).read_to_end(&mut said).await;
        said
    });
    let mut out = Vec::new();
    let read = (&mut stdout).take(max as u64 + 1).read_to_end(&mut out).await;
    let capped = out.len() > max;
    if capped {
        out.truncate(max);
        // Git is still writing: stop it rather than wait for the rest.
        let _ = child.kill().await;
    }
    drop(stdout);
    let status = child
        .wait()
        .await
        .map_err(|e| format!("git could not be run: {e}"))?;
    let said = errors.await.unwrap_or_default();
    if capped || (status.success() && read.is_ok()) {
        return Ok(String::from_utf8_lossy(&out).into_owned());
    }
    let said = String::from_utf8_lossy(&said).trim().to_string();
    Err(if said.is_empty() {
        format!("git {} failed", args.first().copied().unwrap_or_default())
    } else {
        said
    })
}

/// The top directory of the repository `dir` is in; `None` outside a repository or without git.
pub async fn toplevel(dir: &Path) -> Option<PathBuf> {
    let top = run(dir, &["rev-parse", "--show-toplevel"]).await.ok()?;
    let top = top.trim();
    (!top.is_empty()).then(|| PathBuf::from(top))
}

/// How many files of the repository `dir` is in differ from the last commit, untracked ones
/// included; `None` outside a repository or without git.
pub async fn changed_files(dir: &Path) -> Option<usize> {
    let status = run(dir, &["status", "--porcelain"]).await.ok()?;
    Some(status.lines().filter(|line| !line.trim().is_empty()).count())
}

/// What the working tree is compared with: `HEAD`, or the empty tree before the first commit.
async fn base(top: &Path) -> Result<String, String> {
    if run(top, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .await
        .is_ok()
    {
        return Ok("HEAD".to_string());
    }
    // Standard input is empty, so this is the id of a tree with nothing in it.
    let empty = run(top, &["hash-object", "-t", "tree", "--stdin"]).await?;
    Ok(empty.trim().to_string())
}

pub(crate) fn cut(text: &mut String, max: usize) {
    if text.len() > max {
        let mut at = max;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        text.truncate(at);
        text.push_str(&format!("\n{CUT_NOTE}"));
    }
}

/// A path as git prints it in a diff header, without the quotes it puts around unusual names.
fn unquote(path: &str) -> &str {
    path.trim().trim_matches('"')
}

/// Splits the output of `git diff` into its files. Anything before the first file (a diffstat)
/// is left out.
pub fn split(diff: &str) -> Vec<FileDiff> {
    let mut files = Vec::new();
    let mut header: Option<&str> = None;
    let mut lines: Vec<&str> = Vec::new();
    for line in diff.lines() {
        if let Some(names) = line.strip_prefix("diff --git ") {
            if let Some(header) = header.replace(names) {
                files.push(file_diff(header, &lines));
            }
            lines.clear();
        } else if header.is_some() {
            lines.push(line);
        }
    }
    if let Some(header) = header {
        files.push(file_diff(header, &lines));
    }
    files
}

/// One file of a diff: `header` is what followed `diff --git`, `lines` the rest up to the next file.
fn file_diff(header: &str, lines: &[&str]) -> FileDiff {
    let (mut old, mut new, mut renamed_from) = (None, None, None);
    let (mut created, mut deleted) = (false, false);
    let (mut added, mut removed) = (0usize, 0usize);
    let mut in_hunks = false;
    for line in lines {
        if line.starts_with("@@") {
            in_hunks = true;
        } else if in_hunks {
            match line.as_bytes().first() {
                Some(b'+') => added += 1,
                Some(b'-') => removed += 1,
                _ => {}
            }
        } else if let Some(path) = line.strip_prefix("--- ") {
            old = unquote(path).strip_prefix("a/").map(str::to_string);
        } else if let Some(path) = line.strip_prefix("+++ ") {
            new = unquote(path).strip_prefix("b/").map(str::to_string);
        } else if let Some(path) = line.strip_prefix("rename from ") {
            renamed_from = Some(unquote(path).to_string());
        } else if let Some(path) = line.strip_prefix("rename to ") {
            new = Some(unquote(path).to_string());
        } else if line.starts_with("new file mode") {
            created = true;
        } else if line.starts_with("deleted file mode") {
            deleted = true;
        }
    }
    // A change of mode alone, or a binary file, names the file in the header only.
    let from_header = || {
        let names = unquote(header);
        let name = names.rsplit_once(" b/").map_or(names, |(_, name)| name);
        unquote(name).to_string()
    };
    let mut file = new.or(old).unwrap_or_else(from_header);
    let mut status = 'M';
    if let Some(from) = renamed_from.filter(|from| *from != file) {
        file = format!("{from} → {file}");
        status = 'R';
    }
    let path = file.clone();
    if created {
        status = 'A';
        file.push_str(" (new)");
    } else if deleted {
        status = 'D';
        file.push_str(" (deleted)");
    }
    if added > 0 {
        file.push_str(&format!("  +{added}"));
    }
    if removed > 0 {
        file.push_str(&format!("{}−{removed}", if added > 0 { " " } else { "  " }));
    }
    let mut text = lines
        .iter()
        .filter(|line| !line.starts_with("index "))
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    cut(&mut text, MAX_FILE_DIFF_BYTES);
    FileDiff {
        file,
        path,
        status,
        added,
        removed,
        text,
        note: false,
    }
}

/// An untracked file as the diff that adding it would be.
fn untracked_diff(top: &Path, relative: &str) -> FileDiff {
    let path = top.join(relative);
    let file = format!("{relative} (untracked)");
    let note = |text: String| FileDiff {
        file: file.clone(),
        path: relative.to_string(),
        status: '?',
        added: 0,
        removed: 0,
        text,
        note: false,
    };
    // Not `metadata`: a link is shown as its target text, as git does, and never read through.
    let size = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return match std::fs::read_link(&path) {
                Ok(target) => {
                    let target = target.to_string_lossy().replace('\\', "/");
                    FileDiff {
                        file: format!("{file}  +1"),
                        path: relative.to_string(),
                        status: '?',
                        added: 1,
                        removed: 0,
                        note: false,
                        text: format!(
                            "new file mode 120000\n--- /dev/null\n+++ b/{relative}\n@@ -0,0 +1 @@\n+{target}\n\\ No newline at end of file"
                        ),
                    }
                }
                Err(e) => note(format!("could not be read: {e}")),
            };
        }
        Ok(meta) if meta.is_file() => meta.len(),
        // A directory here is a repository of its own inside this one.
        Ok(_) => return note("a directory with its own repository; not shown".to_string()),
        Err(e) => return note(format!("could not be read: {e}")),
    };
    if size > MAX_UNTRACKED_BYTES {
        return note(format!("{size} bytes; too large to show"));
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => return note(format!("could not be read: {e}")),
    };
    let Ok(content) = String::from_utf8(bytes) else {
        return note(format!("binary file, {size} bytes"));
    };
    if content.contains('\0') {
        return note(format!("binary file, {size} bytes"));
    }
    let count = content.lines().count();
    let mut text = format!("new file\n--- /dev/null\n+++ b/{relative}\n");
    if count > 0 {
        // As git writes it: a range of one line has no count.
        let range = if count == 1 {
            "+1".to_string()
        } else {
            format!("+1,{count}")
        };
        text.push_str(&format!("@@ -0,0 {range} @@\n"));
        for line in content.lines() {
            text.push('+');
            text.push_str(line);
            text.push('\n');
        }
        if !content.ends_with('\n') {
            text.push_str("\\ No newline at end of file\n");
        }
    }
    FileDiff {
        file: format!("{file}  +{count}"),
        path: relative.to_string(),
        status: '?',
        added: count,
        removed: 0,
        text: text.trim_end().to_string(),
        note: false,
    }
}

/// Untracked files that are not ignored, as paths from the top of the repository.
async fn untracked(top: &Path, spec: &[&str]) -> Result<Vec<String>, String> {
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
    args.extend(spec);
    let listed = run(top, &args).await?;
    Ok(listed
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(|path| path.trim_end_matches('/').to_string())
        .collect())
}

/// One file's changes against `HEAD`, as a path from the top of the repository, without
/// diffing the rest of the tree; `None` when the file is unchanged.
pub async fn file_against_head(top: &Path, relative: &str) -> Result<Option<FileDiff>, String> {
    let base = base(top).await?;
    let spec = format!(":(top,literal){relative}");
    let tracked = run(
        top,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &base,
            "--",
            &spec,
        ],
    )
    .await?;
    // Only the file asked for: a spec that names a folder matches everything below it.
    let found = split(&tracked)
        .into_iter()
        .find(|d| d.path.rsplit(" -> ").next() == Some(relative));
    if found.is_some() {
        return Ok(found);
    }
    let new = run(
        top,
        &["ls-files", "--others", "--exclude-standard", "-z", "--", &spec],
    )
    .await?;
    Ok(new
        .split('\0')
        .any(|p| p.trim_end_matches('/') == relative)
        .then(|| untracked_diff(top, relative)))
}

/// The working tree against `HEAD`, one entry per file: changes to tracked files, staged or not,
/// then untracked files as additions.
pub async fn working_tree(top: &Path) -> Result<Vec<FileDiff>, String> {
    let base = base(top).await?;
    tree_against(top, &base, "", &[]).await
}

/// Like [`working_tree`], for the files below `prefix` (a path from the top, empty for all, else
/// ending in `/`); untracked files outside it do not count towards the cut.
pub async fn working_tree_under(top: &Path, prefix: &str) -> Result<Vec<FileDiff>, String> {
    let base = base(top).await?;
    tree_against(top, &base, prefix, &[]).await
}

/// The pathspecs that match everything but `skip`, after `--`; none when nothing is skipped.
fn without(skip: &[String]) -> Vec<String> {
    if skip.is_empty() {
        return Vec::new();
    }
    let mut specs = vec![":(top)".to_string()];
    specs.extend(skip.iter().map(|path| format!(":(top,exclude,literal){path}")));
    specs
}

/// One change as git lists it: its paths, two for a rename or a copy.
type Named = Vec<String>;

/// The paths of the changes with a secret on either side, and how many changes those are.
fn secret_among(changes: &[Named], top: &Path, is_secret: &dyn Fn(&Path) -> bool) -> (Vec<String>, usize) {
    let secret: Vec<&Named> = changes
        .iter()
        .filter(|paths| paths.iter().any(|path| is_secret(&top.join(path))))
        .collect();
    let count = secret.len();
    (secret.into_iter().flatten().cloned().collect(), count)
}

/// [`working_tree`], or [`against`] with a `reference`, without the files `is_secret` names, and
/// how many those are.
pub async fn diff_without(
    top: &Path,
    reference: Option<&str>,
    is_secret: impl Fn(&Path) -> bool,
) -> Result<(Vec<FileDiff>, usize), String> {
    let base = match reference {
        Some(reference) => checked_reference(top, reference).await?,
        None => base(top).await?,
    };
    let range = base.contains("..");
    let listed = run(top, &["diff", "--name-status", "-z", "-M", &base, "--"]).await?;
    let mut fields = listed.split('\0').filter(|field| !field.is_empty());
    let mut changes: Vec<Named> = Vec::new();
    while let Some(status) = fields.next() {
        let paths = if status.starts_with(['R', 'C']) { 2 } else { 1 };
        changes.push(fields.by_ref().take(paths).map(str::to_string).collect());
    }
    if !range {
        changes.extend(untracked(top, &[]).await?.into_iter().map(|path| vec![path]));
    }
    let (skip, count) = secret_among(&changes, top, &is_secret);
    let files = if range {
        range_diff(top, &base, &skip).await?
    } else {
        tree_against(top, &base, "", &skip).await?
    };
    Ok((files, count))
}

/// The working tree against `reference` (a commit, a branch, a tag), untracked files included as
/// additions; or, for a range (`main..topic`, `main...topic`), what changed between its ends.
pub async fn against(top: &Path, reference: &str) -> Result<Vec<FileDiff>, String> {
    let reference = checked_reference(top, reference).await?;
    if reference.contains("..") {
        return range_diff(top, &reference, &[]).await;
    }
    tree_against(top, &reference, "", &[]).await
}

/// `reference` when it is safe to hand to git: a range, or something that names a commit.
async fn checked_reference(top: &Path, reference: &str) -> Result<String, String> {
    // Never an option to git, whatever was typed.
    if reference.starts_with('-') || reference.trim().is_empty() {
        return Err(format!("`{reference}` is not a commit"));
    }
    if !reference.contains("..") {
        let commit = format!("{reference}^{{commit}}");
        if run(top, &["rev-parse", "--verify", "--quiet", &commit])
            .await
            .is_err()
        {
            return Err(format!("no commit, branch or tag is named `{reference}`"));
        }
    }
    Ok(reference.to_string())
}

async fn range_diff(top: &Path, range: &str, skip: &[String]) -> Result<Vec<FileDiff>, String> {
    let skipped = without(skip);
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        range,
        "--",
    ];
    args.extend(skipped.iter().map(String::as_str));
    Ok(split(&run(top, &args).await?))
}

async fn tree_against(
    top: &Path,
    base: &str,
    prefix: &str,
    skip: &[String],
) -> Result<Vec<FileDiff>, String> {
    let skipped = without(skip);
    let inside = format!(":(top,literal){prefix}");
    let mut spec: Vec<&str> = skipped.iter().map(String::as_str).collect();
    if !prefix.is_empty() {
        // `skip` is empty here: only the web page asks for a prefix, and it filters by itself.
        spec = vec![&inside];
    }
    let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv", base, "--"];
    args.extend(&spec);
    let tracked = run(top, &args).await?;
    let mut files = split(&tracked);
    let mut only = vec!["--"];
    only.extend(&spec);
    let new = untracked(top, if spec.is_empty() { &[] } else { &only }).await?;
    let hidden = new.len().saturating_sub(MAX_UNTRACKED_FILES);
    // Reads the files: not on a runtime worker.
    let shown: Vec<String> = new.iter().take(MAX_UNTRACKED_FILES).cloned().collect();
    let owned = top.to_path_buf();
    let diffs = tokio::task::spawn_blocking(move || {
        shown
            .iter()
            .map(|relative| untracked_diff(&owned, relative))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| e.to_string())?;
    files.extend(diffs);
    if hidden > 0 {
        let file = format!("{hidden} more untracked files");
        files.push(FileDiff {
            path: file.clone(),
            note: true,
            file,
            status: '?',
            added: 0,
            removed: 0,
            text: "not shown".to_string(),
        });
    }
    Ok(files)
}

/// A row of `git status`.
struct Entry {
    /// Part of it is staged.
    staged: bool,
    paths: Named,
}

async fn status_entries(top: &Path) -> Result<Vec<Entry>, String> {
    let listed = run(top, &["status", "--porcelain", "-z", "--untracked-files=all"]).await?;
    let mut fields = listed.split('\0').filter(|field| !field.is_empty());
    let mut entries = Vec::new();
    while let Some(field) = fields.next() {
        let (Some(code), Some(path)) = (field.get(..2), field.get(3..)) else {
            continue;
        };
        let mut paths = vec![path.to_string()];
        if code.contains(['R', 'C']) {
            paths.extend(fields.next().map(str::to_string));
        }
        entries.push(Entry {
            staged: !code.starts_with([' ', '?']),
            paths,
        });
    }
    Ok(entries)
}

/// What a commit would be made from.
#[derive(Debug, Clone, PartialEq)]
pub struct Changes {
    /// `git status --short`.
    pub status: String,
    /// The staged diff when something is staged; otherwise every change, untracked files included.
    pub diff: String,
    /// Whether anything is staged. When nothing is, committing means staging everything first.
    pub staged: bool,
    /// The subjects of the last ten commits, newest first, for their style.
    pub subjects: Vec<String>,
    /// Secret files with changes that are not staged: staging everything leaves them out.
    pub left_out: Vec<String>,
}

/// The changes waiting to be committed; `None` when the working tree is clean.
pub async fn changes(top: &Path) -> Result<Option<Changes>, String> {
    changes_without(top, |_| false).await
}

/// Like [`changes`], leaving out the files `is_secret` names (their diffs and status rows), for
/// text that goes to a model. `staged` speaks of every file, the secret ones too.
pub async fn changes_without(
    top: &Path,
    is_secret: impl Fn(&Path) -> bool,
) -> Result<Option<Changes>, String> {
    let entries = status_entries(top).await?;
    if entries.is_empty() {
        return Ok(None);
    }
    let staged = entries.iter().any(|entry| entry.staged);
    let named: Vec<Named> = entries.iter().map(|entry| entry.paths.clone()).collect();
    let (skip, _) = secret_among(&named, top, &is_secret);
    let left_out = entries
        .iter()
        .filter(|entry| !entry.staged && entry.paths.iter().any(|p| skip.contains(p)))
        .filter_map(|entry| entry.paths.first().cloned())
        .collect();
    let skipped = without(&skip);
    let skipped: Vec<&str> = skipped.iter().map(String::as_str).collect();
    let mut args = vec!["status", "--short", "--"];
    args.extend(&skipped);
    let status = run(top, &args).await?;
    let diff = if staged {
        let mut args = vec![
            "diff",
            "--cached",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--",
        ];
        args.extend(&skipped);
        run(top, &args).await?
    } else {
        let base = base(top).await?;
        tree_against(top, &base, "", &skip)
            .await?
            .iter()
            .map(|file| format!("{}\n{}", file.file, file.text))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    // A repository without a commit yet has no log; that is not an error here.
    let subjects = run(top, &["log", "-10", "--format=%s"])
        .await
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    Ok(Some(Changes {
        status: status.trim_end().to_string(),
        diff,
        staged,
        subjects,
        left_out,
    }))
}

/// Style rules for text a person will read, added to the request that drafts a commit message or
/// a pull request (the short form of the `writing-style` skill). It is part of every such request,
/// so keep it short.
pub const WRITING_RULES: &str = "Write it as a person would: plain words, what changed and why. \
No filler (\"This commit\", \"Overall\"), no inflated words (robust, seamless, crucial, enhance), no claims \
of significance, no vague \"improvements\": name the thing that changed. Add no fact the changes do not show.\n";

/// What the model that drafts the commit message is asked.
pub fn message_request(changes: &Changes, hint: &str) -> String {
    let mut out = String::from(
        "Write the git commit message for the changes below.\n\n\
         - First line: a summary of at most 72 characters, in the imperative, without a full stop.\n\
         - Only when the change needs explaining, add a blank line and a short body that says what \
         changed and why, wrapped at 72 columns.\n\
         - Follow the style of the recent subjects (prefixes, capitals, tense) when there are any.\n\
         - Reply with the message only: no quotes, no code fence, nothing before or after it.\n",
    );
    out.push_str(WRITING_RULES);
    if !hint.trim().is_empty() {
        out.push_str(&format!("\nThe author says about this commit: {}\n", hint.trim()));
    }
    if !changes.subjects.is_empty() {
        out.push_str(&format!("\nRecent subjects:\n{}\n", changes.subjects.join("\n")));
    }
    let mut diff = changes.diff.clone();
    cut(&mut diff, MAX_DRAFT_DIFF_BYTES);
    let diff = azazel_tui::text::redact(&diff);
    out.push_str(&format!(
        "\ngit status --short:\n{}\n\n{}:\n{diff}\n",
        changes.status,
        if changes.staged {
            "The staged changes, which are what is committed"
        } else {
            "The changes, all of which are committed"
        }
    ));
    out
}

/// A drafted message as it goes into the input: without a code fence or quotes around it.
pub fn clean_message(reply: &str) -> String {
    let mut text = reply.trim();
    if let Some(rest) = text.strip_prefix("```") {
        // The fence's first line may name a language.
        let rest = rest.split_once('\n').map_or("", |(_, rest)| rest);
        text = rest.trim_end().strip_suffix("```").unwrap_or(rest).trim();
    }
    let unquoted = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|inner| !inner.contains('"'));
    unquoted.unwrap_or(text).trim().to_string()
}

/// A branch name git accepts as `refs/heads/<name>`, and that cannot be taken for an option or a
/// revision expression (`@{-1}`).
async fn checked_branch(top: &Path, name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 200 || name.starts_with('-') {
        return Err("that is not a branch name".to_string());
    }
    run(top, &["check-ref-format", &format!("refs/heads/{name}")])
        .await
        .map(|_| ())
        .map_err(|_| "that is not a branch name".to_string())
}

/// The current branch (`None` when `HEAD` is detached) and the local branches.
pub async fn branches(top: &Path) -> Result<(Option<String>, Vec<String>), String> {
    let list = run(top, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]).await?;
    let current = run(top, &["branch", "--show-current"]).await?.trim().to_string();
    let mut names: Vec<String> = list.lines().map(str::to_string).collect();
    // Before the first commit the branch exists only as `HEAD`.
    if !current.is_empty() && !names.contains(&current) {
        names.push(current.clone());
    }
    Ok(((!current.is_empty()).then_some(current), names))
}

/// Makes the branch `name` at `HEAD` and switches to it.
pub async fn create_branch(top: &Path, name: &str) -> Result<(), String> {
    checked_branch(top, name).await?;
    run(top, &["switch", "-c", name]).await.map(|_| ())
}

/// Switches to the existing branch `name`.
pub async fn switch(top: &Path, name: &str) -> Result<(), String> {
    checked_branch(top, name).await?;
    run(top, &["switch", name]).await.map(|_| ())
}

/// Long, because what these commands run writes to the repository: killing git in the middle of
/// a pull leaves `index.lock` behind.
const NET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Runs git for a command that talks to a remote. It runs in a process group of its own, so that
/// the timeout also ends git's helpers, and with `gh` of the sign-in in `config` as the only
/// credential helper, so nothing of the host user's configuration is asked.
pub async fn run_net(dir: &Path, args: &[&str], config: &Path) -> Result<String, String> {
    let command = azazel_core::process::helper_command("git", |c| {
        c.current_dir(dir)
            .args([
                "-c",
                "safe.bareRepository=explicit",
                "-c",
                "core.quotepath=false",
                "-c",
                "core.fsmonitor=false",
                "--no-pager",
                "-c",
                "credential.helper=",
                "-c",
                "credential.helper=!gh auth git-credential",
            ])
            .args(args)
            .envs(azazel_core::process::no_prompts_env())
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GH_CONFIG_DIR", config)
            .stdin(Stdio::null());
    });
    let verb = args.first().copied().unwrap_or_default();
    let out = tokio::time::timeout(NET_TIMEOUT, azazel_core::process::helper_output(command))
        .await
        .map_err(|_| format!("git {verb} did not finish in {} s", NET_TIMEOUT.as_secs()))?
        .map_err(|e| format!("git could not be started: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if said.is_empty() {
        format!("git {verb} failed")
    } else {
        said
    })
}

pub async fn fetch(top: &Path, config: &Path) -> Result<String, String> {
    run_net(top, &["fetch", "--prune"], config).await
}

/// Fast-forward only: a pull never makes a merge commit or rewrites history.
pub async fn pull(top: &Path, config: &Path) -> Result<String, String> {
    run_net(top, &["pull", "--ff-only"], config).await
}

/// Sends the current branch; one with no upstream yet goes to `origin` and is set to track it.
pub async fn push(top: &Path, config: &Path) -> Result<String, String> {
    if run(
        top,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .await
    .is_ok()
    {
        run_net(top, &["push"], config).await
    } else {
        run_net(top, &["push", "-u", "origin", "HEAD"], config).await
    }
}

/// `text` with the user name and password of every `scheme://user:pass@host` taken out.
pub fn strip_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        out.push_str(&rest[..at + 3]);
        rest = &rest[at + 3..];
        let end = rest
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(rest.len());
        let authority = &rest[..end];
        out.push_str(authority.rsplit_once('@').map_or(authority, |(_, host)| host));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The address of `origin` with any user name, password or token taken out, for display.
pub async fn remote_url(top: &Path) -> Option<String> {
    let url = run(top, &["remote", "get-url", "origin"]).await.ok()?;
    Some(azazel_tui::text::redact(&strip_credentials(url.trim())).into_owned())
}

/// What a commit came to.
#[derive(Debug, Clone, PartialEq)]
pub struct Committed {
    /// The command line as the agent is told it.
    pub command: String,
    pub output: String,
    /// `exit code: 0`, as for a shell command.
    pub status: String,
}

/// Commits with `message` as the user would: their identity, their hooks, their signing. Never
/// amends and never pushes.
/// Commits what is staged, staging every change first with `stage_all`, but never a file
/// `is_secret` names: those are committed only when the user staged them.
pub async fn commit(
    top: &Path,
    message: &str,
    stage_all: bool,
    is_secret: impl Fn(&Path) -> bool,
) -> Committed {
    let mut skip = Vec::new();
    if stage_all {
        match status_entries(top).await {
            Ok(entries) => {
                let named: Vec<Named> = entries.into_iter().map(|entry| entry.paths).collect();
                skip = secret_among(&named, top, &is_secret).0;
            }
            // Without the list nothing can be left out.
            Err(why) => {
                return Committed {
                    command: "git add -A".to_string(),
                    output: why,
                    status: "nothing was committed: the changes could not be listed".to_string(),
                };
            }
        }
    }
    commit_from(top, message, stage_all, false, &skip).await
}

/// [`commit`], optionally replacing the last commit; only the web page's Git panel amends.
pub(crate) async fn commit_with(top: &Path, message: &str, amend: bool) -> Committed {
    commit_from(top, message, false, amend, &[]).await
}

async fn commit_from(top: &Path, message: &str, stage_all: bool, amend: bool, skip: &[String]) -> Committed {
    let subject = message.lines().next().unwrap_or_default();
    let command = if stage_all {
        let left = if skip.is_empty() {
            String::new()
        } else {
            format!(" (without {})", skip.join(", "))
        };
        format!("git add -A{left} && git commit -m \"{subject}\"")
    } else {
        format!("git commit -m \"{subject}\"")
    };
    let done = |output: String, status: String| Committed {
        command: command.clone(),
        output,
        status,
    };
    if stage_all {
        let skipped = without(skip);
        let mut args = vec!["add", "-A", "--"];
        args.extend(skipped.iter().map(String::as_str));
        if let Err(why) = run(top, &args).await {
            return done(why, "nothing was committed: staging failed".to_string());
        }
    }
    // The message goes in on standard input, so that no shell or argument quoting touches it.
    let mut child = match git(top)
        .args(["commit", "-F", "-"])
        .args(amend.then_some("--amend"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => return done(String::new(), format!("could not start: {e}")),
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(message.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    match child.wait_with_output().await {
        Ok(output) => {
            let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
            said.push_str(&String::from_utf8_lossy(&output.stderr));
            let status = match output.status.code() {
                Some(code) => format!("exit code: {code}"),
                None => "killed".to_string(),
            };
            done(said.trim_end().to_string(), status)
        }
        Err(e) => done(String::new(), format!("could not wait for git: {e}")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    struct Repo {
        dir: tempfile::TempDir,
    }

    impl Repo {
        async fn new() -> Repo {
            let dir = tempfile::tempdir().unwrap();
            let repo = Repo { dir };
            for args in [
                &["init", "-q"][..],
                &["config", "user.name", "Tester"],
                &["config", "user.email", "tester@example.invalid"],
                &["config", "core.autocrlf", "false"],
                &["config", "commit.gpgsign", "false"],
            ] {
                run(repo.path(), args).await.unwrap();
            }
            repo
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn write(&self, file: &str, content: &str) {
            let path = self.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }

        async fn commit_all(&self, message: &str) {
            let done = commit(self.path(), message, true, |_| false).await;
            assert_eq!(done.status, "exit code: 0", "{}", done.output);
        }
    }

    #[tokio::test]
    async fn secret_files_are_not_drafted_from_shown_or_staged_for_the_user() {
        let repo = Repo::new().await;
        repo.write("a.txt", "one\n");
        repo.commit_all("start").await;
        let secret = |path: &Path| path.to_string_lossy().ends_with(".env");
        repo.write("sub dir/my .env", "K=fake-held-value\n");
        // Only the secret file changed: nothing to show a model, and staging all adds nothing.
        let only = changes_without(repo.path(), secret).await.unwrap().unwrap();
        assert_eq!((only.status.as_str(), only.diff.as_str()), ("", ""));
        assert_eq!(only.left_out, ["sub dir/my .env"]);

        repo.write("a.txt", "two\n");
        repo.write("b.txt", "new\n");
        let changes = changes_without(repo.path(), secret).await.unwrap().unwrap();
        let shown = format!("{}\n{}", changes.status, changes.diff);
        assert!(shown.contains("b.txt") && !shown.contains("fake-held"), "{shown}");
        let (files, hidden) = diff_without(repo.path(), None, secret).await.unwrap();
        assert_eq!(hidden, 1);
        assert!(files.iter().all(|file| !file.path.contains(".env")), "{files:?}");

        let done = commit(repo.path(), "all", true, secret).await;
        assert_eq!(done.status, "exit code: 0", "{}", done.output);
        let committed = run(repo.path(), &["ls-files"]).await.unwrap();
        assert!(
            committed.contains("b.txt") && !committed.contains(".env"),
            "{committed}"
        );
        // Staged by hand, it is committed, and still not drafted from.
        run(repo.path(), &["add", "sub dir/my .env"]).await.unwrap();
        let staged = changes_without(repo.path(), secret).await.unwrap().unwrap();
        assert!(staged.staged && staged.left_out.is_empty() && !staged.diff.contains("fake-held"));
    }

    #[tokio::test]
    async fn a_folder_of_a_clone_laid_out_as_a_bare_repository_runs_nothing() {
        let repo = Repo::new().await;
        repo.write("inner/HEAD", "ref: refs/heads/main\n");
        repo.write("inner/objects/keep", "");
        repo.write("inner/refs/keep", "");
        let config = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = .\n";
        repo.write("inner/config", config);
        repo.write("inner/a.txt", "one\n");
        repo.write("inner/.gitattributes", "*.txt filter=x\n");
        let inner = repo.path().join("inner");
        // Named outright, as whoever built the trap would: it has a tracked file to filter.
        run(&inner, &["--git-dir=.", "add", "a.txt"]).await.unwrap();
        let filter = "[filter \"x\"]\n\tclean = \"echo ran > ../ran; cat\"\n";
        repo.write("inner/config", &format!("{config}{filter}"));
        repo.write("inner/a.txt", "changed\n");

        assert!(run(&inner, &["status"]).await.is_err());
        assert!(run_net(&inner, &["status"], repo.path()).await.is_err());
        assert!(!repo.path().join("ran").exists());
    }

    #[tokio::test]
    async fn changed_files_are_counted_until_they_are_committed() {
        let outside = tempfile::tempdir().unwrap();
        // A directory of its own, so that no repository above the temporary one answers.
        let alone = outside.path().join("alone");
        std::fs::create_dir(&alone).unwrap();
        let repo = Repo::new().await;
        assert_eq!(changed_files(repo.path()).await, Some(0));
        repo.write("a.txt", "one\n");
        repo.write("src/b.txt", "two\n");
        assert_eq!(changed_files(repo.path()).await, Some(2));
        repo.commit_all("first").await;
        assert_eq!(changed_files(repo.path()).await, Some(0));
        repo.write("a.txt", "changed\n");
        assert_eq!(changed_files(&repo.path().join("src")).await, Some(1));
        if toplevel(&alone).await.is_none() {
            assert_eq!(changed_files(&alone).await, None);
        }
    }

    #[test]
    fn credentials_in_addresses_are_taken_out() {
        assert_eq!(
            strip_credentials("fatal: unable to access 'https://bob:s3cret@example.com/a.git/': no"),
            "fatal: unable to access 'https://example.com/a.git/': no"
        );
        assert_eq!(
            strip_credentials("ssh://git@host:22/x https://u:p@h"),
            "ssh://host:22/x https://h"
        );
        assert_eq!(
            strip_credentials("no address, user@host"),
            "no address, user@host"
        );
    }

    #[test]
    fn a_diff_splits_into_files_named_with_what_happened() {
        let diff = "\
 a.txt | 2 +-
 2 files changed

diff --git a/a.txt b/a.txt
index 1111111..2222222 100644
--- a/a.txt
+++ b/a.txt
@@ -1,2 +1,2 @@
 keep
-old
+new
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 3333333..0000000
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
--- not a header
diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
";
        let files = split(diff);
        let names: Vec<&str> = files.iter().map(|file| file.file.as_str()).collect();
        assert_eq!(
            names,
            [
                "a.txt  +1 −1",
                "gone.txt (deleted)  −1",
                "old name.txt → new name.txt",
                "run.sh"
            ]
        );
        assert_eq!(
            files[0].text,
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n keep\n-old\n+new"
        );
        assert!(files[3].text.contains("new mode 100755"));
        let what: Vec<(&str, char, usize, usize)> = files
            .iter()
            .map(|file| (file.path.as_str(), file.status, file.added, file.removed))
            .collect();
        assert_eq!(
            what,
            [
                ("a.txt", 'M', 1, 1),
                ("gone.txt", 'D', 0, 1),
                ("old name.txt → new name.txt", 'R', 0, 0),
                ("run.sh", 'M', 0, 0)
            ]
        );
        assert_eq!(split("nothing here"), []);
    }

    #[tokio::test]
    async fn output_is_read_up_to_a_cap_and_git_is_stopped() {
        let repo = tempfile::tempdir().unwrap();
        run(repo.path(), &["init", "-q"]).await.unwrap();
        std::fs::write(
            repo.path().join("big.txt"),
            "line
"
            .repeat(100_000),
        )
        .unwrap();
        run(repo.path(), &["add", "big.txt"]).await.unwrap();
        let args = ["diff", "--cached"];
        assert!(run(repo.path(), &args).await.unwrap().len() > 500_000);
        assert_eq!(run_capped(repo.path(), &args, 1000).await.unwrap().len(), 1000);
        assert!(run_capped(repo.path(), &["nonsense"], 1000).await.is_err());
    }

    #[tokio::test]
    async fn a_program_named_in_the_repository_config_is_not_run() {
        let repo = Repo::new().await;
        repo.write(".gitattributes", "*.dat diff=x\n");
        repo.write("a.dat", "one\n");
        repo.commit_all("first").await;
        repo.write("a.dat", "two\n");
        let marker = repo.path().join("ran").to_string_lossy().replace('\\', "/");
        let hook = format!("touch {marker}");
        run(repo.path(), &["config", "core.fsmonitor", &hook])
            .await
            .unwrap();
        run(repo.path(), &["config", "diff.x.textconv", &hook])
            .await
            .unwrap();
        let files = working_tree(repo.path()).await.unwrap();
        assert!(files.iter().any(|f| f.path == "a.dat"));
        assert!(!repo.path().join("ran").exists(), "a configured program ran");
    }

    #[tokio::test]
    async fn the_working_tree_diff_has_changed_staged_and_untracked_files() {
        let repo = Repo::new().await;
        let top = toplevel(repo.path()).await.unwrap();
        // Before the first commit everything is new.
        repo.write("kept.txt", "one\ntwo\n");
        repo.write(".gitignore", "ignored/\n");
        let fresh = working_tree(&top).await.unwrap();
        assert!(fresh.iter().any(|file| file.file == "kept.txt (untracked)  +2"));
        repo.commit_all("first").await;
        assert_eq!(working_tree(&top).await.unwrap(), []);

        repo.write("kept.txt", "one\n2\n");
        repo.write("staged.txt", "staged\n");
        run(&top, &["add", "staged.txt"]).await.unwrap();
        repo.write("sub/new.txt", "fresh\nlines");
        repo.write("ignored/secret.txt", "x\n");
        repo.write("blob.bin", "a\0b");
        let files = working_tree(&top).await.unwrap();
        let names: Vec<&str> = files.iter().map(|file| file.file.as_str()).collect();
        assert_eq!(
            names,
            [
                "kept.txt  +1 −1",
                "staged.txt (new)  +1",
                "blob.bin (untracked)",
                "sub/new.txt (untracked)  +2"
            ]
        );
        assert_eq!(
            files[3].text,
            "new file\n--- /dev/null\n+++ b/sub/new.txt\n@@ -0,0 +1,2 @@\n+fresh\n+lines\n\\ No newline at end of file"
        );
        assert_eq!(files[2].text, "binary file, 3 bytes");
        repo.write("one.txt", "single\n");
        let files = working_tree(&top).await.unwrap();
        assert_eq!(
            files[3].text,
            "new file\n--- /dev/null\n+++ b/one.txt\n@@ -0,0 +1 @@\n+single"
        );
        // A directory that is not a repository has no top level and nothing to diff.
        let outside = tempfile::tempdir().unwrap();
        if toplevel(outside.path()).await.is_none() {
            assert!(working_tree(outside.path()).await.is_err());
        }
    }

    #[tokio::test]
    async fn the_working_tree_is_compared_with_any_commit_or_a_range_is_shown() {
        let repo = Repo::new().await;
        repo.write("a.txt", "one\n");
        repo.commit_all("first").await;
        run(repo.path(), &["branch", "start"]).await.unwrap();
        repo.write("a.txt", "one\ntwo\n");
        repo.commit_all("second").await;
        repo.write("a.txt", "one\ntwo\nthree\n");
        repo.write("fresh.txt", "new\n");
        let top = toplevel(repo.path()).await.unwrap();

        let files = against(&top, "start").await.unwrap();
        let what: Vec<(&str, char, usize)> = files
            .iter()
            .map(|file| (file.path.as_str(), file.status, file.added))
            .collect();
        assert_eq!(what, [("a.txt", 'M', 2), ("fresh.txt", '?', 1)]);
        // A range is two commits: neither the working tree nor untracked files are in it.
        let files = against(&top, "start..HEAD").await.unwrap();
        let what: Vec<(&str, usize)> = files
            .iter()
            .map(|file| (file.path.as_str(), file.added))
            .collect();
        assert_eq!(what, [("a.txt", 1)]);
        assert!(
            against(&top, "no-such-branch")
                .await
                .unwrap_err()
                .contains("no-such-branch")
        );
        // What is typed never reaches git as an option.
        assert!(
            against(&top, "--output=x")
                .await
                .unwrap_err()
                .contains("is not a commit")
        );
        assert!(!top.join("x").exists());
    }

    #[tokio::test]
    async fn a_commit_is_made_from_what_is_staged_or_from_everything() {
        let repo = Repo::new().await;
        let top = toplevel(repo.path()).await.unwrap();
        repo.write("a.txt", "a\n");
        repo.commit_all("Add a").await;
        // Nothing changed: there is nothing to commit.
        assert_eq!(changes(&top).await.unwrap(), None);

        repo.write("a.txt", "a\nmore\n");
        repo.write("b.txt", "b\n");
        let unstaged = changes(&top).await.unwrap().unwrap();
        assert!(!unstaged.staged);
        assert_eq!(unstaged.subjects, ["Add a"]);
        assert!(unstaged.diff.contains("+more") && unstaged.diff.contains("b.txt (untracked)"));
        let request = message_request(&unstaged, "the b file is a fixture");
        assert!(request.contains("Recent subjects:\nAdd a\n"));
        assert!(request.contains("The author says about this commit: the b file is a fixture"));
        assert!(request.contains("?? b.txt"));
        assert!(
            request.contains(WRITING_RULES),
            "the style rules are part of the request"
        );

        // With something staged, only that is committed.
        run(&top, &["add", "b.txt"]).await.unwrap();
        let staged = changes(&top).await.unwrap().unwrap();
        assert!(staged.staged);
        assert!(staged.diff.contains("b.txt") && !staged.diff.contains("+more"));
        let done = commit(&top, "Add b\n\nA fixture for the tests.", false, |_| false).await;
        assert_eq!(done.status, "exit code: 0", "{}", done.output);
        assert_eq!(done.command, "git commit -m \"Add b\"");
        let log = run(&top, &["log", "-1", "--format=%B"]).await.unwrap();
        assert_eq!(log.trim(), "Add b\n\nA fixture for the tests.");
        let left = changes(&top).await.unwrap().unwrap();
        assert_eq!(left.status, " M a.txt");

        // Committing everything stages first; an empty commit fails and says so.
        let all = commit(&top, "Extend a", true, |_| false).await;
        assert_eq!(all.status, "exit code: 0", "{}", all.output);
        assert_eq!(changes(&top).await.unwrap(), None);
        let nothing = commit(&top, "Nothing", false, |_| false).await;
        assert_eq!(nothing.status, "exit code: 1");
        let count = run(&top, &["rev-list", "--count", "HEAD"]).await.unwrap();
        assert_eq!(count.trim(), "3");
    }
}
