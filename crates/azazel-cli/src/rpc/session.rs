//! The session commands of RPC mode: reporting the session, moving between sessions and within
//! one, and writing it out.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::sync::Arc;

use azazel_agent::{AgentCmd, AgentHandle, UserInput};
use azazel_ai::providers::presets;
use azazel_ai::{Message, Role};
use azazel_core::session::{Entry, SessionSummary};
use azazel_core::{EntryKind, SessionStore, StartSource};
use azazel_protocol::{
    CommandOrigin, CommandRow, ExportFormat, Exported, Member, MessageRow, RewindWhat, SessionCopy,
    SessionRow, State, Todo, TreeRow, Usage,
};
use azazel_team::{Goals, MemberInfo, MemberState, Team};
use azazel_tools::{TodoStatus, TodoStore};
use serde_json::Value;

use super::{Session, data};
use crate::app::{App, Open};
use crate::export::{Format, default_file_name, render};
use crate::tui::{REWIND_NOTE, is_note};

/// Matching lines reported per session by `list_sessions` with a query.
const MATCHES_PER_SESSION: usize = 5;
/// How much of a message a tree row shows.
const ROW_TEXT_CHARS: usize = 200;

fn member(member: &MemberInfo) -> Member {
    Member {
        id: member.id.clone(),
        def: member.def.clone(),
        parent: member.parent.clone(),
        depth: member.depth,
        state: member.state.label().to_string(),
        elapsed_ms: member.elapsed.as_millis() as u64,
        tokens: member.tokens,
        cost_usd: member.cost_usd,
        activity: match &member.state {
            MemberState::Running { activity } => Some(activity.clone()),
            _ => None,
        },
    }
}

pub(crate) fn usage(usage: &azazel_ai::Usage) -> Usage {
    Usage {
        input: usage.input,
        output: usage.output,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
        reasoning: usage.reasoning,
        cost_usd: usage.cost_usd,
    }
}

fn session_row(summary: SessionSummary, matches: Vec<String>) -> SessionRow {
    SessionRow {
        path: summary.path.display().to_string(),
        id: summary.id,
        name: summary.name,
        created: summary.timestamp,
        updated: summary.updated,
        first_prompt: summary.first_prompt,
        messages: summary.messages as u64,
        prompts: summary.prompts as u64,
        pinned: summary.pinned,
        usage: usage(&summary.usage),
        matches,
    }
}

/// The name an entry's kind has in the session file.
/// The messages among `entries` (a branch, oldest first) as rows: all of them, or the last
/// `limit`, or the last `limit` before the entry `before`.
fn message_page(
    entries: &[&Entry],
    before: Option<&str>,
    limit: Option<u32>,
) -> Result<Vec<MessageRow>, String> {
    let mut rows: Vec<(&Entry, &Message)> = entries
        .iter()
        .filter_map(|&entry| match &entry.kind {
            EntryKind::Message { message } => Some((entry, message)),
            _ => None,
        })
        .collect();
    if let Some(before) = before {
        let at = rows
            .iter()
            .position(|(entry, _)| entry.id == before)
            .ok_or_else(|| format!("no message `{before}` on this branch"))?;
        rows.truncate(at);
    }
    if let Some(limit) = limit {
        let skip = rows.len().saturating_sub(limit as usize);
        rows.drain(..skip);
    }
    // Only the page is turned into JSON.
    Ok(rows
        .into_iter()
        .filter_map(|(entry, message)| {
            Some(MessageRow {
                entry_id: entry.id.clone(),
                timestamp: entry.timestamp.clone(),
                message: serde_json::to_value(message).ok()?,
            })
        })
        .collect())
}

fn kind_name(kind: &EntryKind) -> &'static str {
    match kind {
        EntryKind::Message { .. } => "message",
        EntryKind::ModelChange { .. } => "model_change",
        EntryKind::ModeChange { .. } => "mode_change",
        EntryKind::ContextEdit { .. } => "context_edit",
        EntryKind::Compaction { .. } => "compaction",
        EntryKind::Checkpoint { .. } => "checkpoint",
        EntryKind::CheckpointResult { .. } => "checkpoint_result",
        EntryKind::Agent { .. } => "agent",
        EntryKind::Goal { .. } => "goal",
        EntryKind::Label { .. } => "label",
        EntryKind::Custom { .. } => "custom",
        EntryKind::SessionInfo { .. } => "session_info",
        EntryKind::ThinkingChange { .. } => "thinking_change",
        EntryKind::AgentChange { .. } => "agent_change",
        EntryKind::ProfileChange { .. } => "profile_change",
        EntryKind::Pin { .. } => "pin",
        EntryKind::Archive { .. } => "archive",
        EntryKind::RunStarted { .. } => "run_started",
        EntryKind::RequestStarted { .. } => "request_started",
        EntryKind::ToolStarted { .. } => "tool_started",
        EntryKind::RunEnded { .. } => "run_ended",
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// The first line of `text` that says something, cut to a row's length.
fn row_text(text: &str) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    line.trim().chars().take(ROW_TEXT_CHARS).collect()
}

