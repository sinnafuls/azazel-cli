//! Files a browser uploads: where they go and under what name. The folder is the session's own,
//! so an agent can read what was sent; nothing is ever replaced.

use std::io::Write;
use std::path::Path;

use serde::Serialize;

const MAX_NAME: usize = 100;

#[derive(Debug, Serialize)]
pub(crate) struct Saved {
    /// What an `@` mention of the file resolves from the session's folder: relative with `/`, or
    /// absolute when the uploads folder is outside it.
    pub path: String,
    pub name: String,
    pub size: u64,
}

pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16);
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() && hex(bytes[i + 1]).is_some() && hex(bytes[i + 2]).is_some() => {
                out.push((hex(bytes[i + 1]).unwrap_or(0) * 16 + hex(bytes[i + 2]).unwrap_or(0)) as u8);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A name that is one plain file name on every system: no folders, no control characters or
/// `<>:"|?*`, no leading or trailing dots and spaces, no reserved Windows device name, at most
/// 100 characters with the extension kept.
pub(crate) fn sanitise(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .filter(|c| !is_format(*c))
        .map(|c| {
            if c.is_control() || "<>:\"|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let (stem, ext) = match cleaned.rfind('.') {
        Some(at) if at > 0 && cleaned.len() - at <= 16 => cleaned.split_at(at),
        _ => (cleaned, ""),
    };
    let mut stem: String = stem
        .chars()
        .take(MAX_NAME.saturating_sub(ext.chars().count()))
        .collect();
    // Windows opens the device for `nul.tar.gz` and `COM1.a.txt`: the part before the first dot decides.
    let upper = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    // The superscript digits are device numbers to Windows too.
    let numbered = |p: &str| {
        let mut rest = upper.strip_prefix(p).unwrap_or_default().chars();
        matches!(
            (rest.next(), rest.next()),
            (Some('0'..='9' | '¹' | '²' | '³'), None)
        )
    };
    let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&upper.as_str())
        || numbered("COM")
        || numbered("LPT");
    let context = ["AGENTS.md", "CLAUDE.md"]
        .iter()
        .any(|n| format!("{stem}{ext}").eq_ignore_ascii_case(n));
    if stem.is_empty() {
        stem = "upload".to_string();
    } else if reserved {
        stem = format!("upload-{stem}");
    } else if context {
        // Nested context loading would take it for instructions.
        stem = format!("{stem} (upload)");
    }
    format!("{stem}{ext}")
}

/// Unicode format characters (bidi overrides, zero-width): invisible, so they hide what a name says.
fn is_format(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}')
}

/// A real folder, not a link: uploads never follow one out of the session's folder.
fn plain_folder(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err("the uploads folder is not a plain folder".to_string()),
        Err(_) => std::fs::create_dir(path).map_err(|e| format!("could not make the uploads folder: {e}")),
    }
}

