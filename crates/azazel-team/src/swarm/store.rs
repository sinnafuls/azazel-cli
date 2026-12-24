//! The swarm of the open session: the run behind a lock, written to the transcript as it changes
//! and read back from it, and the rules for what workers tell each other.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use azazel_agent::AgentInfo;
use azazel_core::{EntryKind, PermissionState, SessionStore};
use serde::{Deserialize, Serialize};

use super::board::{Note, NoteKind};
use super::plan::Plan;
use super::state::{PartEvent, PartState, Run, RunEvent, RunState};

/// The session entry that records what happens to a swarm.
pub const SWARM_ENTRY: &str = "swarm";
/// Messages one worker may send while it builds its part.
pub const MAX_MESSAGES: u32 = 20;
/// Longest message or note.
pub const MAX_MESSAGE_CHARS: usize = 4000;

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Record {
    Plan {
        run: String,
        plan: Plan,
    },
    Run {
        state: RunState,
    },
    Part {
        id: String,
        state: PartState,
        attempt: u32,
        agent: Option<String>,
    },
    Note {
        note: Note,
    },
    /// A worker sent a message; `held` is one kept for a part that has no agent yet.
    Message {
        part: String,
        agent: String,
        held: Option<(String, String)>,
    },
}

/// Where a message of a worker goes.
pub(crate) enum Route {
    Lead,
    /// The agent that builds `part`.
    Agent {
        part: String,
        agent: String,
    },
    /// The part has no agent yet: the message is kept for its first prompt.
    Held {
        part: String,
    },
    /// Nobody will work on the part any more: the message goes on the board.
    Board {
        part: String,
    },
}

#[derive(Default)]
struct State {
    run: Option<Run>,
    session: Option<Arc<SessionStore>>,
}

impl State {
    fn record(&self, record: &Record) {
        let Some(session) = &self.session else {
            return;
        };
        match serde_json::to_value(record) {
            Ok(data) => {
                session.append(EntryKind::Custom {
                    custom_type: SWARM_ENTRY.to_string(),
                    data,
                });
            }
            Err(e) => tracing::warn!("could not record the swarm: {e}"),
        }
    }

    fn record_part(&self, id: &str) {
        if let Some(part) = self.run.as_ref().and_then(|run| run.part(id)) {
            self.record(&Record::Part {
                id: part.id.clone(),
                state: part.state.clone(),
                attempt: part.attempt,
                agent: part.agent.clone(),
            });
        }
    }

    /// The run that is not over.
    fn live(&mut self) -> Result<&mut Run, String> {
        self.run
            .as_mut()
            .filter(|run| !run.state.is_over())
            .ok_or_else(|| "there is no swarm".to_string())
    }

    fn add_note(
        &mut self,
        author: &str,
        kind: NoteKind,
        part: Option<String>,
        text: String,
    ) -> Result<u64, String> {
        let run = self.live()?;
        let note = Note {
            seq: run.notes.last().map_or(1, |note| note.seq + 1),
            author: author.to_string(),
            kind,
            part,
            text,
        };
        let seq = note.seq;
        run.notes.push(note.clone());
        self.record(&Record::Note { note });
        Ok(seq)
    }
}

/// The part agent `agent` builds in the current run, if it is one of its workers.
fn part_of(run: &Run, agent: &AgentInfo) -> Option<String> {
    if agent.depth == 0 || run.state.is_over() {
        return None;
    }
    run.parts
        .iter()
        .find(|part| part.agent.as_deref() == Some(agent.id.as_str()))
        .map(|part| part.id.clone())
}

/// The run a session's entries describe; the last plan counts.
fn replay(records: impl Iterator<Item = Record>) -> Option<Run> {
    let mut run: Option<Run> = None;
    for record in records {
        if let Record::Plan { run: id, plan } = record {
            run = Some(Run::new(id, plan));
            continue;
        }
        let Some(run) = &mut run else {
            continue;
        };
        match record {
            Record::Plan { .. } => {}
            Record::Run { state } => run.state = state,
            Record::Part {
                id,
                state,
                attempt,
                agent,
            } => {
                if let Some(part) = run.parts.iter_mut().find(|part| part.id == id) {
                    if agent.is_some() {
                        part.held.clear();
                    }
                    part.state = state;
                    part.attempt = attempt;
                    part.agent = agent;
                }
            }
            Record::Note { note } => run.notes.push(note),
            Record::Message { part, agent, held } => {
                count(run, &part, &agent);
                if let Some((to, text)) = held
                    && let Some(to) = run.parts.iter_mut().find(|part| part.id == to)
                {
                    to.held.push(text);
                }
            }
        }
    }
    run
}

