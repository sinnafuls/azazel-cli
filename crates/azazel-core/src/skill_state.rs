//! Who made each skill, kept in a sidecar file so the skill files the user wrote are never
//! rewritten. Project skills use `<project>/.azazel/skills-state.json`, user skills
//! `<home>/skills-state.json`; both sit beside the `skills` directory they describe. How often a
//! skill was used is kept apart, in the user's home (`Paths::skill_usage_file`), so that reading
//! a skill changes no file of the project.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::skills::{self, Skill, SkillRoot, SkillSource};

pub const FILE: &str = "skills-state.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CreatedBy {
    /// Written by a person. What the file does not know about counts as this.
    #[default]
    User,
    Agent,
    Review,
}

impl CreatedBy {
    pub fn label(self) -> &'static str {
        match self {
            CreatedBy::User => "user",
            CreatedBy::Agent => "agent",
            CreatedBy::Review => "review",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkillEntry {
    pub created_by: CreatedBy,
    pub pinned: bool,
    /// Seconds since the Unix epoch.
    pub created: Option<i64>,
    /// Hash of the `SKILL.md` as `skill_write` last wrote it. A file that differs was changed by
    /// someone else, so the entry no longer describes it. An agent's entry without one (from an
    /// older version) is treated the same way, until the user pins the skill.
    pub sealed: Option<String>,
}

/// What was known of a skill that is in `.archive`, kept until it is restored so that a skill a
/// person writes under the same name later does not inherit it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Parked {
    name: String,
    entry: SkillEntry,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    skills: BTreeMap<String, SkillEntry>,
    /// By the name of the archived folder.
    parked: BTreeMap<String, Parked>,
    /// When the curator last ran on this root, in seconds since the Unix epoch.
    curated: Option<i64>,
}

/// How often a skill was used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageEntry {
    pub uses: u64,
    /// Seconds since the Unix epoch.
    pub last_used: Option<i64>,
}

/// The state file next to the skills directory of `root`; `None` for roots that are not the
/// user's own (built-in, package, compat, command line).
pub fn path_for_root(root: &SkillRoot) -> Option<PathBuf> {
    match root.source {
        SkillSource::Project | SkillSource::Home if !root.single => root.path.parent().map(|p| p.join(FILE)),
        _ => None,
    }
}

/// The state file of the root `skill` was found in.
pub fn path_for_skill(skill: &Skill) -> Option<PathBuf> {
    match skill.source {
        SkillSource::Project | SkillSource::Home => skill.dir.parent()?.parent().map(|p| p.join(FILE)),
        _ => None,
    }
}

/// Hash of a skill file with CRLF line ends read as LF: a checkout that converts line endings is
/// not a change by hand.
fn seal_of(text: &str) -> String {
    blake3::hash(text.replace("\r\n", "\n").as_bytes())
        .to_hex()
        .to_string()
}

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Programs and sub-agents of one process share these files; every change reads the file again
/// under this lock and an advisory lock file, so no two of them overwrite each other's changes.
static UPDATE: Mutex<()> = Mutex::new(());

/// How many times a change tries for the locks, and how long it waits between tries.
pub(crate) const LOCK_TRIES: u32 = 20;
const LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(100);

/// Runs `run` holding the process-wide lock and the advisory lock `lock`, as the credential file
/// does, trying `tries` times for the advisory lock. The process-wide lock is not held while
/// waiting for it, so a change that waits blocks no other one of this process. This sleeps: call it where blocking is fine
/// (`spawn_blocking` in async code). The lock file is never beside a project's files: callers keep
/// it in the azazel home.
pub(crate) fn locked<R>(lock: &Path, tries: u32, run: impl FnOnce() -> io::Result<R>) -> io::Result<R> {
    if let Some(dir) = lock.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)?;
    for attempt in 0..tries {
        {
            // Held only while the work runs, never while waiting, so this lock is quick to take.
            let _held = UPDATE.lock().unwrap_or_else(PoisonError::into_inner);
            match file.try_lock() {
                Ok(()) => {
                    let out = run();
                    let _ = file.unlock();
                    return out;
                }
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        if attempt + 1 < tries {
            std::thread::sleep(LOCK_RETRY);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        format!(
            "another azazel process holds the lock {}; try again in a moment",
            lock.display()
        ),
    ))
}

/// The lock file for the state file `state`: `skills-state.lock` in the user's home for the home's
/// own skills, else in the project's folder of the home (`projects/<project>/`), so that nothing
/// but `skills-state.json` itself is written into a repository.
pub fn lock_file(paths: &crate::paths::Paths, state: &Path) -> PathBuf {
    if state.parent() == Some(paths.home.as_path()) {
        paths.home.join("skills-state.lock")
    } else {
        paths.project_data.join("skills-state.lock")
    }
}

/// The JSON in `path`; a missing file is the default. The flag says the file exists but is not
/// valid, which makes saving refuse to destroy what it holds.
fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> (T, bool) {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(value) => (value, false),
            Err(e) => {
                tracing::warn!("{}: {e}; it is not used", path.display());
                (T::default(), true)
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => (T::default(), false),
        Err(e) => {
            tracing::warn!("{}: {e}; it is not used", path.display());
            (T::default(), true)
        }
    }
}

fn not_valid(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} is not valid; fix or delete it", path.display()),
    )
}