/// Creates the file for an upload named `name` in the uploads folder `dir`, which the session
/// says (its parent exists; this makes only `dir` itself, never a `.azazel`). A name taken gets
/// ` (2)`, ` (3)` … before its extension. The file is created exclusively, so two uploads of one
/// name cannot meet in one file. Returns it with the name it got.
pub(crate) fn create(dir: &Path, name: &str) -> Result<(std::fs::File, String), String> {
    plain_folder(dir)?;
    // Uploads are the person's files, not the project's: keep git from picking them up. The
    // project's own .gitignore is left alone; an existing file here is not replaced.
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(".gitignore"))
    {
        Ok(mut f) => f
            .write_all(
                b"*
",
            )
            .map_err(|e| format!("could not write the uploads .gitignore: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("could not write the uploads .gitignore: {e}")),
    }
    let name = sanitise(name);
    let (stem, ext) = match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name.as_str(), ""),
    };
    for n in 1..1000 {
        let candidate = if n == 1 {
            name.clone()
        } else {
            format!("{stem} ({n}){ext}")
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&candidate))
        {
            Ok(file) => return Ok((file, candidate)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("could not write the file: {e}")),
        }
    }
    Err("too many files of that name".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(dir: &Path, shown: &str, name: &str, bytes: &[u8]) -> Result<Saved, String> {
        let (mut file, name) = create(dir, name)?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        Ok(Saved {
            path: format!("{shown}{name}"),
            name,
            size: bytes.len() as u64,
        })
    }

    #[test]
    fn names_are_one_plain_file_name() {
        assert_eq!(sanitise("../../etc/passwd"), "passwd");
        assert_eq!(sanitise(r"C:\Users\x\a b.png"), "a b.png");
        assert_eq!(sanitise("a<b>:c|d?.txt"), "a_b__c_d_.txt");
        assert_eq!(sanitise("  ..hidden. "), "hidden");
        assert_eq!(sanitise(""), "upload");
        assert_eq!(sanitise(".."), "upload");
        assert_eq!(sanitise("nul.txt"), "upload-nul.txt");
        assert_eq!(sanitise("COM1"), "upload-COM1");
        assert_eq!(sanitise("nul.tar.gz"), "upload-nul.tar.gz");
        assert_eq!(sanitise("COM1.a.txt"), "upload-COM1.a.txt");
        assert_eq!(sanitise("nul .txt"), "upload-nul .txt");
        for device in ["COM¹", "com².log", "LPT³", "CONIN$", "conout$.txt"] {
            assert_eq!(sanitise(device), format!("upload-{device}"));
        }
        assert_eq!(sanitise("COM¹0"), "COM¹0");
        assert_eq!(sanitise("a\u{202E}b\u{200B}.txt"), "ab.txt");
        assert_eq!(sanitise("AGENTS.md"), "AGENTS (upload).md");
        assert_eq!(sanitise("claude.MD"), "claude (upload).MD");
        assert_eq!(sanitise("a\u{0}\nb"), "a__b");
        let long = format!("{}.jpeg", "x".repeat(300));
        assert_eq!(sanitise(&long).chars().count(), MAX_NAME);
        assert!(sanitise(&long).ends_with(".jpeg"));
    }

    #[test]
    fn a_name_that_is_taken_gets_a_suffix_and_nothing_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(".azazel")).unwrap();
        let up = tmp.path().join(".azazel/uploads");
        let shown = ".azazel/uploads/";
        let first = save(&up, shown, "a.txt", b"one").unwrap();
        let second = save(&up, shown, "a.txt", b"two").unwrap();
        let third = save(&up, shown, "../a.txt", b"three").unwrap();
        assert_eq!(
            [first.path.as_str(), second.name.as_str(), third.name.as_str()],
            [".azazel/uploads/a.txt", "a (2).txt", "a (3).txt"]
        );
        let dir = tmp.path().join(".azazel/uploads");
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"one");
        assert_eq!(std::fs::read(dir.join("a (2).txt")).unwrap(), b"two");
    }

    #[test]
    fn the_uploads_folder_ignores_itself_and_the_projects_gitignore_is_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "target\n").unwrap();
        std::fs::create_dir(tmp.path().join(".azazel")).unwrap();
        let dir = tmp.path().join(".azazel/uploads");
        save(&dir, "", "a.txt", b"one").unwrap();
        save(&dir, "", ".gitignore", b"mine").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(".gitignore")).unwrap(), "*\n");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join(".gitignore")).unwrap(),
            "target\n"
        );
    }

    #[test]
    fn an_uploads_folder_that_is_a_link_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&out).unwrap();
        let cwd = tmp.path().join("proj");
        std::fs::create_dir_all(cwd.join(".azazel")).unwrap();
        let link = cwd.join(".azazel/uploads");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&out, &link).is_ok();
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&out)
            .output()
            .is_ok_and(|o| o.status.success());
        if made {
            assert!(save(&link, "", "a.txt", b"x").is_err());
            assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
        }
    }

    #[test]
    fn percent_decoding_reads_utf8() {
        assert_eq!(percent_decode("a%20b%C3%A9+c%zz%4"), "a bé c%zz%4");
    }
}