fn sent(run: &Run, part: &str, agent: &str) -> u32 {
    run.sent
        .iter()
        .find(|(p, a, _)| p == part && a == agent)
        .map_or(0, |(.., n)| *n)
}

fn count(run: &mut Run, part: &str, agent: &str) {
    match run.sent.iter_mut().find(|(p, a, _)| p == part && a == agent) {
        Some((.., n)) => *n += 1,
        None => run.sent.push((part.to_string(), agent.to_string(), 1)),
    }
}

/// The swarm of a session, one at a time. The team holds it.
#[derive(Default)]
pub struct Swarm {
    state: Mutex<State>,
}

impl Swarm {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Binds the swarm to an opened session. A run the transcript shows as unfinished comes back
    /// paused.
    pub(crate) fn attach(&self, session: Arc<SessionStore>) {
        let records = session
            .branch(None)
            .into_iter()
            .filter_map(|entry| match entry.kind {
                EntryKind::Custom { custom_type, data } if custom_type == SWARM_ENTRY => {
                    serde_json::from_value(data).ok()
                }
                _ => None,
            });
        let mut run = replay(records);
        if let Some(run) = &mut run {
            run.reopened();
        }
        *self.state() = State {
            run,
            session: Some(session),
        };
    }

    pub(crate) fn detach(&self) {
        *self.state() = State::default();
    }

    /// Makes `plan` the session's swarm, waiting for approval. Returns its id.
    pub(crate) fn create(
        &self,
        plan: Plan,
        project_root: &Path,
        permissions: &PermissionState,
    ) -> Result<String, String> {
        plan.validate(project_root, permissions)?;
        let mut state = self.state();
        if state.live().is_ok() {
            return Err("this session has a swarm already: stop it first".to_string());
        }
        let number = state.session.as_ref().map_or(0, |session| {
            session.with_entries(|entries| {
                entries
                    .iter()
                    .filter(|entry| {
                        matches!(&entry.kind, EntryKind::Custom { custom_type, data }
                            if custom_type == SWARM_ENTRY && data["event"] == "plan")
                    })
                    .count()
            })
        });
        let id = format!("swarm-{}", number + 1);
        state.record(&Record::Plan {
            run: id.clone(),
            plan: plan.clone(),
        });
        state.run = Some(Run::new(id.clone(), plan));
        Ok(id)
    }

    /// The session's run as it is now, also once it is over.
    pub fn run(&self) -> Option<Run> {
        self.state().run.clone()
    }

    /// Whether there is a swarm that is not over.
    pub fn is_live(&self) -> bool {
        self.state().live().is_ok()
    }

    /// Moves the run and records it.
    pub fn apply(&self, event: RunEvent) -> Result<RunState, String> {
        let mut state = self.state();
        let run = state.live()?;
        let next = run.apply(event)?.clone();
        let stopped: Vec<String> = if next == RunState::Stopped {
            run.parts.iter().map(|part| part.id.clone()).collect()
        } else {
            Vec::new()
        };
        for id in stopped {
            state.record_part(&id);
        }
        state.record(&Record::Run { state: next.clone() });
        Ok(next)
    }

    /// Moves a part for its attempt `attempt` and records it.
    pub fn apply_part(&self, id: &str, attempt: u32, event: PartEvent) -> Result<PartState, String> {
        let mut state = self.state();
        let next = state.live()?.apply_part(id, attempt, event)?.state.clone();
        state.record_part(id);
        Ok(next)
    }

    /// Makes `agent` the worker of attempt `attempt` of part `part`, which must be queued or
    /// working. Returns the messages held for it, which belong in its first prompt.
    pub fn bind(&self, part: &str, attempt: u32, agent: &str) -> Result<Vec<String>, String> {
        let mut state = self.state();
        let run = state.live()?;
        if run
            .parts
            .iter()
            .any(|p| p.id != part && p.agent.as_deref() == Some(agent))
        {
            return Err(format!("agent `{agent}` builds another part"));
        }
        let status = run
            .parts
            .iter_mut()
            .find(|p| p.id == part)
            .ok_or_else(|| format!("the swarm has no part `{part}`"))?;
        if status.attempt != attempt {
            return Err(format!(
                "part `{part}` is on attempt {}, not {attempt}",
                status.attempt
            ));
        }
        if !matches!(status.state, PartState::Queued | PartState::Working) {
            return Err(format!("part `{part}` is {}", status.state.label()));
        }
        status.agent = Some(agent.to_string());
        let held = std::mem::take(&mut status.held);
        state.record_part(part);
        Ok(held)
    }

