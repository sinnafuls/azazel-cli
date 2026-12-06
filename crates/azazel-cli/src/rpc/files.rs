//! The files of the session's folder for the Code tab of the page: one level of the tree, a file
//! in ranges, what git says changed, and the replacing of a file's text. Every path comes from a browser, so every
//! one is resolved against the folder here and refused when it leaves it or names a secret.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use azazel_core::paths::canonical;
use azazel_protocol::{
    ChangedFile, FileRange, FileWritten, FoundFiles, SessionChanges, TextHit, TextHits, TreeEntry, TreeKind,
    TreeList,
};
use sha2::{Digest, Sha256};

/// A file larger than this is not opened.
pub(crate) const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
/// The most a range holds.
pub(crate) const MAX_RANGE_BYTES: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 1000;
/// How much of the head of a file is looked at for a NUL.
const SNIFF_BYTES: usize = 8 * 1024;

/// Whether a path is a secret file (the rules the tools use, `PermissionState::is_secret`), or,
/// for `write_file`, a protected one (`PermissionState::is_protected`).
pub(crate) type IsSecret<'a> = &'a (dyn Fn(&Path) -> bool + Sync);

/// `.git`, in any case: Files shows no repository data.
fn reserved(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case(".git")
}

/// `.azazel` (the project's own settings and commands), in any case: the web Files panel of a
/// project shows it no more than `.git`. The RPC file commands leave it to the permission rules.
fn settings(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case(".azazel")
}

/// Refuses `relative` when it names, or is a link into, the project's `.azazel` folder.
#[cfg(any(feature = "remote", feature = "connect"))]
fn refuse_settings(root: &Path, relative: &str) -> Result<(), String> {
    let outside =
        || format!("`{relative}`: the project's `.azazel` folder (its settings) is not shown in Files");
    if Path::new(relative)
        .components()
        .any(|c| matches!(c, Component::Normal(name) if settings(name)))
    {
        return Err(outside());
    }
    let real = azazel_core::paths::resolve(&root.join(relative));
    match real.as_ref().map(|r| r.strip_prefix(canonical(root))) {
        Ok(Ok(inside)) if inside.components().any(|c| settings(c.as_os_str())) => Err(outside()),
        _ => Ok(()),
    }
}

/// `relative` below `root`, as the file it names. Refused: anything but plain names (so no
/// absolute, drive-relative or UNC path, no `..`, no `:` for a stream on Windows, no `.git`), a path that does not
/// exist, one whose real file is outside `root` (a symlink or junction out of it) and a secret,
/// as written and as resolved.
fn resolve(root: &Path, relative: &str, is_secret: IsSecret<'_>) -> Result<PathBuf, String> {
    let outside = || format!("`{relative}` is not inside the session's folder");
    let written = written_path(root, relative)?;
    let real = azazel_core::paths::resolve(&written).map_err(|_| format!("`{relative}` does not exist"))?;
    let Ok(inside) = real.strip_prefix(canonical(root)) else {
        return Err(outside());
    };
    // A link to the repository's own data is as refused as its name.
    if inside.components().any(|c| reserved(c.as_os_str())) {
        return Err(outside());
    }
    if is_secret(&written) || is_secret(&real) {
        return Err(format!("`{relative}` is a secret file and is not shown"));
    }
    Ok(real)
}

/// `relative` below `root` as written, after the checks of plain names only.
pub(super) fn written_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let outside = || format!("`{relative}` is not inside the session's folder");
    if (cfg!(windows) && relative.contains(':')) || relative.contains('\0') {
        return Err(outside());
    }
    let mut written = root.to_path_buf();
    for part in Path::new(relative).components() {
        match part {
            Component::Normal(name) if reserved(name) => return Err(outside()),
            Component::Normal(name) => written.push(name),
            Component::CurDir => {}
            _ => return Err(outside()),
        }
    }
    Ok(written)
}

/// Whether `relative` names a file that is gone (deleted since `HEAD`) but whose place is in the
/// folder: plain names, not a secret, and its parent is a real folder below `root`.
fn is_deleted_in_place(root: &Path, relative: &str, is_secret: IsSecret<'_>) -> bool {
    let Ok(written) = written_path(root, relative) else {
        return false;
    };
    if std::fs::symlink_metadata(&written).is_ok() || is_secret(&written) {
        return false;
    }
    let Some(parent) = written.parent().map(canonical) else {
        return false;
    };
    parent
        .strip_prefix(canonical(root))
        .is_ok_and(|inside| !inside.components().any(|c| reserved(c.as_os_str())))
}