fn tree_row(entry: &Entry, current: &HashSet<String>, commits: &HashMap<String, String>) -> TreeRow {
    let (role, text, target_id) = match &entry.kind {
        EntryKind::Message { message } => (
            Some(role_name(message.role).to_string()),
            Some(row_text(&message.text())),
            None,
        ),
        EntryKind::Label { target_id, label } => (None, Some(label.clone()), Some(target_id.clone())),
        EntryKind::SessionInfo { name } => (None, Some(name.clone()), None),
        EntryKind::Checkpoint { turn_entry_id, .. } => (None, None, Some(turn_entry_id.clone())),
        _ => (None, None, None),
    };
    let resolved = matches!(&entry.kind, EntryKind::Checkpoint { commit, .. }
        if !commit.is_empty() || commits.get(&entry.id).is_some_and(|found| !found.is_empty()));
    TreeRow {
        current: current.contains(&entry.id),
        resolved,
        kind: kind_name(&entry.kind).to_string(),
        id: entry.id.clone(),
        parent_id: entry.parent_id.clone(),
        timestamp: entry.timestamp.clone(),
        role,
        text,
        target_id,
    }
}

/// The checkpoint a rewind goes back to: the entry itself when `entry_id` names a checkpoint,
/// else the checkpoint taken before the prompt it names. Returns the checkpoint's entry, its
/// commit, and the prompt that followed it.
fn rewind_point(branch: &[Entry], entry_id: &str) -> Result<(Entry, String, String), String> {
    let at = branch
        .iter()
        .position(|entry| entry.id == entry_id)
        .ok_or_else(|| format!("no entry `{entry_id}` on the current branch"))?;
    let is_prompt = |entry: &Entry| match &entry.kind {
        EntryKind::Message { message } => message.role == Role::User && !is_note(&message.text()),
        _ => false,
    };
    let checkpoint_at = match &branch[at].kind {
        EntryKind::Checkpoint { .. } => at,
        _ if is_prompt(&branch[at]) => branch[..at]
            .iter()
            .rposition(|entry| matches!(entry.kind, EntryKind::Checkpoint { .. }) || is_prompt(entry))
            .filter(|before| matches!(branch[*before].kind, EntryKind::Checkpoint { .. }))
            .ok_or("no checkpoint was taken before that prompt")?,
        _ => return Err(format!("`{entry_id}` is neither a checkpoint nor a prompt")),
    };
    let EntryKind::Checkpoint { commit, .. } = &branch[checkpoint_at].kind else {
        return Err(format!("`{entry_id}` is not a checkpoint"));
    };
    if commit.is_empty() {
        return Err("that checkpoint has no snapshot: it was not finished".to_string());
    }
    // A checkpoint taken by a rewind is not followed by a prompt of its own.
    let prompt = branch[checkpoint_at + 1..]
        .iter()
        .take_while(|entry| !matches!(entry.kind, EntryKind::Checkpoint { .. }))
        .find(|entry| is_prompt(entry))
        .and_then(|entry| match &entry.kind {
            EntryKind::Message { message } => Some(message.text()),
            _ => None,
        })
        .unwrap_or_default();
    Ok((branch[checkpoint_at].clone(), commit.clone(), prompt))
}

/// The members of `team`, the lead first.
pub(crate) fn roster_of(team: Option<&Team>) -> Vec<Member> {
    team.map(|team| team.list().iter().map(member).collect())
        .unwrap_or_default()
}

/// The lead's task list as clients see it: what `get_state` reports and the `todo` frame carries.
pub(crate) fn todo_of(services: &azazel_agent::Services, lead: &str) -> Vec<Todo> {
    services
        .get::<TodoStore>()
        .map(|store| store.get(lead))
        .unwrap_or_default()
        .into_iter()
        .map(|item| Todo {
            text: item.text,
            status: match item.status {
                TodoStatus::Pending => "pending",
                TodoStatus::InProgress => "in_progress",
                TodoStatus::Done => "done",
            }
            .to_string(),
        })
        .collect()
}