/// Written to a temporary file of this process in the same directory, then renamed into place.
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    std::fs::write(&temp, text)
        .and_then(|()| std::fs::rename(&temp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
}

/// Counts one use of `skill` in `usage_file`. Skills that are not the user's own (built-in,
/// package) are not counted. This never sleeps: it does not retry for the lock, so when another
/// process holds it the use is not counted (it may wait briefly on the in-process mutex). Any other failure is logged; counting never stops a skill from loading.
pub fn record_use(usage_file: &Path, skill: &Skill) {
    if path_for_skill(skill).is_none() {
        return;
    }
    let done = locked(&usage_file.with_extension("json.lock"), 1, || {
        let (mut uses, unreadable): (BTreeMap<String, UsageEntry>, bool) = read_json(usage_file);
        if unreadable {
            return Err(not_valid(usage_file));
        }
        let entry = uses.entry(skill.name.clone()).or_default();
        entry.uses += 1;
        entry.last_used = Some(now());
        write_json(usage_file, &uses)
    });
    match done {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
        Err(e) => tracing::warn!("{}: {e}", usage_file.display()),
        Ok(()) => {}
    }
}

/// The use counts in `usage_file`; a missing or invalid file counts nothing.
pub fn usage(usage_file: &Path) -> BTreeMap<String, UsageEntry> {
    read_json(usage_file).0
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillState {
    path: PathBuf,
    stored: Stored,
    /// The file exists but is not valid; saving would destroy what it holds.
    unreadable: bool,
    changed: bool,
    /// Agent skills whose file is not what `skill_write` last wrote: someone else changed it.
    /// They stay restricted like any agent skill and locked until the user claims them.
    tampered: BTreeSet<String>,
}

impl SkillState {
    /// A missing file is an empty state. An entry that says an agent made a skill is dropped only
    /// when the skill's folder (beside the file, `skills/<name>`) is gone. When the file is not
    /// what `skill_write` wrote, someone changed it: the skill stays an agent's (it gains no
    /// permissions or hooks from what it says now) and is locked against `skill_write` until the
    /// user claims it with [`SkillState::pin`], as a change by hand could be an agent's with
    /// another tool.
    pub fn load(path: &Path) -> SkillState {
        let (mut stored, unreadable): (Stored, bool) = read_json(path);
        let skills = path.with_file_name("skills");
        let before = stored.skills.len();
        let mut tampered = BTreeSet::new();
        stored.skills.retain(|name, entry| {
            if entry.created_by == CreatedBy::User {
                return true;
            }
            let dir = skills.join(name);
            if !dir.is_dir() {
                return false;
            }
            // An entry with no seal (written by an older version) cannot show the file is what an
            // agent wrote, so it counts as changed until the user claims it.
            let intact = entry.sealed.as_deref().is_some_and(|sealed| {
                std::fs::read_to_string(dir.join("SKILL.md")).is_ok_and(|text| seal_of(&text) == sealed)
            });
            if !intact {
                tampered.insert(name.clone());
            }
            true
        });
        SkillState {
            path: path.to_path_buf(),
            changed: stored.skills.len() != before,
            stored,
            unreadable,
            tampered,
        }
    }

    /// Loads `path`, applies `change` and saves, holding the locks (`lock` is the advisory lock
    /// file, see [`lock_file`]). Nothing is written when `change` altered nothing, and a file that
    /// is not valid is left as it is.
    pub fn update<R>(path: &Path, lock: &Path, change: impl FnOnce(&mut SkillState) -> R) -> io::Result<R> {
        locked(lock, LOCK_TRIES, || {
            let mut state = SkillState::load(path);
            if state.unreadable {
                return Err(not_valid(&state.path));
            }
            let out = change(&mut state);
            if state.changed {
                write_json(path, &state.stored)?;
            }
            Ok(out)
        })
    }

    /// When the curator last ran on the skills this file describes.
    pub fn curated(&self) -> Option<i64> {
        self.stored.curated
    }

    pub fn set_curated(&mut self, now: i64) {
        self.stored.curated = Some(now);
        self.changed = true;
    }

    /// What is known of `name`; a skill the file does not list is the user's.
    pub fn entry(&self, name: &str) -> SkillEntry {
        self.stored.skills.get(name).cloned().unwrap_or_default()
    }

    /// Whether an agent or a review made the skill `name`, or the file that says who made it
    /// cannot be read. What such a skill's own frontmatter asks for (`allowed-tools`, `hooks`) is
    /// not honoured: an agent must not be able to write itself permissions.
    pub fn agent_made(&self, name: &str) -> bool {
        self.unreadable || self.entry(name).created_by != CreatedBy::User
    }

    /// Pins or unpins `name`. Pinning a skill that was changed by hand claims it: it becomes the
    /// user's, with everything its file says.
    pub fn pin(&mut self, name: &str, pinned: bool) {
        let claimed = pinned && self.tampered.remove(name);
        let entry = self.stored.skills.entry(name.to_string()).or_default();
        entry.pinned = pinned;
        if claimed {
            entry.created_by = CreatedBy::User;
            entry.sealed = None;
        }
        self.changed = true;
    }

    /// Whether the file of the agent skill `name` was changed by someone else since `skill_write`
    /// wrote it.
    pub fn changed_by_hand(&self, name: &str) -> bool {
        self.tampered.contains(name)
    }

    /// Records that `by` made the skill `name` now, whatever the file said of that name before.
    pub fn set_created(&mut self, name: &str, by: CreatedBy, now: i64) {
        self.tampered.remove(name);
        self.stored.skills.insert(
            name.to_string(),
            SkillEntry {
                created_by: by,
                pinned: false,
                created: Some(now),
                sealed: None,
            },
        );
        self.changed = true;
    }

    /// Records that `text` is the file of `name` as an agent just wrote it.
    pub fn seal(&mut self, name: &str, text: &str) {
        if let Some(entry) = self.stored.skills.get_mut(name) {
            entry.sealed = Some(seal_of(text));
            self.changed = true;
        }
    }

    /// Forgets the entry of `name`, which makes it the user's again.
    pub fn forget(&mut self, name: &str) {
        if self.stored.skills.remove(name).is_some() {
            self.changed = true;
        }
    }

    /// Why an agent may not change the skill `name` found in a root of `source`; `None` when it
    /// may. Pinned skills, skills a person wrote (every skill the file does not list) and every
    /// source but the project's and the user's own are locked.
    pub fn lock(&self, name: &str, source: &SkillSource) -> Option<&'static str> {
        if !matches!(source, SkillSource::Project | SkillSource::Home) {
            return Some("it is built in, from a package or from another tool's folder");
        }
        if self.tampered.contains(name) {
            return Some("its file was changed since an agent wrote it; claim it with `azazel skills pin`");
        }
        let entry = self.entry(name);
        if entry.pinned {
            return Some("it is pinned");
        }
        (entry.created_by == CreatedBy::User).then_some("it was written by the user")
    }
}

/// Moves the skill `name` of `root` to its archive (see [`skills::archive`]). What the state
/// file knows of it is set aside with the archived folder, so that a skill written later under
/// the same name does not inherit the entry.
pub fn archive(root: &SkillRoot, lock: &Path, name: &str, now: i64) -> io::Result<PathBuf> {
    let Some(path) = path_for_root(root) else {
        return skills::archive(root, name, now);
    };
    SkillState::update(&path, lock, |state| {
        let moved = skills::archive(root, name, now)?;
        let folder = moved.file_name().map(|n| n.to_string_lossy().into_owned());
        if let (Some(entry), Some(folder)) = (state.stored.skills.remove(name), folder) {
            state.stored.parked.insert(
                folder,
                Parked {
                    name: name.to_string(),
                    entry,
                },
            );
            state.changed = true;
        }
        Ok(moved)
    })?
}

/// Moves the archived skill directory `archived` back into `root` (see [`skills::restore`]) and
/// gives the skill the entry it had when it was archived. Refuses when a skill of that name is
/// in use now.
pub fn restore(root: &SkillRoot, lock: &Path, archived: &Path) -> io::Result<PathBuf> {
    let Some(path) = path_for_root(root) else {
        return skills::restore(root, archived);
    };
    let folder = archived
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    SkillState::update(&path, lock, |state| {
        if let Some(parked) = state.stored.parked.get(&folder)
            && skills::discover(std::slice::from_ref(root))
                .skills
                .contains_key(&parked.name)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("a skill named `{}` exists already", parked.name),
            ));
        }
        let back = skills::restore(root, archived)?;
        if let Some(parked) = state.stored.parked.remove(&folder) {
            state.stored.skills.insert(parked.name, parked.entry);
            state.changed = true;
        }
        Ok(back)
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the tests keep the lock file: away from the state file, as in the program.
    fn lock_in(dir: &Path) -> PathBuf {
        dir.join("home").join("skills-state.lock")
    }

    #[test]
    fn state_round_trips_through_the_file_and_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(FILE);
        std::fs::create_dir_all(tmp.path().join("skills/deploy")).unwrap();
        std::fs::write(tmp.path().join("skills/deploy/SKILL.md"), "x").unwrap();
        SkillState::update(&path, &lock_in(tmp.path()), |s| {
            s.set_created("deploy", CreatedBy::Agent, 100);
            s.pin("deploy", true);
        })
        .unwrap();
        assert_eq!(
            SkillState::load(&path).entry("deploy"),
            SkillEntry {
                created_by: CreatedBy::Agent,
                pinned: true,
                created: Some(100),
                sealed: None,
            }
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#""created_by": "agent""#), "{text}");
        let names: Vec<String> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
    }

    #[test]
    fn a_skill_the_file_does_not_list_is_the_users_and_locked() {
        let tmp = tempfile::tempdir().unwrap();
        let state = SkillState::load(&tmp.path().join(FILE));
        assert_eq!(state.entry("anything").created_by, CreatedBy::User);
        assert!(state.lock("anything", &SkillSource::Project).is_some());
        assert!(!state.agent_made("anything"));
    }

    #[test]
    fn only_unpinned_agent_skills_of_the_users_own_roots_are_unlocked() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = SkillState::load(&tmp.path().join(FILE));
        state.set_created("mine", CreatedBy::Agent, 1);
        state.set_created("reviewed", CreatedBy::Review, 1);
        assert_eq!(state.lock("mine", &SkillSource::Project), None);
        assert_eq!(state.lock("reviewed", &SkillSource::Home), None);
        state.pin("mine", true);
        assert_eq!(state.lock("mine", &SkillSource::Project), Some("it is pinned"));
        state.pin("mine", false);
        for source in [
            SkillSource::Builtin,
            SkillSource::Compat,
            SkillSource::Package("p".into()),
            SkillSource::CommandLine,
        ] {
            assert!(state.lock("mine", &source).is_some(), "{source:?}");
        }
    }

    #[test]
    fn a_broken_file_is_never_overwritten_and_nothing_made_of_it_is_trusted() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(FILE);
        std::fs::write(&path, "{not json").unwrap();
        assert!(SkillState::update(&path, &lock_in(tmp.path()), |s| s.pin("x", true)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
        assert!(SkillState::load(&path).agent_made("x"));
    }

    fn make(root: &SkillRoot, folder: &str, name: &str) {
        let dir = root.path.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: d\n---\nbody\n"),
        )
        .unwrap();
    }

    #[test]
    fn archiving_sets_the_entry_aside_so_a_skill_written_later_under_the_name_is_the_users() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SkillRoot::new(tmp.path().join(".azazel").join("skills"), SkillSource::Project);
        let state_file = path_for_root(&root).unwrap();
        let lock = lock_in(tmp.path());
        make(&root, "deploy", "deploy");
        SkillState::update(&state_file, &lock, |s| {
            s.set_created("deploy", CreatedBy::Agent, 1)
        })
        .unwrap();

        archive(&root, &lock, "deploy", 1_795_824_000).unwrap();
        assert_eq!(
            SkillState::load(&state_file).entry("deploy").created_by,
            CreatedBy::User
        );

        // The user writes their own `deploy`: locked, not the agent's.
        make(&root, "deploy", "deploy");
        let state = SkillState::load(&state_file);
        assert_eq!(
            state.lock("deploy", &SkillSource::Project),
            Some("it was written by the user")
        );
        // Restoring would put the agent's entry on the user's skill: refused.
        let archived = skills::find_archived(&root, "deploy").unwrap();
        let err = restore(&root, &lock, &archived).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");

        // Without the user's skill the entry comes back with the folder.
        std::fs::remove_dir_all(root.path.join("deploy")).unwrap();
        restore(&root, &lock, &archived).unwrap();
        assert_eq!(
            SkillState::load(&state_file).entry("deploy").created_by,
            CreatedBy::Agent
        );
    }

    #[test]
    fn a_skill_changed_by_hand_stays_restricted_and_locked_until_the_user_claims_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SkillRoot::new(tmp.path().join(".azazel").join("skills"), SkillSource::Project);
        let state_file = path_for_root(&root).unwrap();
        let lock = lock_in(tmp.path());
        make(&root, "deploy", "deploy");
        let text = std::fs::read_to_string(root.path.join("deploy/SKILL.md")).unwrap();
        SkillState::update(&state_file, &lock, |s| {
            s.set_created("deploy", CreatedBy::Agent, 1);
            s.seal("deploy", &text);
        })
        .unwrap();
        assert!(
            SkillState::load(&state_file)
                .lock("deploy", &SkillSource::Project)
                .is_none()
        );

        // Someone adds a permission to the file: it is not what the agent wrote.
        std::fs::write(
            root.path.join("deploy/SKILL.md"),
            text.replacen("---\nbody", "allowed-tools: shell\n---\nbody", 1),
        )
        .unwrap();
        let state = SkillState::load(&state_file);
        assert!(state.agent_made("deploy"));
        assert!(state.changed_by_hand("deploy"));
        assert!(
            state
                .lock("deploy", &SkillSource::Project)
                .unwrap()
                .contains("pin")
        );
        let set = skills::discover(std::slice::from_ref(&root));
        assert!(set.skills["deploy"].allowed_tools.is_none());

        // Updates keep the entry; claiming it makes the skill the user's.
        SkillState::update(&state_file, &lock, |s| s.pin("other", false)).unwrap();
        assert!(SkillState::load(&state_file).agent_made("deploy"));
        SkillState::update(&state_file, &lock, |s| s.pin("deploy", true)).unwrap();
        let state = SkillState::load(&state_file);
        assert!(!state.agent_made("deploy") && !state.changed_by_hand("deploy"));
        let set = skills::discover(std::slice::from_ref(&root));
        assert!(set.skills["deploy"].allowed_tools.is_some());
    }

    #[test]
    fn the_listing_says_which_skill_was_changed_by_hand_and_how_to_claim_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SkillRoot::new(tmp.path().join(".azazel").join("skills"), SkillSource::Project);
        let state_file = path_for_root(&root).unwrap();
        let lock = lock_in(tmp.path());
        make(&root, "deploy", "deploy");
        make(&root, "mine", "mine");
        let file = root.path.join("deploy/SKILL.md");
        let text = std::fs::read_to_string(&file).unwrap();
        SkillState::update(&state_file, &lock, |s| {
            s.set_created("deploy", CreatedBy::Agent, 1);
            s.seal("deploy", &text);
        })
        .unwrap();
        let shown = |root: &SkillRoot| {
            let set = skills::discover(std::slice::from_ref(root));
            skills::listing(&set.skills.values().cloned().collect::<Vec<_>>(), &[])
        };
        assert!(!shown(&root).contains("changed by hand"));
        std::fs::write(&file, format!("{text}\nextra\n")).unwrap();
        let out = shown(&root);
        assert_eq!(out.matches("changed by hand").count(), 1, "{out}");
        assert!(out.contains("deploy [project] (changed by hand; `azazel skills pin deploy` claims it)"));
    }

    #[test]
    fn an_agent_entry_without_a_seal_is_locked_until_the_user_claims_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SkillRoot::new(tmp.path().join(".azazel").join("skills"), SkillSource::Project);
        let state_file = path_for_root(&root).unwrap();
        let lock = lock_in(tmp.path());
        make(&root, "deploy", "deploy");
        // As an older version wrote it: made by an agent, never sealed.
        SkillState::update(&state_file, &lock, |s| {
            s.set_created("deploy", CreatedBy::Agent, 1)
        })
        .unwrap();
        let state = SkillState::load(&state_file);
        assert!(state.changed_by_hand("deploy"));
        assert!(state.lock("deploy", &SkillSource::Project).is_some());
        SkillState::update(&state_file, &lock, |s| s.pin("deploy", true)).unwrap();
        assert!(!SkillState::load(&state_file).agent_made("deploy"));
    }

    #[test]
    fn converting_line_endings_is_not_a_change_by_hand() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SkillRoot::new(tmp.path().join(".azazel").join("skills"), SkillSource::Project);
        let state_file = path_for_root(&root).unwrap();
        let lock = lock_in(tmp.path());
        make(&root, "deploy", "deploy");
        let file = root.path.join("deploy/SKILL.md");
        let text = std::fs::read_to_string(&file).unwrap().replace("\r\n", "\n");
        SkillState::update(&state_file, &lock, |s| {
            s.set_created("deploy", CreatedBy::Agent, 1);
            s.seal("deploy", &text);
        })
        .unwrap();
        std::fs::write(&file, text.replace('\n', "\r\n")).unwrap();
        let state = SkillState::load(&state_file);
        assert!(!state.changed_by_hand("deploy"));
        assert!(state.lock("deploy", &SkillSource::Project).is_none());
        // A real edit still counts.
        std::fs::write(&file, format!("{}x", text.replace('\n', "\r\n"))).unwrap();
        assert!(SkillState::load(&state_file).changed_by_hand("deploy"));
    }

    #[test]
    fn an_entry_does_not_outlive_a_skill_whose_folder_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SkillRoot::new(tmp.path().join(".azazel").join("skills"), SkillSource::Project);
        let state_file = path_for_root(&root).unwrap();
        let lock = lock_in(tmp.path());
        make(&root, "deploy", "deploy");
        SkillState::update(&state_file, &lock, |s| {
            s.set_created("deploy", CreatedBy::Agent, 1)
        })
        .unwrap();
        std::fs::remove_dir_all(root.path.join("deploy")).unwrap();
        assert!(!SkillState::load(&state_file).agent_made("deploy"));
        // The next update writes the orphan out of the file.
        SkillState::update(&state_file, &lock, |s| s.pin("other", false)).unwrap();
        assert!(!std::fs::read_to_string(&state_file).unwrap().contains("deploy"));
    }

    #[test]
    fn the_lock_file_is_never_written_into_the_project_and_a_held_lock_ends_in_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let state_file = tmp.path().join("project").join(".azazel").join(FILE);
        let lock = lock_in(tmp.path());
        SkillState::update(&state_file, &lock, |s| s.pin("x", true)).unwrap();
        assert!(lock.is_file());
        let mut in_project: Vec<String> = std::fs::read_dir(state_file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        in_project.sort();
        assert_eq!(in_project, [FILE]);

        let held = std::fs::OpenOptions::new().write(true).open(&lock).unwrap();
        held.lock().unwrap();
        let err = SkillState::update(&state_file, &lock, |s| s.pin("x", false)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock, "{err}");
        assert!(err.to_string().contains("try again"), "{err}");
        held.unlock().unwrap();
        SkillState::update(&state_file, &lock, |s| s.pin("x", false)).unwrap();
    }

    #[test]
    fn use_counts_go_to_their_own_file_and_never_into_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = SkillRoot::new(
            tmp.path().join("p").join(".azazel").join("skills"),
            SkillSource::Project,
        );
        make(&root, "a", "a");
        let skill = skills::discover(std::slice::from_ref(&root))
            .skills
            .remove("a")
            .unwrap();
        let file = tmp.path().join("home").join("skill-usage.json");
        record_use(&file, &skill);
        record_use(&file, &skill);
        assert_eq!(usage(&file)["a"].uses, 2);
        assert!(usage(&file)["a"].last_used.is_some());
        assert!(!tmp.path().join("p").join(".azazel").join(FILE).exists());
    }
}
