//! The review after a prompt: one request with no tools asks what the prompt showed that is worth
//! keeping, and the harness applies the answer. Nothing is written to the session or its context;
//! the request is counted as usage under the purpose `review`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use azazel_agent::compaction::{ContextEntry, render_span};
use azazel_agent::{AgentInfo, Services};
use azazel_ai::{Block, ModelSpec, Role, Router};
use azazel_core::config::ReviewConfig;
use azazel_core::side::{LeadModel, Side, SideQuestion, settled};
use azazel_core::skill_state::{CreatedBy, SkillState};
use azazel_core::skills::{self, SkillRegistry, SkillSource, parse_skill, valid_name};
use azazel_core::{Level, SessionStore, Ui};
use azazel_tools::skill_write::{check_keys, create_blocking, patch_blocking};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::store::{KINDS, MemoryStore, Remembered, Scope};

const ROLE: &str = "review";
const PURPOSE: &str = "review";
const TIMEOUT: Duration = Duration::from_secs(120);
/// Characters of a tool result a review on another model sees.
const RESULT_CHARS: usize = 1500;
/// Characters of the prompt a review on another model sees; the newest are kept.
const TURN_CHARS: usize = 40_000;
const TITLES: usize = 40;
const TITLE_CHARS: usize = 100;
const MAX_MEMORIES: usize = 5;
const MAX_SKILLS: usize = 2;

const INSTRUCTIONS: &str = "You review the work of a coding agent for things worth keeping. This is not a \
message from the user: do not use tools and do not continue the work. Reply with one JSON object and nothing \
else: {\"memories\": [{\"text\": \"one self-contained sentence\", \"kind\": \"fact\" | \"decision\" | \
\"preference\" | \"convention\" | \"gotcha\", \"scope\": \"project\" | \"user\"}], \"skills\": [{\"action\": \
\"create\", \"name\": \"lowercase-words\", \"description\": \"when to use it\", \"body\": \"markdown steps\"} | \
{\"action\": \"patch\", \"name\": \"existing-skill\", \"old\": \"exact text\", \"new\": \"replacement\"}]}.\n\
Rules:\n\
- Save only what the user said, or what a tool result in this turn showed. Never infer preferences.\n\
- Never include secrets, keys, tokens or passwords.\n\
- Do not repeat a memory listed below.\n\
- Propose a skill only for a procedure of three or more steps that worked in this turn and is likely to recur.\n\
- When nothing qualifies, reply {\"memories\": [], \"skills\": []}.";

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Reply {
    memories: Vec<MemoryItem>,
    skills: Vec<SkillItem>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct MemoryItem {
    text: String,
    kind: String,
    scope: String,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct SkillItem {
    action: String,
    name: String,
    description: String,
    body: String,
    old: String,
    new: String,
}

/// The object in a reply, which may be fenced or have text around it. A reply that is not the
/// expected object is an error, and nothing of it is applied.
fn parse(reply: &str) -> Result<Reply, String> {
    let object = reply
        .find('{')
        .zip(reply.rfind('}'))
        .filter(|(start, end)| start < end)
        .map(|(start, end)| &reply[start..=end])
        .ok_or("the reply holds no JSON object")?;
    serde_json::from_str(object).map_err(|e| format!("the reply is not the expected JSON: {e}"))
}

/// Text as it may be saved: secrets masked.
fn clean(text: &str) -> String {
    azazel_tui::text::redact(text.trim()).into_owned()
}

/// Where the review's skills go.
#[derive(Clone)]
pub(crate) struct SkillTarget {
    pub root: PathBuf,
    pub state: PathBuf,
    pub lock: PathBuf,
}

/// Creates and patches skills as proposed, through the functions `skill_write` uses, so the locks
/// and the state file hold. Returns what was done; a proposal that is refused is dropped.
fn apply_skills(registry: &SkillRegistry, target: &SkillTarget, items: &[SkillItem]) -> Vec<String> {
    let mut done = Vec::new();
    for item in items.iter().take(MAX_SKILLS) {
        let name = item.name.trim();
        let applied = match item.action.as_str() {
            "create" => create(registry, target, name, item),
            "patch" => patch(registry, target, name, item),
            _ => Err("unknown action".to_string()),
        };
        match applied {
            Ok(what) => {
                registry.refresh();
                done.push(format!("{what} skill {name}"));
            }
            Err(why) => tracing::debug!("review: skill `{name}` not applied: {why}"),
        }
    }
    done
}

fn create(
    registry: &SkillRegistry,
    target: &SkillTarget,
    name: &str,
    item: &SkillItem,
) -> Result<&'static str, String> {
    if !valid_name(name) {
        return Err("not a skill name".to_string());
    }
    let (description, body) = (clean(&item.description), clean(&item.body));
    if description.is_empty() || body.is_empty() {
        return Err("needs a description and a body".to_string());
    }
    let dir = target.root.join(name);
    let file = dir.join("SKILL.md");
    let text = skills::render_skill(name, &description, &body)?;
    parse_skill(&file, &text, SkillSource::Project)?;
    check_keys(&text)?;
    create_blocking(
        registry,
        &target.state,
        &target.lock,
        &dir,
        &file,
        &text,
        name,
        CreatedBy::Review,
    )?;
    Ok("created")
}

fn patch(
    registry: &SkillRegistry,
    target: &SkillTarget,
    name: &str,
    item: &SkillItem,
) -> Result<&'static str, String> {
    let skill = registry.get(name).ok_or("no such skill")?;
    if let Some(why) = SkillState::load(&target.state).lock(name, &skill.source) {
        return Err(format!("locked: {why}"));
    }
    if skill.dir.parent() != Some(target.root.as_path()) || item.old.is_empty() {
        return Err("not a skill of this project, or nothing to replace".to_string());
    }
    let file = skill.dir.join("SKILL.md");
    let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    if text.matches(item.old.as_str()).count() != 1 {
        return Err("`old` must occur exactly once".to_string());
    }
    let patched = text.replacen(item.old.as_str(), &clean(&item.new), 1);
    check_keys(&patched)?;
    if parse_skill(&file, &patched, SkillSource::Project)?.name != name {
        return Err("a patch must not rename the skill".to_string());
    }
    patch_blocking(
        &target.state,
        &target.lock,
        &skill.source,
        name,
        &file,
        &text,
        &patched,
    )?;
    Ok("patched")
}