fn show(root: &Path, path: &Path) -> String {
    path.strip_prefix(canonical(root))
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// One level of the folder `relative` (empty for `root`).
pub(crate) fn list_tree(root: &Path, relative: &str, is_secret: IsSecret<'_>) -> Result<TreeList, String> {
    list_tree_of(root, relative, is_secret, false)
}

fn list_tree_of(
    root: &Path,
    relative: &str,
    is_secret: IsSecret<'_>,
    hide_settings: bool,
) -> Result<TreeList, String> {
    let dir = resolve(root, relative, is_secret)?;
    if !dir.is_dir() {
        return Err(format!("`{relative}` is not a folder"));
    }
    let mut entries = Vec::new();
    let mut truncated = false;
    let walk = ignore::WalkBuilder::new(&dir)
        .max_depth(Some(1))
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            !reserved(entry.file_name()) && !(hide_settings && settings(entry.file_name()))
        })
        .build();
    for entry in walk.flatten().filter(|entry| entry.depth() == 1) {
        if is_secret(entry.path()) {
            continue;
        }
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        let (kind, size) = if file_type.is_symlink() {
            (TreeKind::Symlink, None)
        } else if file_type.is_dir() {
            (TreeKind::Dir, None)
        } else if file_type.is_file() {
            (TreeKind::File, entry.metadata().ok().map(|meta| meta.len()))
        } else {
            (TreeKind::Other, None)
        };
        entries.push(TreeEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            kind,
            size,
        });
    }
    // Sorted before the cut, so that what a big folder shows is its folders and first names.
    entries.sort_by(|a, b| {
        (a.kind != TreeKind::Dir, a.name.to_lowercase())
            .cmp(&(b.kind != TreeKind::Dir, b.name.to_lowercase()))
    });
    if entries.len() > MAX_ENTRIES {
        entries.truncate(MAX_ENTRIES);
        truncated = true;
    }
    Ok(TreeList {
        path: show(root, &dir),
        entries,
        truncated,
    })
}

/// The most files a search looks at.
const MAX_WALK_FILES: usize = 100_000;
/// A file larger than this is not searched for text.
const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_HIT_CHARS: usize = 300;

/// How long one search may walk and read before it answers with what it has.
const SEARCH_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// The files of `root` a search may look at: not ignored, not secret, not below `.git`, no links.
/// The second value is true when the walk stopped early (too many files, or out of time).
/// Names are checked as written below the canonical `root`, so no file is canonicalised.
fn searchable(
    root: &Path,
    is_secret: IsSecret<'_>,
    deadline: std::time::Instant,
) -> (Vec<(PathBuf, String)>, bool) {
    let base = canonical(root);
    let mut files = Vec::new();
    let walk = ignore::WalkBuilder::new(&base)
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| !reserved(entry.file_name()))
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .filter(|entry| !is_secret(entry.path()));
    for entry in walk {
        if files.len() >= MAX_WALK_FILES || std::time::Instant::now() >= deadline {
            return (files, true);
        }
        let shown = entry
            .path()
            .strip_prefix(&base)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        files.push((entry.into_path(), shown));
    }
    (files, false)
}

/// The list `find_files` ranks, kept for a moment: quick open asks again on every keystroke.
type FileList = (PathBuf, std::time::Instant, std::sync::Arc<(Vec<String>, bool)>);
static LISTED: std::sync::Mutex<Option<FileList>> = std::sync::Mutex::new(None);
const LIST_TTL: std::time::Duration = std::time::Duration::from_secs(2);

fn listed(root: &Path, is_secret: IsSecret<'_>) -> std::sync::Arc<(Vec<String>, bool)> {
    let key = canonical(root);
    if let Ok(cache) = LISTED.lock()
        && let Some((at, when, list)) = cache.as_ref()
        && *at == key
        && when.elapsed() < LIST_TTL
    {
        return list.clone();
    }
    let (files, cut) = searchable(root, is_secret, std::time::Instant::now() + SEARCH_BUDGET);
    let list = std::sync::Arc::new((files.into_iter().map(|(_, shown)| shown).collect(), cut));
    if let Ok(mut cache) = LISTED.lock() {
        *cache = Some((key, std::time::Instant::now(), list.clone()));
    }
    list
}

/// Paths of `root` that match `query` as a fuzzy name, best first, at most `limit`.
pub(crate) fn find_files(
    root: &Path,
    query: &str,
    limit: usize,
    is_secret: IsSecret<'_>,
) -> Result<FoundFiles, String> {
    use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
    use nucleo_matcher::{Config, Matcher, Utf32Str};
    let query = query.trim();
    let pattern = Pattern::new(query, CaseMatching::Smart, Normalization::Smart, AtomKind::Fuzzy);
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let list = listed(root, is_secret);
    let mut scored: Vec<(u32, String)> = list
        .0
        .iter()
        .filter_map(|shown| {
            let score = match query.is_empty() {
                true => 0,
                false => pattern.score(Utf32Str::new(shown, &mut buf), &mut matcher)?,
            };
            Some((score, shown.clone()))
        })
        .collect();
    scored.sort_by(|a, b| (b.0, a.1.len(), &a.1).cmp(&(a.0, b.1.len(), &b.1)));
    let truncated = scored.len() > limit || list.1;
    scored.truncate(limit);
    Ok(FoundFiles {
        files: scored.into_iter().map(|(_, shown)| shown).collect(),
        truncated,
    })
}

/// At most [`MAX_HIT_CHARS`] characters of `line` around the match at bytes `from..to`, with the
/// match's place in them in characters.
fn window(line: &str, from: usize, to: usize) -> (String, u32, u32) {
    let before = line[..from].chars().count();
    let len = line[from..to].chars().count().min(MAX_HIT_CHARS);
    let first = before.saturating_sub(MAX_HIT_CHARS.saturating_sub(len) / 2);
    let text: String = line.chars().skip(first).take(MAX_HIT_CHARS).collect();
    let start = before - first;
    (text, start as u32, (start + len) as u32)
}

