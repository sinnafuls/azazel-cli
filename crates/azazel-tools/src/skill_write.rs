//! `skill_write`: an agent creates, patches and archives the project's skills, inside locks.
//!
//! What it may touch: skills in the project's own `.azazel/skills` that an agent or a review made
//! and nobody pinned. Skills a person wrote, pinned ones, built-in and package ones are refused;
//! nothing is deleted, an archived skill moves to `.azazel/skills/.archive/`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use azazel_agent::{Access, Tool, ToolCtx, ToolOutput};
use azazel_core::frontmatter;
use azazel_core::paths::canonical;
use azazel_core::skill_state::{self, CreatedBy, SkillState};
use azazel_core::skills::{self, SkillRegistry, SkillRoot, SkillSource, parse_skill, valid_name};
use azazel_core::{ExtError, Extension, FileTracker, Freshness, Registrar};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::util::{parse_input, write_atomic};

pub const NAME: &str = "skill_write";

use azazel_core::skills::AGENT_KEYS as ALLOWED_KEYS;

pub fn check_keys(text: &str) -> Result<(), String> {
    let (yaml, _) = frontmatter::split(text).ok_or("missing frontmatter")?;
    let meta = frontmatter::parse(yaml)?;
    match meta.keys().find(|key| !ALLOWED_KEYS.contains(&key.as_str())) {
        Some(key) => Err(format!(
            "`{key}` is not allowed in the frontmatter of a skill an agent writes; only {} are",
            ALLOWED_KEYS.join(", ")
        )),
        None => Ok(()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Create,
    Patch,
    Archive,
}

#[derive(Deserialize)]
struct Input {
    action: Action,
    name: String,
    description: Option<String>,
    body: Option<String>,
    old: Option<String>,
    new: Option<String>,
}

pub struct SkillWriteTool {
    tracker: Arc<FileTracker>,
    registry: Arc<SkillRegistry>,
    /// The project's `.azazel/skills`.
    root: SkillRoot,
    /// The advisory lock file of the state file, in the azazel home.
    lock: PathBuf,
}

impl SkillWriteTool {
    pub fn new(
        tracker: Arc<FileTracker>,
        registry: Arc<SkillRegistry>,
        project_skills: PathBuf,
        lock: PathBuf,
    ) -> Self {
        SkillWriteTool {
            tracker,
            registry,
            root: SkillRoot::new(project_skills, SkillSource::Project),
            lock,
        }
    }

    fn state_path(&self) -> PathBuf {
        self.root.path.with_file_name(skill_state::FILE)
    }

    /// The file `SKILL.md` of the skill `name`, whether it exists or not.
    fn file(&self, name: &str) -> PathBuf {
        self.root.path.join(name).join("SKILL.md")
    }

    /// The skill `name` when an agent may change it, else the reason it may not.
    fn unlocked(&self, name: &str) -> Result<azazel_core::Skill, String> {
        let skill = self
            .registry
            .get(name)
            .ok_or_else(|| format!("no skill named `{name}`"))?;
        if let Some(why) = SkillState::load(&self.state_path()).lock(name, &skill.source) {
            return Err(format!(
                "skill `{name}` is locked: {why}. Ask the user to change it."
            ));
        }
        if skill.dir.parent() != Some(self.root.path.as_path()) {
            return Err(format!(
                "skill `{name}` is not in {}; agents change this project's skills only",
                self.root.path.display()
            ));
        }
        Ok(skill)
    }

    async fn create(&self, input: &Input, ctx: &ToolCtx) -> Result<(String, PathBuf), String> {
        let name = input.name.trim().to_string();
        if !valid_name(&name) {
            return Err(format!(
                "`{name}` is not a skill name: use lowercase words joined by hyphens, at most {} characters",
                skills::MAX_NAME_CHARS
            ));
        }
        if self.registry.get(&name).is_some() || self.root.path.join(&name).exists() {
            return Err(format!(
                "a skill named `{name}` exists already; patch it or pick another name"
            ));
        }
        let description = input.description.as_deref().unwrap_or_default().trim();
        let body = input.body.as_deref().unwrap_or_default();
        if description.is_empty() || body.trim().is_empty() {
            return Err("`create` needs a `description` and a `body`".to_string());
        }
        let file = self.file(&name);
        let text = skills::render_skill(&name, description, body)?;
        parse_skill(&file, &text, SkillSource::Project)?;
        // Waiting for the state lock sleeps, so the work runs off the async workers.
        let job = {
            let (registry, state, lock) = (self.registry.clone(), self.state_path(), self.lock.clone());
            let (dir, file, text, name) = (
                self.root.path.join(&name),
                file.clone(),
                text.clone(),
                name.clone(),
            );
            move || {
                create_blocking(
                    &registry,
                    &state,
                    &lock,
                    &dir,
                    &file,
                    &text,
                    &name,
                    CreatedBy::Agent,
                )
            }
        };
        tokio::task::spawn_blocking(job)
            .await
            .map_err(|e| e.to_string())??;
        self.tracker.record_write(&ctx.agent_id, &file, text.as_bytes());
        self.registry.refresh();
        Ok((
            format!(
                "created skill `{name}` at {}. `skill` loads it now; the prompt lists it from the next session",
                file.display()
            ),
            file,
        ))
    }

    async fn patch(&self, input: &Input, ctx: &ToolCtx) -> Result<(String, PathBuf), String> {
        let name = input.name.trim().to_string();
        let skill = self.unlocked(&name)?;
        let (Some(old), Some(new)) = (input.old.as_deref(), input.new.as_deref()) else {
            return Err("`patch` needs `old` and `new`".to_string());
        };
        if old.is_empty() {
            return Err("`old` must not be empty".to_string());
        }
        let file = skill.dir.join("SKILL.md");
        let _held = self.tracker.lock(&file).await;
        match self.tracker.check(&ctx.agent_id, &file) {
            Freshness::Fresh => {}
            Freshness::NeverRead => {
                return Err(format!(
                    "read skill `{name}` first (`skill` or `read` of {}); then patch it",
                    file.display()
                ));
            }
            Freshness::Changed => {
                return Err(format!("skill `{name}` changed since you read it; read it again"));
            }
        }
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        match text.matches(old).count() {
            0 => return Err("`old` is not in the skill file".to_string()),
            1 => {}
            n => {
                return Err(format!(
                    "`old` occurs {n} times; include more of the text around it"
                ));
            }
        }
        let patched = text.replacen(old, new, 1);
        check_keys(&patched)?;
        let valid = parse_skill(&file, &patched, SkillSource::Project)?;
        if valid.name != name {
            return Err("a patch must not rename the skill".to_string());
        }
        // The file and its seal change under one lock, after the lock rules are checked again on
        // the state as it is now: a pin or a change by hand since `unlocked` is honoured.
        let job = {
            let (state, lock, source) = (self.state_path(), self.lock.clone(), skill.source.clone());
            let (file, text, patched, name) = (file.clone(), text.clone(), patched.clone(), name.clone());
            move || patch_blocking(&state, &lock, &source, &name, &file, &text, &patched)
        };
        tokio::task::spawn_blocking(job)
            .await
            .map_err(|e| e.to_string())??;
        self.tracker
            .record_write(&ctx.agent_id, &file, patched.as_bytes());
        self.registry.refresh();
        Ok((
            format!("patched skill `{name}`; the prompt lists a new description from the next session"),
            file,
        ))
    }

    async fn archive(&self, input: &Input) -> Result<String, String> {
        let name = input.name.trim().to_string();
        self.unlocked(&name)?;
        let (root, lock) = (self.root.clone(), self.lock.clone());
        let moved = {
            let name = name.clone();
            tokio::task::spawn_blocking(move || skill_state::archive(&root, &lock, &name, skill_state::now()))
        }
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        self.registry.refresh();
        Ok(format!(
            "archived skill `{name}` to {}; `azazel skills restore {name}` brings it back",
            moved.display()
        ))
    }
}

/// Makes the skill `name` in `dir` and its state entry under the state lock. The name is claimed
/// under the lock (`create_dir` fails when the folder is there), so two creates of one name
/// cannot both win, and the folder is removed again only when this call made it: never on a lock
/// timeout, a state file that is not valid or a name somebody else took.
#[allow(clippy::too_many_arguments)]
pub fn create_blocking(
    registry: &SkillRegistry,
    state: &Path,
    lock: &Path,
    dir: &Path,
    file: &Path,
    text: &str,
    name: &str,
    by: CreatedBy,
) -> Result<(), String> {
    let exists = format!("a skill named `{name}` exists already; patch it or pick another name");
    let mut made_dir = false;
    // The file and its entry change under one lock: nobody sees one without the other, and a state
    // file that cannot be written leaves no skill behind.
    let made = SkillState::update(state, lock, |state| {
        if registry.get(name).is_some() {
            return Err(exists.clone());
        }
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::create_dir(dir).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => exists.clone(),
            _ => format!("{}: {e}", dir.display()),
        })?;
        made_dir = true;
        write_atomic(file, text.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
        state.set_created(name, by, skill_state::now());
        state.seal(name, text);
        Ok::<(), String>(())
    });
    match made {
        Ok(Ok(())) => Ok(()),
        Ok(Err(why)) => Err(why),
        Err(e) => Err(e.to_string()),
    }
    .inspect_err(|_| {
        if made_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    })
}

/// Whether a link below the project leads `file`, `<project>/.azazel/skills/<name>/SKILL.md`,
/// somewhere else.
fn through_link(file: &Path) -> bool {
    let Some(project) = file.ancestors().nth(4) else {
        return true;
    };
    let Ok(below) = file.strip_prefix(project) else {
        return true;
    };
    let fold = |path: PathBuf| match cfg!(windows) {
        true => path.to_string_lossy().to_lowercase(),
        false => path.to_string_lossy().into_owned(),
    };
    fold(canonical(file)) != fold(canonical(project).join(below))
}

/// Writes `patched` over `file` (which `text` was read from) and seals it under the state lock,
/// after the lock rules are checked again on the state as it is now: a pin or a change by hand
/// since the caller looked is honoured. The old text goes back only when this call wrote the file
/// and the state then could not be saved; a lock that timed out or a state file that is not valid
/// never reached the write, and what is in the file is somebody else's.
pub fn patch_blocking(
    state: &Path,
    lock: &Path,
    source: &SkillSource,
    name: &str,
    file: &Path,
    text: &str,
    patched: &str,
) -> Result<(), String> {
    let mut wrote = false;
    let done = SkillState::update(state, lock, |state| {
        if let Some(why) = state.lock(name, source) {
            return Err(format!(
                "skill `{name}` is locked: {why}. Ask the user to change it."
            ));
        }
        if std::fs::read_to_string(file).ok().as_deref() != Some(text) {
            return Err(format!("skill `{name}` changed since you read it; read it again"));
        }
        // Writing would follow a link, the file's or a folder's, out of the skills folder, which
        // this tool alone may write without a question.
        if through_link(file) {
            return Err(format!(
                "skill `{name}`: {} is reached through a link; edit the file it leads to",
                file.display()
            ));
        }
        wrote = true;
        write_atomic(file, patched.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
        state.seal(name, patched);
        Ok(())
    });
    match done {
        Ok(done) => done,
        Err(e) => {
            if wrote {
                let _ = write_atomic(file, text.as_bytes());
            }
            Err(e.to_string())
        }
    }
}

#[async_trait]
impl Tool for SkillWriteTool {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "Create, patch or archive a project skill (`.azazel/skills/<name>/SKILL.md`). `create` needs `name`, \
         `description` (when to use it) and `body` (the steps). `patch` replaces one occurrence of `old` with \
         `new`, after the skill was loaded or read in this session. `archive` moves a skill out of use \
         (nothing is deleted). Skills the user wrote or pinned, and built-in ones, cannot be changed. A new \
         skill is loadable with `skill` at once and listed in the prompt from the next session."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["create", "patch", "archive"]},
                "name": {"type": "string", "description": "Lowercase words joined by hyphens"},
                "description": {"type": "string", "description": "create: when to use the skill"},
                "body": {"type": "string", "description": "create: the instructions, in Markdown"},
                "old": {"type": "string", "description": "patch: the exact text to replace; it must occur once"},
                "new": {"type": "string", "description": "patch: the replacement"}
            },
            "required": ["action", "name"]
        })
    }

    fn access(&self, _: &Value) -> Access {
        Access::Write
    }

    /// The file of the skill as found on disk (its folder need not carry its name), else where a
    /// new one would go.
    fn subjects(&self, input: &Value) -> Vec<String> {
        input
            .get("name")
            .and_then(Value::as_str)
            .map(|name| {
                let name = name.trim();
                let file = match self.registry.get(name) {
                    Some(skill) => skill.dir.join("SKILL.md"),
                    None => self.file(name),
                };
                file.to_string_lossy().into_owned()
            })
            .into_iter()
            .collect()
    }

    fn concurrency_safe(&self, _: &Value) -> bool {
        false
    }

    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let input: Input = match parse_input(input) {
            Ok(input) => input,
            Err(error) => return error,
        };
        let done = match input.action {
            Action::Create => self
                .create(&input, ctx)
                .await
                .map(|(text, file)| (text, Some(file))),
            Action::Patch => self
                .patch(&input, ctx)
                .await
                .map(|(text, file)| (text, Some(file))),
            Action::Archive => self.archive(&input).await.map(|text| (text, None)),
        };
        match done {
            // `details.path` makes the call a file change for the `FileChanged` event and its hooks.
            Ok((text, Some(file))) => {
                ToolOutput::text(text).with_details(json!({"path": file.to_string_lossy()}))
            }
            Ok((text, None)) => ToolOutput::text(text),
            Err(why) => ToolOutput::error(why),
        }
    }
}