/// The review of the lead's prompts. One lives in the memory extension's state.
pub(crate) struct Review {
    cfg: ReviewConfig,
    /// False in a run nobody watches.
    attended: AtomicBool,
    running: AtomicBool,
    skills: SkillTarget,
}

struct Running<'a>(&'a AtomicBool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Review {
    pub(crate) fn new(cfg: ReviewConfig, skills: SkillTarget) -> Review {
        Review {
            cfg,
            attended: AtomicBool::new(true),
            running: AtomicBool::new(false),
            skills,
        }
    }

    pub(crate) fn set_attended(&self, attended: bool) {
        self.attended.store(attended, Ordering::Relaxed);
    }

    fn on(&self) -> bool {
        self.cfg.enabled && self.attended.load(Ordering::Relaxed)
    }

    /// Whether the review saves memories, so that the extraction at the end of a session need not.
    pub(crate) fn saves_memories(&self) -> bool {
        self.on() && self.cfg.memory
    }

    /// At the end of a prompt of the lead: starts a review in the background when the prompt made
    /// enough calls and none is running.
    pub(crate) fn after_prompt(
        self: &Arc<Self>,
        store: Arc<MemoryStore>,
        services: Arc<Services>,
        agent: AgentInfo,
    ) {
        if !self.on() || agent.depth != 0 {
            return;
        }
        let Some(session) = services.get::<SessionStore>() else {
            return;
        };
        // Where the last turn starts, and how many tools it called.
        let (from, calls) = session.with_context(None, |context| {
            let from = context
                .iter()
                .rposition(|e| !e.summary && e.message.role == Role::User)
                .unwrap_or(0);
            let calls: usize = context[from..]
                .iter()
                .map(|e| e.message.tool_calls().count())
                .sum();
            (from, calls)
        });
        if calls < self.cfg.min_tool_calls as usize || azazel_core::limits::reached(&services) {
            return;
        }
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let entries = session.build_context(None);
        let review = self.clone();
        tokio::spawn(async move {
            let _running = Running(&review.running);
            match tokio::time::timeout(TIMEOUT, review.run(&store, &services, &agent, entries, from)).await {
                Ok(Ok(Some(notice))) => {
                    if let Some(ui) = services.get::<Ui>() {
                        ui.0.notify(Level::Info, &notice);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(why)) => tracing::debug!("review failed: {why}"),
                Err(_) => tracing::debug!("review timed out"),
            }
        });
    }

    async fn run(
        &self,
        store: &MemoryStore,
        services: &Services,
        agent: &AgentInfo,
        entries: Vec<ContextEntry>,
        from: usize,
    ) -> Result<Option<String>, String> {
        let side = services.get::<Side>().ok_or("no side requests")?;
        let router = services.get::<Router>().ok_or("no router")?;
        let role = [ModelSpec::Role(ROLE.to_string())];
        let Some(model) = router.resolve(&role).into_iter().next() else {
            return Ok(None);
        };
        let mut titles = String::from("Memories already saved:\n");
        let mut rows = store.list(Scope::Project).await?;
        rows.extend(store.list(Scope::Global).await?);
        for row in rows.iter().take(TITLES) {
            let title: String = row.text.chars().take(TITLE_CHARS).collect();
            titles.push_str(&format!("- {title}\n"));
        }
        if rows.is_empty() {
            titles.push_str("(none)\n");
        }
        let lead = services.get::<LeadModel>().map(|lead| (lead.0)());
        let shares = lead
            .as_ref()
            .and_then(|chain| router.resolve(chain).into_iter().next())
            .is_some_and(|first| first.key() == model.key());
        let question = if let (true, Some(chain)) = (shares, lead) {
            // The lead's own conversation, then the instruction: the provider's cache of it is used.
            SideQuestion {
                agent,
                context: settled(entries.into_iter().map(|e| e.message).collect()),
                question: format!("{INSTRUCTIONS}\n\n{titles}"),
                chain,
                purpose: PURPOSE,
                framed: true,
            }
        } else {
            let mut turn = entries[from..].to_vec();
            for entry in &mut turn {
                for block in &mut entry.message.content {
                    if let Block::ToolResult { content, .. } = block {
                        for inner in content {
                            if let Block::Text { text } = inner
                                && text.chars().count() > RESULT_CHARS
                            {
                                *text = text.chars().take(RESULT_CHARS).collect::<String>() + " [...]";
                            }
                        }
                    }
                }
            }
            SideQuestion {
                agent,
                context: Vec::new(),
                question: format!(
                    "{INSTRUCTIONS}\n\n{titles}\n<turn>\n{}\n</turn>",
                    render_span(&turn, TURN_CHARS)
                ),
                chain: role.to_vec(),
                purpose: PURPOSE,
                framed: false,
            }
        };
        let answer = side.ask(question, &mut |_| {}, CancellationToken::new()).await?;
        let reply = parse(&answer.text)?;

        let mut saved = 0;
        if self.cfg.memory {
            for item in reply.memories.iter().take(MAX_MEMORIES) {
                let text = clean(&item.text);
                let kind = if KINDS.contains(&item.kind.as_str()) {
                    item.kind.as_str()
                } else {
                    "fact"
                };
                if text.is_empty() {
                    continue;
                }
                let session = Some(agent.session_id.as_str());
                let stored = if item.scope == "user" {
                    store.similar_in(Scope::Global, &text).await?.is_none()
                        && store.save(&text, kind, &[], Scope::Global, session).await.is_ok()
                } else {
                    matches!(
                        store.remember(&text, kind, &[], session).await?,
                        Remembered::Stored(_)
                    )
                };
                saved += usize::from(stored);
            }
        }
        let mut notice = Vec::new();
        if saved > 0 {
            notice.push(format!(
                "saved {saved} {}",
                if saved == 1 { "memory" } else { "memories" }
            ));
        }
        if self.cfg.skills
            && let Some(registry) = services.get::<SkillRegistry>()
        {
            let (target, items) = (self.skills.clone(), reply.skills);
            let done = tokio::task::spawn_blocking(move || apply_skills(&registry, &target, &items))
                .await
                .map_err(|e| e.to_string())?;
            notice.extend(done);
        }
        Ok((!notice.is_empty()).then(|| format!("Review {}.", notice.join(", "))))
    }
}

#[cfg(test)]
mod tests {
    use azazel_core::skill_state;
    use azazel_core::skills::SkillRoot;

