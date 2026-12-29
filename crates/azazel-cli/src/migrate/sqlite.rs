//! Reading another program's SQLite files without changing them or what lies beside them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

/// An open database. Where a copy had to be made, it holds the other program's secrets and is
/// removed when this is dropped.
pub(super) struct Database {
    // Declared first, so that it is closed before the directory is removed: Windows does not
    // delete an open file.
    conn: Connection,
    _copy: Option<tempfile::TempDir>,
}

impl std::ops::Deref for Database {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

/// A directory only its owner can enter.
fn private_directory() -> std::io::Result<tempfile::TempDir> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
    }
    #[cfg(not(unix))]
    tempfile::tempdir()
}

/// Opens `path` without creating a file beside it. A database another process left mid-write
/// cannot be read in place; a copy can.
pub(super) fn open_database(path: &Path) -> Result<Database, String> {
    // A `file:` URI needs a whole path.
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let beside = |suffix: &str| {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        PathBuf::from(name)
    };
    let readable = |conn: &Connection| conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()));
    let wal = beside("-wal").is_file();
    let opened = if wal && beside("-shm").is_file() {
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()
    } else if !wal && !beside("-journal").is_file() {
        // Nobody has it open: read the file as it is, which makes no `-wal` and no `-shm`.
        let mut uri = String::from("file:");
        let plain = path.to_string_lossy().replace('\\', "/");
        if !plain.starts_with('/') {
            uri.push('/');
        }
        for c in plain.chars() {
            match c {
                '%' => uri.push_str("%25"),
                '?' => uri.push_str("%3f"),
                '#' => uri.push_str("%23"),
                other => uri.push(other),
            }
        }
        uri.push_str("?immutable=1");
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
        Connection::open_with_flags(uri, flags).ok()
    } else {
        None
    };
    if let Some(conn) = opened
        && readable(&conn).is_ok()
    {
        return Ok(Database { conn, _copy: None });
    }
    let dir = private_directory().map_err(|e| e.to_string())?;
    let copy = dir.path().join("copy.db");
    for suffix in ["", "-wal", "-journal"] {
        let from = beside(suffix);
        if from.is_file() {
            std::fs::copy(&from, dir.path().join(format!("copy.db{suffix}"))).map_err(|e| e.to_string())?;
        }
    }
    let conn = Connection::open(copy).map_err(|e| e.to_string())?;
    let database = Database {
        conn,
        _copy: Some(dir),
    };
    readable(&database).map_err(|e| e.to_string())?;
    Ok(database)
}

/// The columns a table has: older stores lack some.
pub(super) fn columns(conn: &Connection, table: &str) -> HashSet<String> {
    let names = || -> rusqlite::Result<HashSet<String>> {
        let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
        statement.query_map([table], |row| row.get(0))?.collect()
    };
    names().unwrap_or_default()
}

/// `name`, or `NULL` under that name when the table has no such column.
pub(super) fn column(columns: &HashSet<String>, name: &str) -> String {
    match columns.contains(name) {
        true => name.to_string(),
        false => format!("NULL AS {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_database_left_mid_write_is_read_from_a_private_copy_that_goes_away() {
        let live = tempfile::tempdir().unwrap();
        let writer = Connection::open(live.path().join("a.db")).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE t (x); INSERT INTO t VALUES (7);")
            .unwrap();
        // The file and its log without the `-shm`, as after a crash.
        let left = tempfile::tempdir().unwrap();
        for name in ["a.db", "a.db-wal"] {
            std::fs::copy(live.path().join(name), left.path().join(name)).unwrap();
        }

        let database = open_database(&left.path().join("a.db")).unwrap();
        let copy = database._copy.as_ref().unwrap().path().to_path_buf();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let x: i64 = database
            .query_row("SELECT x FROM t", [], |row| row.get(0))
            .unwrap();
        assert_eq!(x, 7);
        drop(database);
        assert!(!copy.exists(), "{}", copy.display());
        assert_eq!(names(left.path()), ["a.db", "a.db-wal"]);
    }
}