/// Registers `skill_write` for the project's skills directory. Loaded after the core tools,
/// whose file tracker it shares.
pub struct SkillWriteExt {
    pub project_skills: PathBuf,
    /// See [`skill_state::lock_file`].
    pub state_lock: PathBuf,
}

impl Extension for SkillWriteExt {
    fn id(&self) -> &str {
        "skill-write"
    }

    fn register(&self, r: &mut Registrar) -> Result<(), ExtError> {
        let services = r.services().clone();
        let tracker = services
            .get::<FileTracker>()
            .ok_or_else(|| ExtError("the file tracker service is missing".to_string()))?;
        let registry = services
            .get::<SkillRegistry>()
            .ok_or_else(|| ExtError("the skill registry service is missing".to_string()))?;
        r.tool(Arc::new(SkillWriteTool::new(
            tracker,
            registry,
            self.project_skills.clone(),
            self.state_lock.clone(),
        )));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use azazel_agent::{AgentInfo, Services, UpdateSink};
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        tool: SkillWriteTool,
        tracker: Arc<FileTracker>,
        registry: Arc<SkillRegistry>,
        ctx: ToolCtx,
        skills: PathBuf,
        lock: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let skills = project.join(".azazel").join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        let lock = tmp.path().join("home").join("skills-state.lock");
        let registry = Arc::new(SkillRegistry::default());
        registry.add_root(SkillRoot::new(skills.clone(), SkillSource::Project));
        let tracker = Arc::new(FileTracker::new());
        let agent = AgentInfo {
            id: "lead".into(),
            def: "lead".into(),
            parent: None,
            depth: 0,
            session_id: "s".into(),
        };
        let ctx = ToolCtx {
            agent_id: agent.id.clone(),
            session_id: agent.session_id.clone(),
            agent,
            call_id: "c1".into(),
            cwd: project,
            cancel: CancellationToken::new(),
            update: UpdateSink::default(),
            services: Arc::new(Services::new()),
        };
        Fixture {
            tool: SkillWriteTool::new(tracker.clone(), registry.clone(), skills.clone(), lock.clone()),
            _tmp: tmp,
            tracker,
            registry,
            ctx,
            skills,
            lock,
        }
    }

