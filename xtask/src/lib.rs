//! What `cargo xtask` can be asked to do, by name.

/// The tasks, in the order the usage lists them.
pub const TASKS: [&str; 8] = [
    "catalog",
    "bench-startup",
    "dist",
    "rpc-schema",
    "docs-check",
    "prune",
    "check",
    "release",
];

/// The directory above `start` (or `start` itself) whose `Cargo.toml` declares the workspace.
pub fn find_workspace_root(start: &std::path::Path) -> Option<std::path::PathBuf> {
    start.ancestors().find_map(|dir| {
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
        manifest
            .lines()
            .any(|line| line.trim() == "[workspace]")
            .then(|| dir.to_path_buf())
    })
}

/// The workspace the program is run in. It is looked for from the current directory, not taken
/// from where this binary was built: agent worktrees share one `target/`, so the binary may have
/// been built in a checkout that is gone. The checkout it was built in is the fallback.
pub fn workspace_root(built_in: &std::path::Path) -> std::path::PathBuf {
    std::env::current_dir()
        .ok()
        .and_then(|dir| find_workspace_root(&dir))
        .or_else(|| find_workspace_root(built_in))
        .unwrap_or_else(|| built_in.to_path_buf())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_workspace_root_is_found_from_a_directory_below_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("checkout");
        let below = root.join("crates").join("a");
        std::fs::create_dir_all(&below).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/a\"]\n").unwrap();
        std::fs::write(below.join("Cargo.toml"), "[package]\nname = \"a\"\n").unwrap();
        assert_eq!(find_workspace_root(&below), Some(root.clone()));
        assert_eq!(find_workspace_root(&root), Some(root));
        assert_eq!(find_workspace_root(dir.path()), None);
    }
}