    use super::*;

    fn skill(action: &str, name: &str) -> SkillItem {
        SkillItem {
            action: action.into(),
            name: name.into(),
            description: "Deploy the site".into(),
            body: "1. build\n2. test\n3. push".into(),
            old: "push".into(),
            new: "ship".into(),
        }
    }

    fn fixture() -> (tempfile::TempDir, SkillRegistry, SkillTarget) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project").join(".azazel").join("skills");
        std::fs::create_dir_all(&root).unwrap();
        let registry = SkillRegistry::default();
        registry.add_root(SkillRoot::new(root.clone(), SkillSource::Project));
        let target = SkillTarget {
            state: root.with_file_name(skill_state::FILE),
            lock: tmp.path().join("home").join("skills-state.lock"),
            root,
        };
        (tmp, registry, target)
    }

    #[test]
    fn a_valid_reply_is_read_even_when_fenced_and_a_malformed_one_is_refused() {
        let reply = "```json\n{\"memories\": [{\"text\": \"CI runs on Linux\", \"scope\": \"project\"}], \"skills\": []}\n```";
        let parsed = parse(reply).unwrap();
        assert_eq!(parsed.memories[0].text, "CI runs on Linux");
        assert!(parsed.skills.is_empty());
        assert!(parse("nothing to save").is_err());
        assert!(parse("{\"memories\": \"yes\"}").is_err());
    }