/// Where a session stands: what `get_state` answers. `busy` is the caller's: a prompt handed to
/// the lead is work before the lead's own status says so.
pub(crate) fn state_of(
    app: &App,
    lead: &AgentHandle,
    session: &SessionStore,
    team: Option<&Team>,
    busy: bool,
) -> State {
    let status = lead.status();
    let (services, router) = (&app.registry.services, &app.router);
    let clock = services
        .get::<azazel_core::cache::CacheLedger>()
        .filter(|_| !busy)
        .and_then(|ledger| ledger.clock(&session.id()));
    let (cache_left_secs, cache_ttl_secs) = match clock {
        Some(azazel_core::cache::CacheClock::Warm { left, ttl, .. }) => {
            (Some(left.as_secs()), Some(ttl.as_secs()))
        }
        Some(azazel_core::cache::CacheClock::Cold) => (Some(0), None),
        None => (None, None),
    };
    State {
        session_id: session.id(),
        session_file: session.path().display().to_string(),
        name: session.name(),
        cwd: app.paths.cwd.display().to_string(),
        mode: app.permissions.mode().to_string(),
        busy,
        turn: status.turn,
        model: status.model.map(|model| model.to_string()),
        via: status.via.map(|via| via.to_string()),
        virtual_models: app.virtual_models(),
        chain: status.chain.iter().map(ToString::to_string).collect(),
        thinking: status.thinking.to_string(),
        tier: app.router.tier().map(|tier| tier.as_str().to_string()),
        context_tokens: status.context_tokens,
        context_window: status.context_window,
        usage: usage(&status.usage),
        requests: status.requests,
        agents: roster_of(team),
        branch: azazel_core::prompt::git_branch(&app.paths.project_root),
        coordinator: app.coordinator.is_on(),
        agent: app.lead_agent.name(),
        primary_agents: app
            .lead_agent
            .primaries()
            .iter()
            .map(|def| azazel_protocol::PrimaryAgent {
                name: def.name.clone(),
                description: def.description.clone(),
                color: def.color.clone(),
            })
            .collect(),
        goal: services
            .get::<Goals>()
            .and_then(|goals| goals.current())
            .filter(|goal| goal.status.is_open())
            .map(|goal| format!("goal {}, attempt {}", goal.status.label(), goal.iteration + 1)),
        todo: todo_of(services, &lead.id),
        roles: router
            .roles()
            .keys()
            .filter_map(|role| {
                let first = router.resolve(&[azazel_ai::ModelSpec::Role(role.clone())]);
                Some((role.clone(), first.first()?.to_string()))
            })
            .collect(),
        profile: services
            .get::<crate::profiles::Book>()
            .and_then(|book| book.current(session)),
        profiles: services
            .get::<crate::profiles::Book>()
            .map(|book| book.infos())
            .unwrap_or_default(),
        // A run that is being gone on with has no end in the file yet either.
        interrupted: (!busy)
            .then(|| session.interrupted_run(None))
            .flatten()
            .map(|run| run.describe()),
        // What the terminal shows now, when this process has one; else the setting.
        show_thinking: services
            .get::<crate::settings::ShownThinking>()
            .map_or(app.config.tui.show_thinking, |shown| {
                shown.0.load(std::sync::atomic::Ordering::Relaxed)
            }),
        cache_left_secs,
        cache_ttl_secs,
        checked: services
            .get::<azazel_tools::guards::Verification>()
            .and_then(|verified| verified.state()),
    }
}

/// `get_messages`: a page of the branch of `session` that ends at `leaf` (the current one by
/// default).
pub(crate) fn messages_of(
    session: &SessionStore,
    leaf: Option<&str>,
    before: Option<&str>,
    limit: Option<u32>,
) -> Result<Value, String> {
    if let Some(leaf) = leaf
        && session.entry(leaf).is_none()
    {
        return Err(format!("no entry `{leaf}` in this session"));
    }
    data(session.with_branch_at(leaf, |branch| message_page(branch, before, limit))?)
}

/// `get_agent_messages`: a page of the transcript of sub-agent `agent`.
pub(crate) fn agent_messages_of(
    team: Option<&Team>,
    agent: &str,
    before: Option<&str>,
    limit: Option<u32>,
) -> Result<Value, String> {
    let team = team.ok_or("there are no sub-agents in this session")?;
    let path = team
        .transcript_path(agent)
        .ok_or_else(|| format!("no agent `{agent}` in this session"))?;
    // An agent that has not written anything yet has no transcript file.
    let entries = if path.exists() {
        SessionStore::branch_of(&path)
            .map_err(|e| format!("could not read the transcript of `{agent}`: {e}"))?
    } else {
        Vec::new()
    };
    data(message_page(&entries.iter().collect::<Vec<_>>(), before, limit)?)
}

/// Most bytes of a tool's output one `get_tool_output` answers with.
const TOOL_OUTPUT_PAGE: usize = 256 * 1024;