    /// The part `agent` builds, when it is a worker of a swarm that is not over.
    pub fn worker_part(&self, agent: &AgentInfo) -> Option<String> {
        part_of(self.state().run.as_ref()?, agent)
    }

    /// Whether `agent` is the lead or a worker of a swarm that is not over.
    pub(crate) fn takes_part(&self, agent: &AgentInfo) -> bool {
        self.state()
            .run
            .as_ref()
            .is_some_and(|run| !run.state.is_over() && (agent.depth == 0 || part_of(run, agent).is_some()))
    }

    /// Adds a note by `author`, the lead or a worker.
    pub fn post(
        &self,
        author: &AgentInfo,
        kind: NoteKind,
        part: Option<String>,
        text: &str,
    ) -> Result<u64, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("the note is empty".to_string());
        }
        if text.chars().count() > MAX_MESSAGE_CHARS {
            return Err(format!("a note holds at most {MAX_MESSAGE_CHARS} characters"));
        }
        let mut state = self.state();
        let run = state.live()?;
        let own = part_of(run, author);
        if author.depth > 0 {
            if own.is_none() {
                return Err("only the lead and the workers of the swarm post notes".to_string());
            }
            if matches!(kind, NoteKind::Decision | NoteKind::ContractChange) {
                return Err(format!("only the lead posts a `{}`", kind.label()));
            }
        }
        if let Some(part) = &part
            && run.part(part).is_none()
        {
            return Err(format!("the swarm has no part `{part}`"));
        }
        state.add_note(&author.id, kind, part.or(own), text.to_string())
    }

    /// The notes numbered after `since`.
    pub fn notes_since(&self, since: u64) -> Vec<Note> {
        self.state()
            .run
            .as_ref()
            .map(|run| {
                run.notes
                    .iter()
                    .filter(|note| note.seq > since)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Decides where the message of worker `from`, which builds `own`, to `to` goes, and counts it
    /// against the worker's limit. `framed` is the text as a peer reads it, kept here when the
    /// peer has no agent yet.
    pub(crate) fn route(
        &self,
        from: &AgentInfo,
        own: &str,
        to: &str,
        message: &str,
        framed: &str,
    ) -> Result<Route, String> {
        let mut state = self.state();
        let run = state.live()?;
        let route = if to == "parent" || Some(to) == from.parent.as_deref() {
            Route::Lead
        } else if to == "all" {
            return Err("a worker cannot message `all`: post a note on the board (`board`)".to_string());
        } else {
            let peer = run
                .parts
                .iter()
                .find(|part| part.id == to)
                .or_else(|| run.parts.iter().find(|part| part.agent.as_deref() == Some(to)))
                .ok_or_else(|| {
                    format!("`{to}` is not a part or a worker of this swarm; `parent` is the lead")
                })?;
            if peer.id == own {
                return Err("that is your own part".to_string());
            }
            let part = peer.id.clone();
            match (&peer.agent, &peer.state) {
                (Some(agent), _) => Route::Agent {
                    part,
                    agent: agent.clone(),
                },
                (None, PartState::Waiting | PartState::Queued | PartState::Working) => Route::Held { part },
                (None, _) => Route::Board { part },
            }
        };
        if message.chars().count() > MAX_MESSAGE_CHARS {
            return Err(format!(
                "a message holds at most {MAX_MESSAGE_CHARS} characters: put what is longer in a file, or \
                 shorten it for the board (`board`)"
            ));
        }
        if sent(run, own, &from.id) >= MAX_MESSAGES {
            return Err(format!(
                "you have sent your {MAX_MESSAGES} messages for this part: post on the board (`board`) instead"
            ));
        }
        count(run, own, &from.id);
        let mut held = None;
        if let Route::Held { part } = &route {
            if let Some(peer) = run.parts.iter_mut().find(|p| p.id == *part) {
                peer.held.push(framed.to_string());
            }
            held = Some((part.clone(), framed.to_string()));
        }
        state.record(&Record::Message {
            part: own.to_string(),
            agent: from.id.clone(),
            held,
        });
        Ok(route)
    }

    /// Puts a message for part `to`, whose worker is not woken, on the board.
    pub(crate) fn put_message(&self, from: &str, to: &str, message: &str) -> Result<(), String> {
        self.state()
            .add_note(
                from,
                NoteKind::Note,
                Some(to.to_string()),
                format!("to {to}: {message}"),
            )
            .map(|_| ())
    }
}