    #[test]
    fn secrets_are_masked_before_anything_is_saved() {
        let key = format!("sk-ant-{}", "a1B2c3D4".repeat(4));
        let text = clean(&format!("The key is {key}"));
        assert!(!text.contains(&key), "{text}");
    }

    #[test]
    fn a_skill_is_created_as_review_made_and_a_locked_one_is_not_patched() {
        let (_tmp, registry, target) = fixture();
        let done = apply_skills(&registry, &target, &[skill("create", "deploy-site")]);
        assert_eq!(done, ["created skill deploy-site"]);
        assert_eq!(
            SkillState::load(&target.state).entry("deploy-site").created_by,
            CreatedBy::Review
        );
        // Review-made and unpinned: it may be patched.
        assert_eq!(
            apply_skills(&registry, &target, &[skill("patch", "deploy-site")]).len(),
            1
        );
        let file = target.root.join("deploy-site").join("SKILL.md");
        assert!(std::fs::read_to_string(file).unwrap().contains("ship"));

        // A skill nobody recorded was written by the user, and is theirs.
        let own = target.root.join("mine");
        std::fs::create_dir_all(&own).unwrap();
        let text = skills::render_skill("mine", "Mine", "1. push").unwrap();
        std::fs::write(own.join("SKILL.md"), &text).unwrap();
        registry.refresh();
        assert!(apply_skills(&registry, &target, &[skill("patch", "mine")]).is_empty());
        assert_eq!(std::fs::read_to_string(own.join("SKILL.md")).unwrap(), text);
    }
}
