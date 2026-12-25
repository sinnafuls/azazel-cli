//! `azazel screen`: the parts that need neither the network nor the driver.

use std::path::Path;
use std::process::{Command, Output};

use crate::common::{stderr, stdout};

fn screen(home: &Path, action: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_azazel"))
        .args(["screen", action])
        .env("AZAZEL_HOME", home)
        .current_dir(home)
        .output()
        .unwrap()
}

#[test]
fn status_says_what_is_there_and_remove_deletes_it() {
    let home = tempfile::tempdir().unwrap();
    let driver = home.path().join("cua-driver");

    let status = screen(home.path(), "status");
    assert!(status.status.success(), "{}", stderr(&status));
    let absent = if cfg!(windows) {
        "is not installed"
    } else {
        "not available on this platform"
    };
    assert!(stdout(&status).contains(absent), "{}", stdout(&status));
    assert!(!driver.exists(), "status installs nothing");

    // A file that is not the pinned driver where the driver goes.
    let version = driver.join("0.85.0");
    std::fs::create_dir_all(&version).unwrap();
    std::fs::write(version.join("cua-driver.exe"), b"not the driver").unwrap();
    if cfg!(windows) {
        let status = screen(home.path(), "status");
        assert!(!status.status.success());
        assert!(
            stderr(&status).contains("is not the file azazel installed"),
            "{}",
            stderr(&status)
        );
    }

    let removed = screen(home.path(), "remove");
    assert!(removed.status.success(), "{}", stderr(&removed));
    assert!(!driver.exists());
    assert!(screen(home.path(), "remove").status.success());
}
