//! Cloudroom: the user's skills. It drives other harnesses, whose chats and settings come over
//! with their own sources.

use std::path::{Path, PathBuf};

use super::convert::{Env, add_skills};
use super::model::{Chat, ChatRef, Found, Kind, Scope, Source};

pub fn root(env: &Env) -> PathBuf {
    env.home.join(".cloudroom")
}

/// Where its database is, and where its skills were before they moved below [`root`].
fn data(env: &Env) -> PathBuf {
    match env.var("ROOM_DATA_DIR").or_else(|| env.var("BB_DATA_DIR")) {
        Some(dir) => match dir.trim().strip_prefix('~') {
            Some(rest) => env.home.join(rest.trim_start_matches(['/', '\\'])),
            None => PathBuf::from(dir.trim()),
        },
        None => env.home.join(".gui-cloudroom"),
    }
}

pub fn scan(env: &Env, project: &Path) -> Option<Found> {
    let root = root(env);
    let data = data(env);
    // A relative data directory would be looked for wherever the migration runs.
    let data = data.is_absolute().then_some(data).filter(|dir| dir.is_dir());
    if !(root.join("skills").is_dir() || data.is_some()) {
        return None;
    }
    let mut found = Found::new(Source::Cloudroom, &root);
    add_skills(&mut found, &root.join("skills"), &Scope::Home);
    if let Some(data) = data {
        // Cloudroom moves these into the new place itself; a name that is there stays.
        let before = found.files.len();
        add_skills(&mut found, &data.join("skills"), &Scope::Home);
        let old = found.files.split_off(before);
        for item in old {
            if !found.files.iter().any(|known| known.to == item.to) {
                found.files.push(item);
            }
        }
        if data.join("cloudroom.db").is_file() || data.join("bb.db").is_file() {
            found.lossy(Kind::Settings, "its database and settings are not read");
        }
    }
    found.lossy(
        Kind::Chats,
        "Cloudroom drives Claude Code, Codex, Pi and OpenCode: their chats come over with \
         `--from claude`, `codex`, `pi` and `opencode`",
    );
    super::scan_project(env, project, &mut found);
    Some(found)
}

/// Cloudroom keeps nothing of its own inside a project.
pub fn scan_project(_env: &Env, _project: &Path, _found: &mut Found) {}

pub fn read_chat(_reference: &ChatRef) -> Result<Chat, String> {
    Err("Cloudroom has no chats of its own to import".to_string())
}
