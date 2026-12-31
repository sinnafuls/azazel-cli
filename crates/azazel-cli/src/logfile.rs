//! The log file, kept bounded: past [`LIMIT`] its end moves to `<name>.1` and it starts over.
//!
//! The file is copied and then emptied, not renamed: several processes append to it at once, and
//! each goes on writing to the same file without noticing. Lines another process adds between the
//! copy and the emptying are lost, which a log can afford.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 10 * 1024 * 1024;
/// How much a process writes before it looks at the size again.
const CHECK_AFTER: u64 = 64 * 1024;

/// Where the older part of `log` is kept.
pub(crate) fn previous(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// The last `max` bytes of `file`, from the first whole line on.
pub(crate) fn tail(file: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(file)?;
    let from = file.metadata()?.len().saturating_sub(max);
    // From one byte early: a line that starts exactly at the cut is kept.
    let start = from.saturating_sub(1);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(max + (from - start)).read_to_end(&mut bytes)?;
    if from > 0
        && let Some(end) = bytes.iter().position(|byte| *byte == b'\n')
    {
        bytes.drain(..=end);
    }
    Ok(bytes)
}

fn rotate(log: &Path, limit: u64) -> io::Result<()> {
    let too_long = || std::fs::metadata(log).is_ok_and(|meta| meta.len() > limit);
    if !too_long() {
        return Ok(());
    }
    let mut old = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(previous(log))?;
    // Whoever holds the lock is doing this already.
    if old.try_lock().is_err() {
        return Ok(());
    }
    let mut cut = || {
        if !too_long() {
            return Ok(());
        }
        let kept = tail(log, limit)?;
        old.set_len(0)?;
        old.write_all(&kept)?;
        // A handle of its own: one opened for appending may not cut a file short on Windows.
        File::options().write(true).open(log)?.set_len(0)
    };
    let done = cut();
    // By hand, not by closing: a process being started just now holds a copy of the handle for a
    // moment, and the lock would stay with it.
    let _ = old.unlock();
    done
}

/// The log as it is written to.
pub(crate) struct LogFile {
    path: PathBuf,
    file: File,
    limit: u64,
    /// Bytes written since the size was last looked at.
    unchecked: u64,
}

impl LogFile {
    pub(crate) fn open(path: &Path) -> io::Result<LogFile> {
        LogFile::with_limit(path, LIMIT)
    }

    fn with_limit(path: &Path, limit: u64) -> io::Result<LogFile> {
        // A log that cannot be cut short is still written to.
        let _ = rotate(path, limit);
        Ok(LogFile {
            path: path.to_path_buf(),
            file: File::options().create(true).append(true).open(path)?,
            limit,
            unchecked: 0,
        })
    }
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.file.write(buf)?;
        self.unchecked += written as u64;
        if self.unchecked >= CHECK_AFTER.min(self.limit) && buf[..written].ends_with(b"\n") {
            self.unchecked = 0;
            let _ = rotate(&self.path, self.limit);
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_long_log_is_cut_to_its_end_while_others_keep_writing_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("azazel.log");
        std::fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
        let mut other = File::options().append(true).open(&path).unwrap();

        let mut log = LogFile::with_limit(&path, 16).unwrap();
        let kept = || std::fs::read_to_string(previous(&path)).unwrap();
        assert_eq!(kept(), "two\nthree\nfour\n");
        other.write_all(b"theirs\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs\n");

        // It stays bounded while the process runs.
        log.write_all(b"our longer line\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert_eq!(kept(), "our longer line\n");
    }
}