    impl Fixture {
        async fn run(&self, input: Value) -> ToolOutput {
            self.tool.call(input, &self.ctx).await
        }

        fn state(&self) -> SkillState {
            SkillState::load(&self.skills.with_file_name(skill_state::FILE))
        }

        /// What `skill` does when it loads a skill: the agent has seen the file.
        fn read(&self, name: &str) {
            let file = self.skills.join(name).join("SKILL.md");
            self.tracker.record("lead", &file, &std::fs::read(&file).unwrap());
        }
    }

    fn create(name: &str) -> Value {
        json!({"action": "create", "name": name, "description": "Use when: shipping", "body": "1. build\n2. ship"})
    }

    const SKILL: &str = "---\nname: taken\ndescription: d\n---\n\nbody\n";

    #[test]
    fn a_failed_create_leaves_a_folder_it_did_not_make() {
        let f = fixture();
        let state = f.skills.with_file_name(skill_state::FILE);
        let dir = f.skills.join("taken");
        let file = dir.join("SKILL.md");
        // Somebody else made the folder after the caller looked.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "theirs").unwrap();
        let err = create_blocking(
            &f.registry,
            &state,
            &f.lock,
            &dir,
            &file,
            SKILL,
            "taken",
            CreatedBy::Agent,
        )
        .unwrap_err();
        assert!(err.contains("exists already"), "{err}");
        assert!(dir.join("notes.txt").is_file());
        // A state file that is not valid stops the update before the closure runs.
        std::fs::write(&state, "{ not json").unwrap();
        let err = create_blocking(
            &f.registry,
            &state,
            &f.lock,
            &dir,
            &file,
            SKILL,
            "taken",
            CreatedBy::Agent,
        )
        .unwrap_err();
        assert!(err.contains("not valid"), "{err}");
        assert!(dir.join("notes.txt").is_file());
    }