/// The lines of the files of `root` that match `query`, at most `limit`.
pub(crate) fn search_text(
    root: &Path,
    query: &str,
    regex: bool,
    case: bool,
    limit: usize,
    is_secret: IsSecret<'_>,
) -> Result<TextHits, String> {
    if query.is_empty() {
        return Err("the search is empty".to_string());
    }
    let source = if regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    let matcher = regex::RegexBuilder::new(&source)
        .case_insensitive(!case)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| format!("invalid pattern: {e}"))?;
    let mut hits = Vec::new();
    let deadline = std::time::Instant::now() + SEARCH_BUDGET;
    let (files, mut truncated) = searchable(root, is_secret, deadline);
    'files: for (path, shown) in files {
        if std::time::Instant::now() >= deadline {
            truncated = true;
            break;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (n, line) in text.lines().enumerate() {
            // An empty match (`^` or `a*`) marks nothing, so it is not a hit.
            let Some(found) = matcher.find(line).filter(|m| !m.is_empty()) else {
                continue;
            };
            if hits.len() >= limit {
                truncated = true;
                break 'files;
            }
            let (text, start, end) = window(line, found.start(), found.end());
            hits.push(TextHit {
                path: shown.clone(),
                line: n as u64 + 1,
                text,
                start,
                end,
            });
        }
    }
    Ok(TextHits { hits, truncated })
}

/// The size of the file `relative`, resolved and confined as [`read_file`] does, before it is read.
#[cfg(any(feature = "remote", feature = "connect"))]
pub(crate) fn file_size(root: &Path, relative: &str, is_secret: IsSecret<'_>) -> Result<u64, String> {
    let real = resolve(root, relative, is_secret)?;
    match std::fs::metadata(&real) {
        Ok(meta) if meta.is_file() => Ok(meta.len()),
        _ => Err(format!("`{relative}` is not a regular file")),
    }
}

/// One directory of a project as the page's file panel has it: [`list_tree`] as JSON.
#[cfg(any(feature = "remote", feature = "connect"))]
pub(crate) fn project_list(
    root: &Path,
    relative: &str,
    is_secret: IsSecret<'_>,
) -> Result<serde_json::Value, String> {
    refuse_settings(root, relative)?;
    serde_json::to_value(list_tree_of(root, relative, is_secret, true)?).map_err(|e| e.to_string())
}

/// A text file of a project as the page's file panel has it: at most 1 MiB, never a binary file.
#[cfg(any(feature = "remote", feature = "connect"))]
pub(crate) fn project_read(
    root: &Path,
    relative: &str,
    is_secret: IsSecret<'_>,
) -> Result<serde_json::Value, String> {
    refuse_settings(root, relative)?;
    if file_size(root, relative, is_secret)? > MAX_RANGE_BYTES {
        return Err(format!("`{relative}` is larger than 1 MiB"));
    }
    let file = read_file(root, relative, None, None, true, is_secret)?;
    if file.binary {
        return Err(format!("`{relative}` is a binary file"));
    }
    serde_json::to_value(file).map_err(|e| e.to_string())
}

