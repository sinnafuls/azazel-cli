//! Unpacking the archives azazel downloads, with the system `tar`.

use std::path::{Path, PathBuf};

/// Unpacks `archive` into `into` with the system `tar`, which reads zip on Windows (bsdtar, shipped
/// since Windows 10) and gzip archives everywhere else. An archive with a link, or with an entry
/// that would be written outside `into`, is refused before anything is written.
pub fn unpack(archive: &Path, into: &Path) -> Result<(), String> {
    let gzip = if cfg!(windows) { "" } else { "z" };
    let names = tar(&[format!("-t{gzip}f").as_ref(), archive.as_os_str()])?;
    if let Some(name) = names.lines().find(|name| leaves(name)) {
        return Err(format!(
            "the archive has an entry outside its own directory: {name}"
        ));
    }
    // The long listing starts each line with the kind of entry: `l` symbolic link, `h` hard link.
    // bsdtar shows a hard link that has a size as a file, and only the ` link to ` gives it away.
    let entries = tar(&[format!("-t{gzip}vf").as_ref(), archive.as_os_str()])?;
    if let Some(link) = entries
        .lines()
        .find(|line| line.starts_with(['l', 'h']) || line.contains(" link to "))
    {
        return Err(format!("the archive has a link, which is not unpacked: {link}"));
    }
    let flags = format!("-x{gzip}f");
    tar(&[
        flags.as_ref(),
        archive.as_os_str(),
        "-C".as_ref(),
        into.as_os_str(),
    ])?;
    Ok(())
}

/// Whether an entry called `name` could be written outside the directory it is unpacked into.
fn leaves(name: &str) -> bool {
    name.starts_with(['/', '\\'])
        // A drive, or on Windows a drive or a stream anywhere in the name.
        || name.as_bytes().get(1) == Some(&b':')
        || (cfg!(windows) && name.contains(':'))
        // Windows drops trailing spaces, so `.. ` is `..` there.
        || name.split(['/', '\\']).any(|part| part.trim_end_matches(' ') == "..")
}

/// Runs the system `tar` and returns what it printed.
fn tar(args: &[&std::ffi::OsStr]) -> Result<String, String> {
    let program = program()?;
    let output = std::process::Command::new(&program)
        .args(args)
        .output()
        .map_err(|e| format!("could not run {}: {e}", program.display()))?;
    if !output.status.success() {
        return Err(format!(
            "could not unpack the archive: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// On Windows the `tar.exe` of the system directory, asked of Windows: a variable could name
/// another, and a relative path would be looked up in the project.
#[cfg(windows)]
fn program() -> Result<PathBuf, String> {
    let system = winsafe::GetSystemDirectory()
        .map_err(|e| format!("cannot find the Windows system directory: {e}"))?;
    Ok(Path::new(&system).join("tar.exe"))
}

#[cfg(not(windows))]
fn program() -> Result<PathBuf, String> {
    Ok(PathBuf::from("tar"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    /// A gzipped tar of `entries`: the name, the kind (`0` file, `1` hard link, `2` symbolic
    /// link) and what a link points to. Written by hand, as `tar` will not make hostile names.
    fn archive(dir: &Path, entries: &[(&str, u8, &str)]) -> PathBuf {
        let mut tar = Vec::new();
        for (name, kind, target) in entries {
            // `H` is a hard link that carries data of its own.
            let body: &[u8] = if matches!(*kind, b'0' | b'H') {
                b"content"
            } else {
                b""
            };
            let kind = if *kind == b'H' { &b'1' } else { kind };
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[100..108].copy_from_slice(b"0000644\0");
            header[124..136].copy_from_slice(format!("{:011o}\0", body.len()).as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            header[148..156].copy_from_slice(b"        ");
            header[156] = *kind;
            header[157..157 + target.len()].copy_from_slice(target.as_bytes());
            header[257..265].copy_from_slice(b"ustar\x0000");
            let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
            header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(body);
            tar.resize(tar.len().next_multiple_of(512), 0);
        }
        tar.resize(tar.len() + 1024, 0);
        let path = dir.join("archive.tar.gz");
        let mut gz =
            flate2::write::GzEncoder::new(std::fs::File::create(&path).unwrap(), flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap();
        path
    }

    #[test]
    fn an_archive_is_unpacked_into_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("into");
        std::fs::create_dir(&into).unwrap();
        unpack(&archive(dir.path(), &[("inner/file", b'0', "")]), &into).unwrap();
        assert_eq!(
            std::fs::read(into.join("inner").join("file")).unwrap(),
            b"content"
        );
    }

    #[test]
    fn an_entry_that_leaves_the_directory_and_a_link_are_refused_before_writing() {
        let outside = tempfile::tempdir().unwrap();
        let absolute = outside.path().join("evil").to_string_lossy().replace('\\', "/");
        for bad in [
            ("../evil", b'0', ""),
            ("inner/../../evil", b'0', ""),
            (absolute.as_str(), b'0', ""),
            ("link", b'2', ".."),
            ("hard", b'1', "good"),
            ("hard-with-data", b'H', "good"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let into = dir.path().join("into");
            std::fs::create_dir(&into).unwrap();
            let refused = unpack(&archive(dir.path(), &[("good", b'0', ""), bad]), &into).unwrap_err();
            // GNU tar cannot even list a hard link with data, so there the listing is what fails.
            let unlisted = bad.1 == b'H' && refused.starts_with("could not unpack the archive");
            assert!(
                refused.starts_with("the archive has") || unlisted,
                "{bad:?}: {refused}"
            );
            assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0, "{bad:?}");
            assert!(!dir.path().join("evil").exists() && !outside.path().join("evil").exists());
        }
    }

    /// Windows releases are zips, which only bsdtar reads.
    #[cfg(windows)]
    #[test]
    fn a_hostile_zip_is_refused_before_writing() {
        use zip::write::SimpleFileOptions;
        for (bad, link) in [
            ("../evil", None),
            ("inner\\..\\..\\evil", None),
            ("/evil", None),
            ("C:/evil", None),
            ("file:stream", None),
            ("link", Some("..")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let into = dir.path().join("into");
            std::fs::create_dir(&into).unwrap();
            let path = dir.path().join("archive.zip");
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let options = SimpleFileOptions::default();
            zip.start_file("good", options).unwrap();
            zip.write_all(b"content").unwrap();
            match link {
                Some(target) => zip.add_symlink(bad, target, options).unwrap(),
                None => {
                    zip.start_file(bad, options).unwrap();
                    zip.write_all(b"content").unwrap();
                }
            }
            zip.finish().unwrap();
            let refused = unpack(&path, &into).unwrap_err();
            assert!(refused.starts_with("the archive has"), "{bad}: {refused}");
            assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0, "{bad}");
        }
    }
}