/// The text of the result of tool call `call_id`: the newest one of the lead's session, or of
/// sub-agent `agent`'s transcript. With `redact` its secrets are hidden here, in the whole text,
/// so that no range can start or end inside one.
fn tool_text(
    session: &SessionStore,
    team: Option<&Team>,
    call_id: &str,
    agent: Option<&str>,
    redact: bool,
) -> Result<String, String> {
    fn result_of(entry: &Entry, call_id: &str) -> Option<String> {
        let EntryKind::Message { message } = &entry.kind else {
            return None;
        };
        message.content.iter().find_map(|block| match block {
            azazel_ai::Block::ToolResult {
                call_id: id, content, ..
            } if id == call_id => Some(
                content
                    .iter()
                    .filter_map(|b| match b {
                        azazel_ai::Block::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    ),
            ),
            _ => None,
        })
    }
    let text = match agent {
        None => session.with_entries(|entries| entries.iter().rev().find_map(|e| result_of(e, call_id))),
        Some(agent) => {
            let path = team
                .and_then(|t| t.transcript_path(agent))
                .ok_or_else(|| format!("no agent `{agent}` in this session"))?;
            let entries = if path.exists() {
                SessionStore::branch_of(&path)
                    .map_err(|e| format!("could not read the transcript of `{agent}`: {e}"))?
            } else {
                Vec::new()
            };
            entries.iter().rev().find_map(|e| result_of(e, call_id))
        }
    }
    .ok_or_else(|| format!("no output for call `{call_id}` in this session"))?;
    Ok(if redact {
        azazel_tui::text::redact(&text).into_owned()
    } else {
        text
    })
}

/// `get_tool_output`: a range of the text the tool call `call_id` returned, as the session stored
/// it (hidden secrets included when `redact`). Reads the session, so run it off the command loop.
pub(crate) fn tool_output_of(
    session: &SessionStore,
    team: Option<&Team>,
    call_id: &str,
    agent: Option<&str>,
    redact: bool,
    offset: Option<u64>,
    len: Option<u64>,
) -> Result<Value, String> {
    let text = tool_text(session, team, call_id, agent, redact)?;
    let size = text.len();
    let mut start = (offset.unwrap_or(0) as usize).min(size);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let mut end = start
        .saturating_add((len.unwrap_or(TOOL_OUTPUT_PAGE as u64) as usize).clamp(1, TOOL_OUTPUT_PAGE))
        .min(size);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    // A range shorter than the character at `start` still has to move on.
    if end == start && start < size {
        end = start + 1;
        while !text.is_char_boundary(end) {
            end += 1;
        }
    }
    data(azazel_protocol::ToolOutputRange {
        call_id: call_id.to_string(),
        size: size as u64,
        offset: start as u64,
        len: (end - start) as u64,
        text: text[start..end].to_string(),
    })
}

/// The rows of the tree of `session`.
pub(crate) fn tree_of(session: &SessionStore) -> Vec<TreeRow> {
    let mut current: HashSet<String> =
        session.with_branch(|branch| branch.iter().map(|entry| entry.id.clone()).collect());
    let commits = session.checkpoint_commits();
    session.with_entries(|entries| {
        // What a run noted hangs from the branch rather than being on it.
        for entry in entries {
            if entry.kind.is_journal()
                && entry
                    .parent_id
                    .as_ref()
                    .is_some_and(|parent| current.contains(parent))
            {
                current.insert(entry.id.clone());
            }
        }
        entries
            .iter()
            .map(|entry| tree_row(entry, &current, &commits))
            .collect()
    })
}

/// Where the command `name` that `run_command` runs comes from. The same resolution as the
/// command itself: a report first, then a skill, then the registry, whose first registration of
/// a name wins and whose dynamic sources come after the registered commands.
pub(crate) fn origin_of(app: &App, name: &str) -> Option<CommandOrigin> {
    let name = name.trim_start_matches('/');
    if crate::reports::REPORTS.iter().any(|(report, _)| *report == name) {
        return Some(CommandOrigin::Builtin);
    }
    if name.starts_with("skill:") {
        return Some(CommandOrigin::Skill);
    }
    let provider = app.registry.command_provider(name)?;
    Some(match (provider.dynamic, provider.owner.as_str()) {
        (true, "mcp") => CommandOrigin::Mcp,
        (true, _) => CommandOrigin::Script,
        (false, azazel_core::commands::OWNER) => CommandOrigin::Custom,
        (false, _) => CommandOrigin::Builtin,
    })
}

/// What `run_command` takes: the commands of extensions, the reports, and the skills.
pub(crate) fn commands_of(app: &App) -> Vec<CommandRow> {
    let mut rows: Vec<CommandRow> = crate::reports::REPORTS
        .iter()
        .map(|(name, description)| CommandRow {
            name: name.to_string(),
            description: description.to_string(),
            source: CommandOrigin::Builtin,
        })
        .collect();
    for command in app.registry.commands() {
        if rows.iter().any(|row| row.name == command.name) {
            continue;
        }
        rows.push(CommandRow {
            description: match &command.argument_hint {
                Some(hint) => format!("{} {hint}", command.description),
                None => command.description,
            },
            source: origin_of(app, &command.name).unwrap_or(CommandOrigin::Script),
            name: command.name,
        });
    }
    for skill in app.registry.skills.list() {
        if skill.user_invocable {
            rows.push(CommandRow {
                name: format!("skill:{}", skill.name),
                description: skill.description,
                source: CommandOrigin::Skill,
            });
        }
    }
    rows
}

impl Session {
    pub(super) fn roster(&self) -> Vec<Member> {
        roster_of(self.team.as_deref())
    }

    pub(super) fn state(&self) -> State {
        state_of(
            &self.app,
            &self.active.lead,
            &self.active.session,
            self.team.as_deref(),
            self.busy(),
        )
    }

    /// The open session as its file holds it.
    pub(super) fn session_copy(&self) -> Result<Value, String> {
        let session = &self.active.session;
        data(SessionCopy {
            path: session.path().display().to_string(),
            header: serde_json::to_value(session.header()).map_err(|e| e.to_string())?,
            entries: session
                .with_entries(|entries| entries.iter().map(serde_json::to_value).collect::<Result<_, _>>())
                .map_err(|e| e.to_string())?,
            leaf: session.leaf(),
        })
    }

    /// What `run_command` takes: the commands of extensions, the reports, and the skills.
    pub(super) fn commands(&self) -> Vec<CommandRow> {
        commands_of(&self.app)
    }

    /// Replaces the open session with another one, keeping the model selection. When the other
    /// one cannot be opened the session that was open is opened again.
    async fn swap(&mut self, how: Open, source: StartSource) -> Result<(), String> {
        // What the lead said last goes out before it is left behind.
        while let Ok(event) = self.events.try_recv() {
            self.on_event(event);
        }
        let status = self.active.lead.status();
        for note in self.app.close(&self.active).await {
            let _ = writeln!(std::io::stderr(), "azazel: {note}");
        }
        self.working = false;
        self.restore_chain = None;
        let (opened, problem) = match self
            .app
            .open(how, status.chain.clone(), status.thinking_set)
            .await
        {
            Ok(active) => (Ok(active), None),
            Err(e) => {
                let previous = Open::Store(self.active.session.clone());
                (
                    self.app.open(previous, status.chain, status.thinking_set).await,
                    Some(format!("could not open the session: {e:#}")),
                )
            }
        };
        match opened {
            Ok(active) => {
                self.events = active.lead.subscribe();
                if let Some(notice) = &active.notice {
                    active.lead.notice(notice.clone());
                }
                let left = std::mem::replace(&mut self.active, active);
                self.app.leave(&left.session, false);
            }
            Err(e) => {
                return Err(format!(
                    "{}; the session that was open could not be opened again either: {e:#}",
                    problem.unwrap_or_default()
                ));
            }
        }
        match problem {
            Some(problem) => Err(problem),
            None => {
                self.app.start(source).await;
                Ok(())
            }
        }
    }

    pub(super) async fn new_session(&mut self, name: Option<String>) -> Result<Value, String> {
        self.idle_to("start a new session")?;
        self.swap(Open::New, StartSource::Clear).await?;
        if let Some(name) = name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
            self.active.session.append(EntryKind::SessionInfo {
                name: name.to_string(),
            });
        }
        data(self.state())
    }

    pub(super) async fn resume_session(
        &mut self,
        session_id: Option<String>,
        path: Option<String>,
    ) -> Result<Value, String> {
        let wanted = path
            .or(session_id)
            .ok_or("`session_id` or `path` must name the session to resume")?;
        let file = self.app.find_session(&wanted).map_err(|e| format!("{e:#}"))?;
        self.idle_to("resume another session")?;
        self.swap(Open::File(file), StartSource::Resume).await?;
        data(self.state())
    }

    pub(super) async fn fork_session(&mut self, entry_id: Option<String>) -> Result<Value, String> {
        self.idle_to("fork the session")?;
        // The copy takes the prompt's checkpoint with its commit, not a placeholder.
        self.active.checkpoints.settled().await;
        let session = &self.active.session;
        if let Some(id) = &entry_id
            && session.entry(id).is_none()
        {
            return Err(format!("no entry `{id}` in this session"));
        }
        let fork = session
            .fork(&self.app.paths.sessions_dir(), entry_id.as_deref())
            .map_err(|e| format!("could not fork the session: {e}"))?;
        self.swap(Open::Store(Arc::new(fork)), StartSource::Resume)
            .await?;
        data(self.state())
    }

    /// Opens the session that continues `from` with `brief` as its first message.
    pub(super) async fn continue_from(
        &mut self,
        from: &str,
        brief: &str,
    ) -> Result<azazel_protocol::Handoff, String> {
        if self.active.session.id() != from {
            return Err("the session changed meanwhile; nothing was handed off".to_string());
        }
        self.idle_to("hand the work off")?;
        let file = crate::handoff::create_continuation(
            &self.app.paths.sessions_dir(),
            &self.app.paths.cwd,
            &self.active.session,
            brief,
        )
        .map_err(|e| format!("could not start the new session: {e}"))?;
        self.swap(Open::File(file), StartSource::Resume).await?;
        Ok(azazel_protocol::Handoff {
            session_id: self.active.session.id(),
            from: from.to_string(),
        })
    }

    pub(super) fn list_sessions(&self, query: Option<&str>) -> Result<Value, String> {
        let dir = self.app.paths.sessions_dir();
        let rows: Vec<SessionRow> = match query.map(str::trim).filter(|query| !query.is_empty()) {
            Some(query) => SessionStore::search(&dir, query, MATCHES_PER_SESSION)
                .into_iter()
                .map(|(summary, matches)| session_row(summary, matches))
                .collect(),
            None => SessionStore::list(&dir)
                .into_iter()
                .map(|summary| session_row(summary, Vec::new()))
                .collect(),
        };
        data(rows)
    }

    pub(super) fn messages(
        &self,
        leaf: Option<&str>,
        before: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Value, String> {
        messages_of(&self.active.session, leaf, before, limit)
    }

    /// The transcript of sub-agent `agent`, a page of it like [`Self::messages`].
    pub(super) fn agent_messages(
        &self,
        agent: &str,
        before: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Value, String> {
        agent_messages_of(self.team.as_deref(), agent, before, limit)
    }

    pub(super) fn tree(&self) -> Vec<TreeRow> {
        tree_of(&self.active.session)
    }

    /// Moves the session to another entry of its tree, or with `before` to the entry before
    /// it, and restarts the lead from there.
    pub(super) async fn set_leaf(&mut self, entry_id: &str, before: bool) -> Result<Value, String> {
        self.idle_to("move within the session")?;
        let session = self.active.session.clone();
        let entry = session
            .entry(entry_id)
            .ok_or_else(|| format!("no entry `{entry_id}` in this session"))?;
        let left = session.leaf();
        let target = if before { entry.parent_id } else { Some(entry.id) };
        if !session.set_leaf(target.as_deref()) {
            return Err(format!("no entry `{entry_id}` in this session"));
        }
        self.swap(Open::Store(session), StartSource::Resume).await?;
        // What happened on the branch that was left is written up for the agent.
        crate::branch::summarise_left(&self.app, &self.active, left.as_deref());
        data(self.state())
    }

    /// Goes back to before the last prompt and sends it again. The earlier attempt stays in the
    /// file as a branch.
    pub(super) async fn retry(&mut self) -> Result<Value, String> {
        self.idle_to("send the last prompt again")?;
        let session = self.active.session.clone();
        let again = crate::retry::last_prompt(&session, &self.app.paths.cwd)
            .ok_or("there is no prompt to send again")?;
        session.set_leaf(again.parent.as_deref());
        self.swap(Open::Store(session), StartSource::Resume).await?;
        self.submit(again.text, again.images).await?;
        Ok(Value::Null)
    }

    /// Goes back to a checkpoint: the files, the conversation, or both.
    pub(super) async fn rewind(&mut self, entry_id: &str, what: RewindWhat) -> Result<Value, String> {
        self.idle_to("rewind")?;
        // The prompt's snapshot fills in its checkpoint's commit; wait for it.
        self.active.checkpoints.settled().await;
        let session = self.active.session.clone();
        let (checkpoint, commit, prompt) =
            rewind_point(&session.resolve_checkpoints(session.branch(None)), entry_id)?;
        let (code, conversation) = match what {
            RewindWhat::Code => (true, false),
            RewindWhat::Conversation => (false, true),
            RewindWhat::Both => (true, true),
        };
        let undo = if code {
            let before = self.active.checkpoints.restore(&commit).await;
            Some(before.map_err(|e| format!("could not restore the files: {e}"))?)
        } else {
            None
        };
        if conversation {
            session.set_leaf(checkpoint.parent_id.as_deref());
        }
        // The files as they were just now stay reachable, so the rewind can itself be rewound.
        if let Some(commit) = undo {
            let turn_entry_id = session.leaf().unwrap_or_default();
            session.append(EntryKind::Checkpoint {
                turn_entry_id,
                commit,
            });
        }
        if conversation {
            self.swap(Open::Store(session), StartSource::Resume).await?;
        } else {
            let target = match row_text(&prompt) {
                first if first.is_empty() => "before my previous rewind".to_string(),
                first => format!("before this prompt: {first}"),
            };
            let note = format!(
                "{REWIND_NOTE} to how they were {target}\nFiles you read or changed since then may differ \
                 now; read them again before editing."
            );
            self.active.lead.send(AgentCmd::Append(UserInput::text(note)));
        }
        Ok(Value::Null)
    }

    pub(super) fn export(&self, format: Option<ExportFormat>, path: Option<&str>) -> Result<Value, String> {
        let session = &self.active.session;
        let given = format.map(|format| match format {
            ExportFormat::Markdown => Format::Markdown,
            ExportFormat::Html => Format::Html,
            ExportFormat::Jsonl => Format::Jsonl,
        });
        let cwd = &self.app.paths.cwd;
        let (file, format) = match path {
            Some(path) => {
                let file = cwd.join(path);
                let format = given
                    .or_else(|| Format::from_path(&file))
                    .unwrap_or(Format::Markdown);
                (file, format)
            }
            None => {
                let format = given.unwrap_or(Format::Markdown);
                (cwd.join(default_file_name(session, format)), format)
            }
        };
        std::fs::write(&file, render(session, format, self.app.config.tui.redact))
            .map_err(|e| format!("could not write {}: {e}", file.display()))?;
        data(Exported {
            path: file.display().to_string(),
        })
    }

    /// Where role changes over RPC land: this session, whose lead follows `default`.
    pub(super) fn roles_place(&self) -> crate::roles::Place<'_> {
        crate::roles::Place::of(&self.app, Some((&self.active.lead, Some(&*self.active.session))))
    }

    /// `set_profile`: moves the session to the profile with the one switch function, tells the
    /// client with a `profile_changed` frame, and answers with the state.
    pub(super) fn set_profile(&self, name: &str) -> Result<Value, String> {
        let book = self
            .app
            .registry
            .services
            .get::<crate::profiles::Book>()
            .ok_or("this session has no profiles")?;
        let from = book.current(&self.active.session);
        book.switch(
            name,
            &self.app.router,
            Some((&self.active.lead, Some(&*self.active.session))),
            self.app.registry.services.get::<azazel_team::Team>().as_deref(),
            crate::profiles::Reason::User,
        )?;
        self.profile_changed(name, from);
        data(self.state())
    }

    /// Sends the `profile_changed` frame of a switch the user asked for.
    pub(super) fn profile_changed(&self, to: &str, from: Option<String>) {
        self.out.line(&azazel_protocol::Frame::ProfileChanged {
            from,
            to: to.to_string(),
            reason: crate::profiles::Reason::User.as_str().to_string(),
            until: None,
            limit: None,
        });
    }

    /// The models of the providers there is a credential for, or with `all` of every one.
    pub(super) fn models(&self, all: bool) -> Result<Value, String> {
        let providers = presets::resolve(&self.app.config.providers)?;
        data(crate::models::rows(
            &self.app.router,
            &self.listed,
            &providers,
            &self.app.credentials,
            self.app.provider.as_deref(),
            all,
        ))
    }

    pub(super) fn providers(&self) -> Result<Value, String> {
        let providers = presets::resolve(&self.app.config.providers)?;
        data(crate::models::provider_rows(
            &self.app.router,
            &self.listed,
            &providers,
            &self.app.credentials,
            self.app.provider.as_deref(),
        ))
    }

    /// `refresh_models`: what `provider` serves now, as rows of `list_models`.
    pub(super) async fn refresh_models(&self, provider: &str) -> Result<Value, String> {
        let providers = presets::resolve(&self.app.config.providers)?;
        let cache = self.app.paths.models_cache();
        let models = crate::models::refresh(&self.app.router, &self.listed, &cache, provider).await?;
        let (usable, login) = crate::models::standing(
            &self.app.router,
            &self.listed,
            provider,
            &providers,
            &self.app.credentials,
        );
        data(
            models
                .iter()
                .map(|model| crate::models::model_row(model, usable, login))
                .collect::<Vec<_>>(),
        )
    }
}

/// The messages of the saved sessions in `dir` that contain the words of `query`.
pub(super) fn search_sessions(
    dir: &std::path::Path,
    query: &str,
    limit: Option<u32>,
    folder: Option<&str>,
) -> Result<Value, String> {
    let limit = limit.unwrap_or(50).clamp(1, 200) as usize;
    let hits: Vec<azazel_protocol::SessionHit> =
        SessionStore::search_messages(dir, query, limit, folder.map(std::path::Path::new))
            .into_iter()
            .map(|hit| azazel_protocol::SessionHit {
                session_id: hit.summary.id,
                path: hit.summary.path.display().to_string(),
                name: hit.summary.name,
                cwd: hit.summary.cwd,
                entry_id: hit.entry_id,
                role: hit.role.to_string(),
                snippet: hit.snippet,
                start: hit.start,
                end: hit.end,
                updated: hit.summary.updated,
            })
            .collect();
    data(hits)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use azazel_ai::Message;

    use super::*;

    fn entry(id: &str, kind: EntryKind) -> Entry {
        Entry {
            id: id.to_string(),
            parent_id: None,
            timestamp: String::new(),
            kind,
        }
    }

    fn checkpoint(id: &str, commit: &str) -> Entry {
        entry(
            id,
            EntryKind::Checkpoint {
                turn_entry_id: String::new(),
                commit: commit.to_string(),
            },
        )
    }

    fn prompt(id: &str, text: &str) -> Entry {
        entry(
            id,
            EntryKind::Message {
                message: Message::user(text),
            },
        )
    }

    #[test]
    fn a_rewind_is_named_by_its_checkpoint_or_by_the_prompt_after_it() {
        let branch = [
            prompt("p0", "before checkpoints were on"),
            checkpoint("k1", "aaa"),
            prompt("p1", "first"),
            checkpoint("k2", "bbb"),
            prompt("p2", "second"),
            // Taken by a rewind: no prompt follows it.
            checkpoint("k3", "ccc"),
        ];
        let point =
            |id: &str| rewind_point(&branch, id).map(|(entry, commit, prompt)| (entry.id, commit, prompt));
        assert_eq!(point("k2"), Ok(("k2".into(), "bbb".into(), "second".into())));
        assert_eq!(point("p2"), Ok(("k2".into(), "bbb".into(), "second".into())));
        assert_eq!(point("p1"), Ok(("k1".into(), "aaa".into(), "first".into())));
        assert_eq!(point("k3"), Ok(("k3".into(), "ccc".into(), String::new())));
        assert_eq!(
            point("p0"),
            Err("no checkpoint was taken before that prompt".to_string())
        );
        assert_eq!(
            point("nope"),
            Err("no entry `nope` on the current branch".to_string())
        );
    }

    #[test]
    fn a_tool_output_is_read_in_ranges_that_end_on_characters() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let text = "é".repeat(10);
        store.append(EntryKind::Message {
            message: Message {
                role: azazel_ai::Role::Tool,
                content: vec![azazel_ai::Block::tool_result("c1", text.clone(), false)],
                meta: None,
            },
        });
        let first = tool_output_of(&store, None, "c1", None, false, None, Some(5)).unwrap();
        assert_eq!(first["size"], 20);
        assert_eq!(first["len"], 4);
        assert_eq!(first["text"], "éé");
        let rest = tool_output_of(&store, None, "c1", None, false, Some(4), Some(1000)).unwrap();
        assert_eq!(rest["text"], "é".repeat(8));
        assert_eq!(
            tool_output_of(&store, None, "c1", None, false, Some(99), None).unwrap()["len"],
            0
        );
        assert!(
            tool_output_of(&store, None, "nope", None, false, None, None)
                .unwrap_err()
                .contains("no output")
        );
    }

    #[test]
    fn a_redacted_tool_output_is_hidden_before_it_is_cut_into_ranges() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        // The key straddles the 256 KiB page boundary.
        let text = format!("{} {key} tail", "a".repeat(TOOL_OUTPUT_PAGE - 10));
        store.append(EntryKind::Message {
            message: Message {
                role: azazel_ai::Role::Tool,
                content: vec![azazel_ai::Block::tool_result("c1", text, false)],
                meta: None,
            },
        });
        let mut all = String::new();
        let mut at = 0;
        loop {
            let r = tool_output_of(&store, None, "c1", None, true, Some(at), None).unwrap();
            all.push_str(r["text"].as_str().unwrap());
            at = r["offset"].as_u64().unwrap() + r["len"].as_u64().unwrap();
            if at >= r["size"].as_u64().unwrap() {
                break;
            }
        }
        assert!(
            all.contains("[redacted:") && !all.contains("sk-ant-"),
            "{}",
            &all[all.len() - 80..]
        );
        // A range that starts inside the key sees only the hidden text.
        let from = TOOL_OUTPUT_PAGE as u64 - 5;
        let r = tool_output_of(&store, None, "c1", None, true, Some(from), Some(8)).unwrap();
        assert!(!r["text"].as_str().unwrap().contains("ant-"));
        // Without redaction the stored text is served as it is.
        let raw = tool_output_of(
            &store,
            None,
            "c1",
            None,
            false,
            Some(TOOL_OUTPUT_PAGE as u64 - 30),
            Some(1 << 20),
        )
        .unwrap();
        assert!(raw["text"].as_str().unwrap().contains(key));
    }

    #[test]
    fn a_range_shorter_than_a_character_still_moves_on() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        store.append(EntryKind::Message {
            message: Message {
                role: azazel_ai::Role::Tool,
                content: vec![azazel_ai::Block::tool_result("c1", "éé".to_string(), false)],
                meta: None,
            },
        });
        let r = tool_output_of(&store, None, "c1", None, false, Some(0), Some(1)).unwrap();
        assert_eq!(r["len"], 2);
    }
}