/// A range of the file `relative`, at most [`MAX_RANGE_BYTES`], never the whole file in memory.
pub(crate) fn read_file(
    root: &Path,
    relative: &str,
    offset: Option<u64>,
    len: Option<u64>,
    summary: bool,
    is_secret: IsSecret<'_>,
) -> Result<FileRange, String> {
    let real = resolve(root, relative, is_secret)?;
    // Before opening: opening a FIFO blocks until something writes to it.
    if !std::fs::metadata(&real).is_ok_and(|meta| meta.is_file()) {
        return Err(format!("`{relative}` is not a regular file"));
    }
    let mut file = std::fs::File::open(&real).map_err(|e| format!("`{relative}` could not be read: {e}"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(format!("`{relative}` is not a regular file"));
    }
    let size = meta.len();
    if size > MAX_FILE_BYTES {
        return Err(format!(
            "too_large: `{relative}` is {size} bytes; the limit is {MAX_FILE_BYTES}"
        ));
    }
    let mut head = vec![0u8; SNIFF_BYTES.min(size as usize)];
    file.read_exact(&mut head).map_err(|e| e.to_string())?;
    let mut range = FileRange {
        path: show(root, &real),
        size,
        offset: offset.unwrap_or(0).min(size),
        len: 0,
        text: String::new(),
        binary: head.contains(&0),
        invalid_utf8: false,
        lines: None,
        sha256: None,
    };
    if range.binary {
        return Ok(range);
    }
    let want = len
        .unwrap_or(MAX_RANGE_BYTES)
        .clamp(1, MAX_RANGE_BYTES)
        .min(size - range.offset);
    file.seek(SeekFrom::Start(range.offset))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(want as usize);
    (&mut file)
        .take(want)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    // A range starts and ends on a character: a split one belongs to the neighbouring range. In
    // invalid UTF-8 a stray continuation byte at the start of a range is dropped with them.
    let lead = bytes.iter().take(3).take_while(|b| **b & 0xC0 == 0x80).count();
    if range.offset > 0 {
        bytes.drain(..lead);
        range.offset += lead as u64;
    }
    if range.offset + (bytes.len() as u64) < size
        && let Err(e) = std::str::from_utf8(&bytes)
        && e.error_len().is_none()
    {
        bytes.truncate(e.valid_up_to());
    }
    range.len = bytes.len() as u64;
    let text = String::from_utf8_lossy(&bytes);
    range.invalid_utf8 = matches!(text, std::borrow::Cow::Owned(_));
    range.text = text.into_owned();
    if summary && range.offset == 0 {
        // shortcut: the file is read again, in 64 KB pieces, for its lines and hash; upgrade when a
        // 100 MB file opened over a slow disk is seen to stall the first range
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let (lines, sha256) = count_and_hash(&mut file).map_err(|e| e.to_string())?;
        range.lines = Some(lines);
        range.sha256 = Some(sha256);
    }
    Ok(range)
}

/// The most `write_file` takes: the page opens a file whole only up to this size.
pub(crate) const MAX_WRITE_BYTES: usize = 4 * 1024 * 1024;

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Replaces the text of the existing file `relative` with `text`, when it is still the content
/// whose hash is `base`. Written to a temporary file next to it and renamed over it, so a failure
/// leaves the old file whole. The bytes of `text` are the file: line endings are the client's.
pub(crate) fn write_file(
    root: &Path,
    relative: &str,
    text: &str,
    base: &str,
    is_secret: IsSecret<'_>,
    is_protected: IsSecret<'_>,
) -> Result<FileWritten, String> {
    use std::io::Write;
    if text.len() > MAX_WRITE_BYTES {
        return Err(format!("too_large: the text is over {MAX_WRITE_BYTES} bytes"));
    }
    if text.contains('\0') {
        return Err("the text holds a NUL: this is not a text file".to_string());
    }
    let real = resolve(root, relative, is_secret)?;
    if is_protected(&real) || is_protected(&written_path(root, relative)?) {
        return Err(format!(
            "`{relative}` is a protected file (configuration, extensions, commands, skills, instructions): it needs `remote.full_access`"
        ));
    }
    let meta = std::fs::metadata(&real).map_err(|e| format!("`{relative}` could not be read: {e}"))?;
    if !meta.is_file() {
        return Err(format!("`{relative}` is not a regular file"));
    }
    if meta.len() > MAX_WRITE_BYTES as u64 {
        return Err(format!("too_large: `{relative}` is over {MAX_WRITE_BYTES} bytes"));
    }
    let current = std::fs::read(&real).map_err(|e| format!("`{relative}` could not be read: {e}"))?;
    if current[..current.len().min(SNIFF_BYTES)].contains(&0) {
        return Err(format!("`{relative}` is binary and is not written"));
    }
    if std::str::from_utf8(&current).is_err() {
        return Err(format!("`{relative}` is not UTF-8 and is not written"));
    }
    // The page is shown masked text (`remote.redact`); saving it back would replace secrets with the mask.
    if text.contains("[redacted:") && !String::from_utf8_lossy(&current).contains("[redacted:") {
        return Err(format!(
            "`{relative}` holds secrets that the page shows masked: the text is not written"
        ));
    }
    if !hex(&current).eq_ignore_ascii_case(base) {
        return Err(format!("conflict: `{relative}` changed since it was opened"));
    }
    let parent = real.parent().ok_or("the file has no folder")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| format!("could not write: {e}"))?;
    temp.write_all(text.as_bytes())
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|e| format!("could not write: {e}"))?;
    // The file keeps its mode (a script stays executable).
    std::fs::set_permissions(temp.path(), meta.permissions()).map_err(|e| format!("could not write: {e}"))?;
    temp.persist(&real)
        .map_err(|e| format!("could not write: {}", e.error))?;
    Ok(FileWritten {
        path: show(root, &real),
        size: text.len() as u64,
        sha256: hex(text.as_bytes()),
    })
}