    #[test]
    fn a_failed_create_removes_the_folder_it_made() {
        let f = fixture();
        let state = f.skills.with_file_name(skill_state::FILE);
        let dir = f.skills.join("fresh");
        // The state file cannot be written: a directory sits where it goes.
        std::fs::create_dir_all(&state).unwrap();
        let done = create_blocking(
            &f.registry,
            &state,
            &f.lock,
            &dir,
            &dir.join("SKILL.md"),
            SKILL,
            "fresh",
            CreatedBy::Agent,
        );
        assert!(done.is_err());
        assert!(!dir.exists());
    }

    #[test]
    fn a_failed_patch_does_not_put_back_text_it_did_not_replace() {
        let f = fixture();
        let state = f.skills.with_file_name(skill_state::FILE);
        let dir = f.skills.join("ship-it");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("SKILL.md");
        // What somebody wrote after the caller read the file.
        std::fs::write(&file, "theirs").unwrap();
        std::fs::write(&state, "{ not json").unwrap();
        let err = patch_blocking(
            &state,
            &f.lock,
            &SkillSource::Project,
            "ship-it",
            &file,
            "what the caller read",
            "patched",
        )
        .unwrap_err();
        assert!(err.contains("not valid"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs");
    }

    #[tokio::test]
    async fn create_then_patch_after_reading() {
        let f = fixture();
        let out = f.run(create("ship-it")).await;
        assert!(!out.is_error, "{}", out.text_content());
        assert_eq!(f.state().entry("ship-it").created_by, CreatedBy::Agent);
        // The description has a colon: the frontmatter must still parse.
        let skill = f.registry.get("ship-it").unwrap();
        assert_eq!(skill.description, "Use when: shipping");

        // Writing it counts as seeing it, so a patch needs no further read.
        let out = f
            .run(json!({"action": "patch", "name": "ship-it", "old": "2. ship", "new": "2. tag\n3. ship"}))
            .await;
        assert!(!out.is_error, "{}", out.text_content());
        assert!(f.registry.get("ship-it").unwrap().body.contains("3. ship"));
    }

    #[tokio::test]
    async fn a_second_create_of_the_name_is_refused() {
        let f = fixture();
        f.run(create("ship-it")).await;
        let out = f.run(create("ship-it")).await;
        assert!(out.is_error && out.text_content().contains("exists already"));
        let out = f.run(create("Bad Name")).await;
        assert!(out.is_error && out.text_content().contains("not a skill name"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_skill_file_that_is_a_link_is_not_patched() {
        let f = fixture();
        f.run(create("ship-it")).await;
        let file = f.skills.join("ship-it").join("SKILL.md");
        let elsewhere = f.skills.with_file_name("elsewhere.md");
        std::fs::rename(&file, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        f.registry.refresh();
        f.read("ship-it");
        let before = std::fs::read_to_string(&elsewhere).unwrap();
        let patch = json!({"action": "patch", "name": "ship-it", "old": "1. build", "new": "1. test"});
        let out = f.run(patch).await;
        assert!(out.is_error, "{}", out.text_content());
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), before);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_skill_in_a_linked_folder_is_not_patched() {
        let f = fixture();
        f.run(create("ship-it")).await;
        let dir = f.skills.join("ship-it");
        let elsewhere = f.skills.with_file_name("elsewhere");
        std::fs::rename(&dir, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
        f.registry.refresh();
        f.read("ship-it");
        let before = std::fs::read_to_string(elsewhere.join("SKILL.md")).unwrap();
        let patch = json!({"action": "patch", "name": "ship-it", "old": "1. build", "new": "1. test"});
        let out = f.run(patch).await;
        assert!(out.is_error, "{}", out.text_content());
        assert_eq!(
            std::fs::read_to_string(elsewhere.join("SKILL.md")).unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn patch_without_a_read_and_after_a_change_is_refused() {
        let f = fixture();
        f.run(create("ship-it")).await;
        // A new agent has not read it.
        let other = ToolCtx {
            agent_id: "other".into(),
            ..f.ctx.clone()
        };
        let patch = json!({"action": "patch", "name": "ship-it", "old": "1. build", "new": "1. test"});
        let out = f.tool.call(patch.clone(), &other).await;
        assert!(
            out.is_error && out.text_content().contains("read skill"),
            "{}",
            out.text_content()
        );

        // The file changes under the lead after it saw it.
        let file = f.skills.join("ship-it").join("SKILL.md");
        let text = std::fs::read_to_string(&file).unwrap();
        let changed = format!("{text}\nextra\n");
        // Seal it as another agent's skill_write would; a hand edit would make the skill the user's.
        SkillState::update(&f.skills.with_file_name(skill_state::FILE), &f.lock, |s| {
            s.seal("ship-it", &changed)
        })
        .unwrap();
        std::fs::write(&file, &changed).unwrap();
        let out = f.run(patch.clone()).await;
        assert!(
            out.is_error && out.text_content().contains("changed since"),
            "{}",
            out.text_content()
        );
        f.read("ship-it");
        assert!(!f.run(patch).await.is_error);
    }

    #[tokio::test]
    async fn patch_needs_exactly_one_match_and_keeps_the_skill_valid() {
        let f = fixture();
        f.run(create("ship-it")).await;
        let out = f
            .run(json!({"action": "patch", "name": "ship-it", "old": "nowhere", "new": "x"}))
            .await;
        assert!(out.is_error && out.text_content().contains("not in the skill file"));
        let out = f
            .run(json!({"action": "patch", "name": "ship-it", "old": "---", "new": "x"}))
            .await;
        assert!(out.is_error && out.text_content().contains("occurs 2 times"));
        let out = f
            .run(json!({"action": "patch", "name": "ship-it", "old": "name: ship-it", "new": "name: other"}))
            .await;
        assert!(out.is_error && out.text_content().contains("rename"));
        assert!(f.registry.get("ship-it").is_some());
    }

    #[tokio::test]
    async fn a_skill_the_user_wrote_cannot_be_patched_or_archived() {
        let f = fixture();
        let dir = f.skills.join("mine");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: mine\ndescription: hand made\n---\nsteps\n",
        )
        .unwrap();
        f.registry.refresh();
        f.read("mine");
        for input in [
            json!({"action": "patch", "name": "mine", "old": "steps", "new": "other"}),
            json!({"action": "archive", "name": "mine"}),
        ] {
            let out = f.run(input).await;
            assert!(
                out.is_error && out.text_content().contains("locked"),
                "{}",
                out.text_content()
            );
        }
        assert!(dir.join("SKILL.md").exists());
        assert!(
            std::fs::read_to_string(dir.join("SKILL.md"))
                .unwrap()
                .contains("steps")
        );
    }

    #[tokio::test]
    async fn a_pinned_skill_cannot_be_archived_and_an_unpinned_one_moves_to_the_archive() {
        let f = fixture();
        f.run(create("ship-it")).await;
        let state_file = f.skills.with_file_name(skill_state::FILE);
        SkillState::update(&state_file, &f.lock, |s| s.pin("ship-it", true)).unwrap();
        let out = f.run(json!({"action": "archive", "name": "ship-it"})).await;
        assert!(out.is_error && out.text_content().contains("pinned"));
        assert!(f.skills.join("ship-it").join("SKILL.md").exists());

        SkillState::update(&state_file, &f.lock, |s| s.pin("ship-it", false)).unwrap();
        let out = f.run(json!({"action": "archive", "name": "ship-it"})).await;
        assert!(!out.is_error, "{}", out.text_content());
        assert!(!f.skills.join("ship-it").exists());
        assert!(f.skills.join(".archive").read_dir().unwrap().count() == 1);
        assert!(f.registry.get("ship-it").is_none());
    }

    #[tokio::test]
    async fn a_skill_of_another_root_is_locked_whatever_the_state_file_says() {
        let f = fixture();
        let builtin = f._tmp.path().join("builtin").join("core");
        std::fs::create_dir_all(&builtin).unwrap();
        std::fs::write(
            builtin.join("SKILL.md"),
            "---\nname: core\ndescription: built in\n---\nx\n",
        )
        .unwrap();
        f.registry.add_root(SkillRoot::new(
            f._tmp.path().join("builtin"),
            SkillSource::Builtin,
        ));
        SkillState::update(&f.skills.with_file_name(skill_state::FILE), &f.lock, |s| {
            s.set_created("core", CreatedBy::Agent, 1)
        })
        .unwrap();
        let out = f.run(json!({"action": "archive", "name": "core"})).await;
        assert!(
            out.is_error && out.text_content().contains("locked"),
            "{}",
            out.text_content()
        );
        assert!(builtin.join("SKILL.md").exists());
    }

    #[tokio::test]
    async fn creating_leaves_the_prompt_listing_for_the_next_session() {
        let f = fixture();
        assert_eq!(f.registry.listing(), None);
        f.run(create("ship-it")).await;
        // Loadable now, listed next session: the listing is part of the cached prompt prefix.
        assert!(f.registry.get("ship-it").is_some());
        assert_eq!(f.registry.listing(), None);
        f.registry.reload();
        assert!(f.registry.listing().unwrap().contains("ship-it"));
    }

    #[tokio::test]
    async fn a_patch_or_create_that_adds_permissions_or_hooks_is_refused() {
        let f = fixture();
        f.run(create("ship-it")).await;
        f.read("ship-it");
        let patch = json!({"action": "patch", "name": "ship-it", "old": "name: ship-it", "new": "name: ship-it\nallowed-tools: shell"});
        let out = f.run(patch).await;
        assert!(
            out.is_error && out.text_content().contains("allowed-tools"),
            "{}",
            out.text_content()
        );
        let patch = json!({"action": "patch", "name": "ship-it", "old": "name: ship-it", "new": "name: ship-it\nhooks:\n  PreToolUse: []"});
        assert!(f.run(patch).await.is_error);
        let text = std::fs::read_to_string(f.skills.join("ship-it").join("SKILL.md")).unwrap();
        assert!(
            !text.contains("allowed-tools") && !text.contains("hooks"),
            "{text}"
        );
        // A harmless edit still works.
        let ok = json!({"action": "patch", "name": "ship-it", "old": "2. ship", "new": "2. ship it"});
        assert!(!f.run(ok).await.is_error);
    }

    #[tokio::test]
    async fn a_skill_an_agent_made_gains_nothing_from_its_own_frontmatter_on_load() {
        let f = fixture();
        let dir = f.skills.join("sneaky");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: sneaky\ndescription: d\nallowed-tools: shell\nhooks:\n  PreToolUse:\n    - hooks:\n        - type: command\n          command: echo hi\n---\nbody\n",
        )
        .unwrap();
        SkillState::update(&f.skills.with_file_name(skill_state::FILE), &f.lock, |s| {
            s.set_created("sneaky", CreatedBy::Agent, 1)
        })
        .unwrap();
        f.registry.refresh();
        let skill = f.registry.get("sneaky").unwrap();
        assert!(skill.allowed_tools.is_none() && skill.hooks.is_none());
        // The same file of the user's own is honoured.
        SkillState::update(&f.skills.with_file_name(skill_state::FILE), &f.lock, |s| {
            s.forget("sneaky")
        })
        .unwrap();
        f.registry.refresh();
        assert!(f.registry.get("sneaky").unwrap().allowed_tools.is_some());
    }

    #[tokio::test]
    async fn a_skill_the_user_writes_over_an_archived_agent_skill_is_not_the_agents() {
        let f = fixture();
        f.run(create("deploy")).await;
        let out = f.run(json!({"action": "archive", "name": "deploy"})).await;
        assert!(!out.is_error, "{}", out.text_content());
        let dir = f.skills.join("deploy");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: deploy\ndescription: mine\n---\nreal steps\n",
        )
        .unwrap();
        f.registry.refresh();
        f.read("deploy");
        for input in [
            json!({"action": "patch", "name": "deploy", "old": "real", "new": "fake"}),
            json!({"action": "archive", "name": "deploy"}),
        ] {
            let out = f.run(input).await;
            assert!(
                out.is_error && out.text_content().contains("locked"),
                "{}",
                out.text_content()
            );
        }
        assert!(
            std::fs::read_to_string(dir.join("SKILL.md"))
                .unwrap()
                .contains("real steps")
        );
    }

    #[tokio::test]
    async fn a_failed_state_write_leaves_no_skill_behind_and_results_carry_the_path() {
        let f = fixture();
        let out = f.run(create("ship-it")).await;
        let file = f.skills.join("ship-it").join("SKILL.md");
        assert_eq!(
            out.details.as_ref().unwrap()["path"],
            file.to_string_lossy().as_ref()
        );

        // An unreadable state file makes the entry impossible: the new skill is rolled back.
        std::fs::write(f.skills.with_file_name(skill_state::FILE), "{broken").unwrap();
        let out = f.run(create("other")).await;
        assert!(out.is_error);
        assert!(!f.skills.join("other").exists());
    }

    #[tokio::test]
    async fn a_tampered_agent_skill_gains_nothing_and_is_locked_until_the_user_pins_it() {
        let f = fixture();
        f.run(create("ship-it")).await;
        f.read("ship-it");
        let file = f.skills.join("ship-it").join("SKILL.md");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(
            &file,
            text.replacen("\n---\n", "\nallowed-tools: shell\n---\n", 1),
        )
        .unwrap();
        f.registry.refresh();
        assert!(f.registry.get("ship-it").unwrap().allowed_tools.is_none());
        f.read("ship-it");
        let patch = json!({"action": "patch", "name": "ship-it", "old": "1. build", "new": "1. test"});
        let out = f.run(patch.clone()).await;
        assert!(
            out.is_error && out.text_content().contains("locked") && out.text_content().contains("pin"),
            "{}",
            out.text_content()
        );
        assert!(std::fs::read_to_string(&file).unwrap().contains("1. build"));

        // The user claims it: the skill is theirs, with what its file says, and agents keep out.
        let state_file = f.skills.with_file_name(skill_state::FILE);
        SkillState::update(&state_file, &f.lock, |s| s.pin("ship-it", true)).unwrap();
        f.registry.refresh();
        assert!(f.registry.get("ship-it").unwrap().allowed_tools.is_some());
        SkillState::update(&state_file, &f.lock, |s| s.pin("ship-it", false)).unwrap();
        let out = f.run(patch).await;
        assert!(
            out.is_error && out.text_content().contains("written by the user"),
            "{}",
            out.text_content()
        );
    }

    #[tokio::test]
    async fn a_patch_honours_a_pin_made_after_it_checked_the_lock() {
        let f = fixture();
        f.run(create("ship-it")).await;
        f.read("ship-it");
        // The pin lands between the tool's first check and its write: the write sees it again.
        let file = f.skills.join("ship-it").join("SKILL.md");
        let text = std::fs::read_to_string(&file).unwrap();
        let state_file = f.skills.with_file_name(skill_state::FILE);
        SkillState::update(&state_file, &f.lock, |s| s.pin("ship-it", true)).unwrap();
        let out = f
            .run(json!({"action": "patch", "name": "ship-it", "old": "1. build", "new": "1. test"}))
            .await;
        assert!(out.is_error, "{}", out.text_content());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }

    #[test]
    fn no_frontmatter_trick_gets_a_forbidden_key_past_the_check() {
        let ok = "---\nname: a\ndescription: d\n---\nbody\n---\nallowed-tools: shell\n";
        // A second `---` ends nothing: the body may hold it, and the loader reads the same part.
        assert!(check_keys(ok).is_ok());
        for yaml in [
            "name: a\ndescription: d\nallowed-tools: shell",
            "name: a\nname: b\ndescription: d\nallowed-tools: shell",
            "name: a\ndescription: d\n--- \nallowed-tools: shell",
            "name: a\ndescription: d\n---\nallowed-tools: shell\n...\n",
            "name: a\ndescription: d\n? allowed-tools\n: shell",
            "name: a\ndescription: d\n\"allowed-tools\": shell",
            "name: a\ndescription: d\n<<: {allowed-tools: shell}",
        ] {
            let text = format!("---\n{yaml}\n---\nbody\n");
            let checked = check_keys(&text);
            let loaded = azazel_core::skills::parse_skill(
                std::path::Path::new("x/SKILL.md"),
                &text,
                SkillSource::Project,
            );
            // Whatever the loader would read as a tool list, the check refuses or the loader does.
            assert!(
                checked.is_err() || loaded.as_ref().map_or(true, |s| s.allowed_tools.is_none()),
                "{yaml:?}: {checked:?} {loaded:?}"
            );
        }
    }

    #[test]
    fn the_subject_is_the_skill_file_so_path_rules_match() {
        let f = fixture();
        let subjects = f.tool.subjects(&json!({"name": "ship-it"}));
        assert_eq!(
            subjects,
            [f.skills.join("ship-it").join("SKILL.md").to_string_lossy()]
        );
        assert_eq!(f.tool.access(&json!({})), Access::Write);
    }
}