fn count_and_hash(file: &mut impl Read) -> std::io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let (mut lines, mut last) = (0u64, b'\n');
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        lines += buffer[..n].iter().filter(|b| **b == b'\n').count() as u64;
        last = buffer[n - 1];
    }
    if last != b'\n' {
        lines += 1;
    }
    Ok((
        lines,
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// What changed in `root` against `HEAD`; one file's patch when `path` is given.
pub(crate) async fn session_diff(
    root: &Path,
    path: Option<&str>,
    is_secret: IsSecret<'_>,
) -> Result<SessionChanges, String> {
    let Some(top) = crate::git::toplevel(root).await else {
        return Ok(SessionChanges {
            git: false,
            files: Vec::new(),
            patch: None,
        });
    };
    let root_real = canonical(root);
    // A folder that is not below the top (a link into another repository) has no changes to show.
    let Ok(prefix) = root_real
        .strip_prefix(canonical(&top))
        .map(|p| p.to_string_lossy().replace('\\', "/"))
    else {
        return Ok(SessionChanges {
            git: false,
            files: Vec::new(),
            patch: None,
        });
    };
    let prefix = if prefix.is_empty() {
        prefix
    } else {
        format!("{prefix}/")
    };
    if let Some(wanted) = path {
        // One file: only that file is diffed, not the tree.
        let wanted = wanted.replace('\\', "/");
        let inside = format!("{prefix}{wanted}");
        // A folder is no file: git would match everything below it.
        let allowed = match resolve(root, &wanted, is_secret) {
            Ok(real) => !real.is_dir(),
            Err(_) => is_deleted_in_place(root, &wanted, is_secret),
        };
        let patch = match allowed {
            true => crate::git::file_against_head(&top, &inside)
                .await?
                .map(|d| d.text),
            false => None,
        };
        return Ok(SessionChanges {
            git: true,
            files: Vec::new(),
            patch,
        });
    }
    let mut files = Vec::new();
    for diff in crate::git::working_tree_under(&top, &prefix).await? {
        // A rename is `old → new`; the new name is the file.
        let name = diff.path.rsplit(" → ").next().unwrap_or(&diff.path);
        if diff.note || name.is_empty() {
            continue;
        }
        let Some(inside) = name.strip_prefix(&prefix) else {
            continue;
        };
        let written = top.join(name);
        // A link in the folder may lead out of it; the diff of one would be the file it points to.
        let leaves = azazel_core::paths::resolve(&written).is_ok_and(|real| {
            !real.starts_with(&root_real)
                || is_secret(&real)
                || real
                    .strip_prefix(&root_real)
                    .is_ok_and(|r| r.components().any(|c| reserved(c.as_os_str())))
        });
        if leaves || is_secret(&written) {
            continue;
        }
        files.push(ChangedFile {
            path: inside.to_string(),
            status: diff.status.to_string(),
            added: diff.added as u64,
            removed: diff.removed as u64,
        });
    }
    Ok(SessionChanges {
        git: true,
        files,
        patch: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(path: &Path) -> bool {
        path.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(".env") || n == "id_rsa")
    }

    fn folder() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(root.join(".env"), "KEY=1").unwrap();
        std::fs::write(tmp.path().join("outside.txt"), "no").unwrap();
        (tmp, root)
    }

    #[test]
    fn a_masked_text_is_not_written_over_a_file_that_holds_the_secret() {
        let (_tmp, root) = folder();
        let file = root.join("c.txt");
        std::fs::write(
            &file,
            "API_KEY=abcdef123456
",
        )
        .unwrap();
        let base = hex(&std::fs::read(&file).unwrap());
        let masked = "API_KEY=[redacted:key]
";
        let err = write_file(&root, "c.txt", masked, &base, &secret, &|_| false).unwrap_err();
        assert!(err.contains("masked"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "API_KEY=abcdef123456
"
        );
        // A file that already holds the marker may keep it.
        std::fs::write(
            &file,
            "see [redacted:x]
",
        )
        .unwrap();
        let base = hex(&std::fs::read(&file).unwrap());
        write_file(
            &root,
            "c.txt",
            "see [redacted:x] again
",
            &base,
            &secret,
            &|_| false,
        )
        .unwrap();
    }

    #[cfg(any(feature = "remote", feature = "connect"))]
    #[test]
    fn the_project_settings_folder_is_refused_like_git_in_any_case() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path());
        std::fs::create_dir_all(root.join(".azazel")).unwrap();
        std::fs::write(root.join(".azazel/config.toml"), "x").unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        let none = |_: &Path| false;
        for bad in [".azazel", ".azazel/config.toml", ".AZAZEL/config.toml"] {
            assert!(project_read(&root, bad, &none).is_err(), "{bad}");
        }
        let listed = serde_json::to_string(&project_list(&root, "", &none).unwrap()).unwrap();
        assert!(
            listed.contains("a.txt") && !listed.contains(".azazel"),
            "{listed}"
        );
    }

    #[test]
    fn write_file_refuses_what_it_must_not_touch() {
        let (tmp, root) = folder();
        let w = |rel: &str, text: &str| {
            let base = std::fs::read(root.join(rel)).map(|b| hex(&b)).unwrap_or_default();
            write_file(&root, rel, text, &base, &secret, &|p: &Path| {
                p.file_name().is_some_and(|n| n == "AGENTS.md")
            })
        };
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "x").unwrap();
        std::fs::write(root.join("bin.dat"), b"a\0b").unwrap();
        std::fs::write(root.join("latin.txt"), [0xff, 0xfe, b'a']).unwrap();
        std::fs::write(root.join("AGENTS.md"), "rules").unwrap();
        std::fs::write(root.join("big.txt"), vec![b'a'; MAX_WRITE_BYTES + 1]).unwrap();
        for (rel, text, why) in [
            (".env", "KEY=2", "secret"),
            (".git/config", "y", "not inside"),
            ("bin.dat", "text", "binary"),
            ("latin.txt", "text", "UTF-8"),
            ("AGENTS.md", "mine", "protected"),
            ("big.txt", "small", "too_large"),
            ("src/a.txt", "a\0b", "NUL"),
        ] {
            let err = w(rel, text).unwrap_err();
            assert!(err.contains(why), "{rel}: {err}");
        }
        let huge = "a".repeat(MAX_WRITE_BYTES + 1);
        assert!(w("src/a.txt", &huge).unwrap_err().starts_with("too_large"));
        assert_eq!(std::fs::read_to_string(root.join(".env")).unwrap(), "KEY=1");
        assert_eq!(std::fs::read_to_string(root.join("AGENTS.md")).unwrap(), "rules");
        // A link that leads out of the folder is refused and the target is left alone.
        if link(&tmp.path().join("outside.txt"), &root.join("out.txt")) {
            let err = w("out.txt", "x").unwrap_err();
            assert!(err.contains("not inside"), "{err}");
            assert_eq!(
                std::fs::read_to_string(tmp.path().join("outside.txt")).unwrap(),
                "no"
            );
        }
    }

    #[cfg(any(feature = "remote", feature = "connect"))]
    #[test]
    fn the_settings_folder_is_refused_as_not_shown() {
        let (_tmp, root) = folder();
        std::fs::create_dir_all(root.join(".azazel")).unwrap();
        std::fs::write(root.join(".azazel/config.toml"), "x").unwrap();
        for rel in [".azazel", ".azazel/config.toml"] {
            let err = project_list(&root, rel, &|_: &Path| false).unwrap_err();
            assert!(err.contains(".azazel") && err.contains("not shown"), "{err}");
        }
        let err = project_read(&root, ".azazel/config.toml", &|_: &Path| false).unwrap_err();
        assert!(err.contains("not shown"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn write_file_keeps_the_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, root) = folder();
        let file = root.join("run.sh");
        std::fs::write(&file, "a").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o750)).unwrap();
        let base = hex(b"a");
        write_file(&root, "run.sh", "b", &base, &secret, &|_| false).unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o750
        );
    }

    #[test]
    fn paths_that_leave_the_folder_are_refused() {
        let (tmp, root) = folder();
        let outside = tmp.path().join("outside.txt");
        for bad in [
            "../outside.txt",
            "src/../../outside.txt",
            outside.to_str().unwrap(),
            "/etc/passwd",
            "C:outside.txt",
            r"C:\Windows\win.ini",
            r"\\server\share\x",
            r"src\..\..\outside.txt",
            "src/a.txt:stream",
        ] {
            assert!(
                read_file(&root, bad, None, None, false, &secret).is_err(),
                "{bad}"
            );
            assert!(list_tree(&root, bad, &secret).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_link_out_of_the_folder_is_refused() {
        let (tmp, root) = folder();
        let out = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("x.txt"), "x").unwrap();
        let link = root.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&out, &link).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&out)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(list_tree(&root, "link", &secret).is_err());
        assert!(read_file(&root, "link/x.txt", None, None, false, &secret).is_err());
        let listed = list_tree(&root, "", &secret).unwrap();
        assert!(listed.entries.iter().any(|e| e.name == "link"));
    }

    #[cfg(windows)]
    #[test]
    fn the_case_of_a_name_does_not_get_past_the_check() {
        let (_tmp, root) = folder();
        assert!(read_file(&root, "SRC/A.TXT", None, None, false, &secret).is_ok());
        assert!(read_file(&root, ".ENV", None, None, false, &secret).is_err());
    }

    #[test]
    fn secrets_are_neither_listed_nor_read() {
        let (_tmp, root) = folder();
        let listed = list_tree(&root, "", &secret).unwrap();
        assert!(listed.entries.iter().all(|e| e.name != ".env"));
        assert!(read_file(&root, ".env", None, None, false, &secret).is_err());
    }

    #[test]
    fn a_file_is_read_in_ranges_that_end_on_characters() {
        let (_tmp, root) = folder();
        std::fs::write(root.join("u.txt"), "é".repeat(10)).unwrap();
        let first = read_file(&root, "u.txt", Some(0), Some(5), true, &secret).unwrap();
        assert_eq!(first.len, 4);
        assert_eq!(first.lines, Some(1));
        assert_eq!(first.sha256.as_deref().map(str::len), Some(64));
        let second = read_file(&root, "u.txt", Some(first.len), Some(5), true, &secret).unwrap();
        assert_eq!((second.offset, second.text.as_str()), (4, "éé"));
        let mid = read_file(&root, "u.txt", Some(1), Some(4), true, &secret).unwrap();
        assert_eq!((mid.offset, mid.text.as_str()), (2, "é"));
        assert!(!first.invalid_utf8 && !first.binary);
    }

    #[test]
    fn a_binary_file_has_no_text_and_bad_utf8_is_flagged() {
        let (_tmp, root) = folder();
        std::fs::write(root.join("b.bin"), [1u8, 0, 2]).unwrap();
        std::fs::write(root.join("bad.txt"), [b'a', 0xFF, b'b']).unwrap();
        let bin = read_file(&root, "b.bin", None, None, false, &secret).unwrap();
        assert!(bin.binary && bin.text.is_empty());
        let bad = read_file(&root, "bad.txt", None, None, false, &secret).unwrap();
        assert!(bad.invalid_utf8 && bad.text.contains('\u{FFFD}'));
    }

    #[test]
    fn a_range_is_bounded_and_a_file_past_the_cap_is_refused() {
        let (_tmp, root) = folder();
        std::fs::write(root.join("big.txt"), vec![b'x'; 3 * 1024 * 1024]).unwrap();
        let range = read_file(&root, "big.txt", Some(0), Some(u64::MAX), true, &secret).unwrap();
        assert_eq!(range.len, MAX_RANGE_BYTES);
        let huge = std::fs::File::create(root.join("huge.log")).unwrap();
        huge.set_len(MAX_FILE_BYTES + 1).unwrap();
        let refused = read_file(&root, "huge.log", None, None, false, &secret).unwrap_err();
        assert!(refused.starts_with("too_large"), "{refused}");
    }

    #[test]
    fn quick_open_finds_by_fuzzy_name_and_leaves_out_secrets_and_ignored() {
        let (_tmp, root) = folder();
        std::fs::write(root.join(".gitignore"), "skipme/\n").unwrap();
        std::fs::create_dir_all(root.join("skipme")).unwrap();
        std::fs::write(root.join("skipme/a.txt"), "x").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/a.txt"), "x").unwrap();
        let found = find_files(&root, "sa.txt", 10, &secret).unwrap();
        assert_eq!(found.files, ["src/a.txt"]);
        let all = find_files(&root, "", 10, &secret).unwrap();
        assert!(
            all.files
                .iter()
                .all(|f| f != ".env" && !f.starts_with("skipme") && !f.starts_with(".git/"))
        );
        let one = find_files(&root, "", 1, &secret).unwrap();
        assert!(one.truncated && one.files.len() == 1);
    }

    #[test]
    fn text_search_has_offsets_caps_and_skips_secrets_and_binaries() {
        let (_tmp, root) = folder();
        std::fs::write(root.join(".env"), "needle=1").unwrap();
        std::fs::write(root.join("b.bin"), b"needle\0").unwrap();
        std::fs::write(root.join("src/n.txt"), "x\nfoo Needle bar\nneedle\nneedle\n").unwrap();
        let found = search_text(&root, "needle", false, false, 10, &secret).unwrap();
        assert_eq!(found.hits.len(), 3);
        assert!(found.hits.iter().all(|h| h.path == "src/n.txt"));
        assert_eq!(
            (found.hits[0].line, found.hits[0].start, found.hits[0].end),
            (2, 4, 10)
        );
        let exact = search_text(&root, "needle", false, true, 10, &secret).unwrap();
        assert_eq!(exact.hits.len(), 2);
        let capped = search_text(&root, "needle", false, false, 2, &secret).unwrap();
        assert!(capped.truncated && capped.hits.len() == 2);
        let re = search_text(&root, "n.edle$", true, false, 10, &secret).unwrap();
        assert_eq!(re.hits.len(), 2);
        let bad = search_text(&root, "(", true, false, 10, &secret).unwrap_err();
        assert!(bad.starts_with("invalid pattern"), "{bad}");
        assert_eq!(
            search_text(&root, ".", false, false, 10, &secret)
                .unwrap()
                .hits
                .len(),
            0
        );
    }

    #[test]
    fn text_hits_count_characters_cut_a_window_and_skip_empty_matches_and_big_files() {
        let (_tmp, root) = folder();
        std::fs::write(
            root.join("src/m.txt"),
            "é😀 needle
second needle
",
        )
        .unwrap();
        let long = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
        std::fs::write(root.join("src/long.txt"), long).unwrap();
        std::fs::write(
            root.join("big.txt"),
            format!("needle{}", "x".repeat(3 * 1024 * 1024)),
        )
        .unwrap();
        let found = search_text(&root, "needle", false, false, 10, &secret).unwrap();
        let multi = found
            .hits
            .iter()
            .find(|h| h.path == "src/m.txt" && h.line == 1)
            .unwrap();
        assert_eq!((multi.start, multi.end), (3, 9));
        let crlf = found
            .hits
            .iter()
            .find(|h| h.path == "src/m.txt" && h.line == 2)
            .unwrap();
        assert_eq!(crlf.text, "second needle");
        let wide = found.hits.iter().find(|h| h.path == "src/long.txt").unwrap();
        assert!(wide.text.chars().count() <= MAX_HIT_CHARS);
        let marked: String = wide.text.chars().skip(wide.start as usize).take(6).collect();
        assert_eq!(marked, "needle");
        assert!(found.hits.iter().all(|h| h.path != "big.txt"));
        assert!(
            search_text(&root, "^", true, false, 10, &secret)
                .unwrap()
                .hits
                .is_empty()
        );
    }

    #[test]
    fn a_link_out_of_the_folder_is_not_searched_and_a_negated_secret_stays_hidden() {
        let (tmp, root) = folder();
        std::fs::write(
            root.join(".gitignore"),
            "!.env
",
        )
        .unwrap();
        std::fs::write(root.join(".env"), "needle").unwrap();
        std::fs::write(tmp.path().join("outside.txt"), "needle").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.path().join("outside.txt"), root.join("link.txt")).unwrap();
        let found = search_text(&root, "needle", false, false, 10, &secret).unwrap();
        assert!(
            found.hits.is_empty(),
            "{:?}",
            found.hits.iter().map(|h| &h.path).collect::<Vec<_>>()
        );
        let files = find_files(&root, "", 50, &secret).unwrap();
        assert!(files.files.iter().all(|f| f != ".env" && f != "link.txt"));
    }

    #[test]
    fn a_folder_is_no_file_and_a_file_is_no_folder() {
        let (_tmp, root) = folder();
        assert!(read_file(&root, "src", None, None, false, &secret).is_err());
        assert!(list_tree(&root, "src/a.txt", &secret).is_err());
        let listed = list_tree(&root, "src", &secret).unwrap();
        assert_eq!(listed.path, "src");
        assert_eq!(listed.entries[0].size, Some(8));
    }

    /// A link to `target` at `link`; false when the platform refuses (Windows without the privilege).
    fn link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        return if target.is_dir() {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|o| o.status.success())
        } else {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        };
    }

    #[tokio::test]
    async fn an_untracked_link_out_of_the_folder_shows_no_content() {
        let (tmp, root) = folder();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        git(&["init", "-q"]);
        std::fs::write(tmp.path().join("outside.txt"), "TOP SECRET").unwrap();
        if !link(&tmp.path().join("outside.txt"), &root.join("peek.txt")) {
            eprintln!("skipped: this platform did not allow a symlink");
            return;
        }
        let changes = session_diff(&root, None, &secret).await.unwrap();
        assert!(changes.files.iter().all(|f| f.path != "peek.txt"), "{changes:?}");
        let one = session_diff(&root, Some("peek.txt"), &secret).await.unwrap();
        assert!(one.patch.is_none());
        let all = crate::git::working_tree(&canonical(&root)).await.unwrap();
        assert!(all.iter().all(|f| !f.text.contains("TOP SECRET")));
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn a_folder_asked_for_as_a_file_returns_no_patch() {
        let (tmp, _root) = folder();
        let top = tmp.path().join("repo");
        let sub = top.join("sub");
        std::fs::create_dir_all(top.join("conf")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(top.join("conf/.env"), "KEY=1\n").unwrap();
        std::fs::write(top.join("sub/a.txt"), "a\n").unwrap();
        git_in(&top.canonicalize().unwrap(), &["init", "-q"]);
        git_in(&top, &["add", "-A"]);
        git_in(&top, &["commit", "-q", "-m", "one"]);
        std::fs::write(top.join("conf/.env"), "KEY=SECRETVALUE\n").unwrap();
        for (root, asked) in [(&top, "conf"), (&sub, ""), (&top, "")] {
            let got = session_diff(root, Some(asked), &secret).await.unwrap();
            assert!(got.patch.is_none(), "{asked:?}: {:?}", got.patch);
        }
        let env = session_diff(&top, Some("conf/.env"), &secret).await.unwrap();
        assert!(env.patch.is_none());
    }

    #[tokio::test]
    async fn a_deleted_file_has_a_patch_and_an_untracked_file_too() {
        let (tmp, _root) = folder();
        let top = tmp.path().join("repo");
        std::fs::create_dir_all(top.join("d")).unwrap();
        std::fs::write(top.join("d/gone.txt"), "bye\n").unwrap();
        std::fs::write(top.join("d/.env"), "S=1\n").unwrap();
        git_in(&top, &["init", "-q"]);
        git_in(&top, &["add", "-A"]);
        git_in(&top, &["commit", "-q", "-m", "one"]);
        std::fs::remove_file(top.join("d/gone.txt")).unwrap();
        std::fs::remove_file(top.join("d/.env")).unwrap();
        std::fs::write(top.join("new.txt"), "fresh\n").unwrap();
        let gone = session_diff(&top, Some("d/gone.txt"), &secret).await.unwrap();
        assert!(gone.patch.is_some_and(|p| p.contains("-bye")));
        let env = session_diff(&top, Some("d/.env"), &secret).await.unwrap();
        assert!(env.patch.is_none());
        let git = session_diff(&top, Some(".git/config"), &secret).await.unwrap();
        assert!(git.patch.is_none());
        let new = session_diff(&top, Some("new.txt"), &secret).await.unwrap();
        assert!(new.patch.is_some_and(|p| p.contains("+fresh")));
    }

    #[tokio::test]
    async fn a_deleted_file_in_a_deleted_folder_has_a_patch() {
        let (tmp, _root) = folder();
        let top = tmp.path().join("repo");
        std::fs::create_dir_all(top.join("d/e")).unwrap();
        std::fs::write(
            top.join("d/e/gone.txt"),
            "bye
",
        )
        .unwrap();
        git_in(&top, &["init", "-q"]);
        git_in(&top, &["add", "-A"]);
        git_in(&top, &["commit", "-q", "-m", "one"]);
        std::fs::remove_dir_all(top.join("d")).unwrap();
        let gone = session_diff(&top, Some("d/e/gone.txt"), &secret).await.unwrap();
        assert!(gone.patch.is_some_and(|p| p.contains("-bye")));
    }

    #[tokio::test]
    async fn more_untracked_files_than_shown_is_a_note_not_a_file() {
        let (tmp, _root) = folder();
        let top = tmp.path().join("repo");
        std::fs::create_dir_all(&top).unwrap();
        std::fs::write(
            top.join("base.txt"),
            "b
",
        )
        .unwrap();
        git_in(&top, &["init", "-q"]);
        git_in(&top, &["add", "-A"]);
        git_in(&top, &["commit", "-q", "-m", "one"]);
        for n in 0..320 {
            std::fs::write(top.join(format!("f{n}")), "x").unwrap();
        }
        let got = session_diff(&top, None, &secret).await.unwrap();
        assert_eq!(got.files.len(), 300);
        assert!(got.files.iter().all(|f| !f.path.contains("more untracked")));
    }

    #[tokio::test]
    async fn the_listing_of_a_sub_folder_counts_only_its_own_untracked_files() {
        let (tmp, _root) = folder();
        let top = tmp.path().join("repo");
        std::fs::create_dir_all(top.join("sub")).unwrap();
        std::fs::create_dir_all(top.join("other")).unwrap();
        std::fs::write(top.join("sub/a.txt"), "a\n").unwrap();
        git_in(&top, &["init", "-q"]);
        git_in(&top, &["add", "-A"]);
        git_in(&top, &["commit", "-q", "-m", "one"]);
        for n in 0..320 {
            std::fs::write(top.join(format!("other/f{n}")), "x").unwrap();
        }
        std::fs::write(top.join("sub/new.txt"), "n\n").unwrap();
        let got = session_diff(&top.join("sub"), None, &secret).await.unwrap();
        let names: Vec<_> = got.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["new.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_being_opened() {
        let (_tmp, root) = folder();
        let made = std::process::Command::new("mkfifo")
            .arg(root.join("pipe"))
            .status();
        if !made.is_ok_and(|s| s.success()) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let root2 = root.clone();
        std::thread::spawn(move || tx.send(read_file(&root2, "pipe", None, None, false, &secret)));
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("read_file blocked on a FIFO");
        assert!(got.is_err());
    }

    #[test]
    fn the_repositorys_own_data_is_refused() {
        let (_tmp, root) = folder();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "[core]").unwrap();
        for bad in [".git", ".git/config", "src/../.git/config", ".GIT/config"] {
            assert!(
                read_file(&root, bad, None, None, false, &secret).is_err(),
                "{bad}"
            );
            assert!(list_tree(&root, bad, &secret).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_big_folder_keeps_its_folders_when_cut() {
        let (_tmp, root) = folder();
        let many = root.join("many");
        std::fs::create_dir_all(many.join("zdir")).unwrap();
        for n in 0..MAX_ENTRIES + 5 {
            std::fs::write(many.join(format!("f{n:05}")), "").unwrap();
        }
        let listed = list_tree(&root, "many", &secret).unwrap();
        assert!(listed.truncated && listed.entries.len() == MAX_ENTRIES);
        assert_eq!(listed.entries[0].name, "zdir");
    }
}
