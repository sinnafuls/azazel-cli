//! The swarm of the open session: the run behind a lock, written to the transcript as it changes
//! and read back from it, and the rules for what workers tell each other.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use azazel_agent::AgentInfo;
use azazel_core::session::Entry;
use azazel_core::{EntryKind, PermissionState, SessionStore};
use serde::{Deserialize, Serialize};

use super::board::{Note, NoteKind};
use super::plan::Plan;
use super::state::{PartEvent, PartState, Run, RunEvent, RunState};
use crate::team::{LEAD, valid_id};

/// The session entry that records what happens to a swarm.
pub const SWARM_ENTRY: &str = "swarm";
/// Messages one worker may send in one attempt at its part.
pub const MAX_MESSAGES: u32 = 20;
/// Longest message or note.
pub const MAX_MESSAGE_CHARS: usize = 4000;
/// Notes one worker may put on the board.
pub const MAX_WORKER_NOTES: usize = 50;
/// Notes on the board after which workers add none; the lead has [`LEAD_NOTES`] more.
pub const MAX_NOTES: usize = 500;
pub const LEAD_NOTES: usize = 100;
/// Messages of other workers one part is handed, and their size in all. What is beyond goes on
/// the board.
pub const MAX_INBOX: usize = 20;
pub const MAX_INBOX_CHARS: usize = 16_000;

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Record {
    Plan {
        run: String,
        /// The session that made the run: a copy of the transcript does not run it again.
        session: String,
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
    /// A worker sent a message; `told` is `(part, text)` when another part keeps it.
    Message {
        part: String,
        attempt: u32,
        told: Option<(String, String)>,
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
    /// The part has no agent yet: its first prompt has the message.
    Held {
        part: String,
    },
    /// Nobody works on the part, or it was handed all it takes: the message goes on the board.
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
        room(run, author)?;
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

/// Whether the board takes one more note of `author`.
fn room(run: &Run, author: &str) -> Result<(), String> {
    if author == LEAD {
        if run.notes.len() >= MAX_NOTES + LEAD_NOTES {
            return Err("the board is full".to_string());
        }
    } else if run.notes.len() >= MAX_NOTES {
        return Err("the board is full: tell the lead (`agent_send` to `parent`)".to_string());
    } else if run.notes.iter().filter(|note| note.author == author).count() >= MAX_WORKER_NOTES {
        return Err(format!(
            "you have put your {MAX_WORKER_NOTES} notes on the board: tell the lead (`agent_send` to `parent`)"
        ));
    }
    Ok(())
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

fn is_lead(agent: &AgentInfo) -> bool {
    agent.depth == 0 && agent.id == LEAD
}

/// The last run a session's entries describe, the session that made it, and whether every record
/// of it could be read. Every entry counts, in the order written: where the conversation was
/// moved to says nothing about what was merged.
fn replay(entries: &[Entry]) -> Option<(Run, String, bool)> {
    let mut found: Option<(Run, String, bool)> = None;
    for entry in entries {
        let EntryKind::Custom { custom_type, data } = &entry.kind else {
            continue;
        };
        if custom_type != SWARM_ENTRY {
            continue;
        }
        match Record::deserialize(data) {
            Ok(Record::Plan { run, session, plan }) => {
                found = Some((Run::new(run, plan), session, true));
            }
            Ok(record) => {
                if let Some((run, _, whole)) = &mut found {
                    *whole &= apply_record(run, record);
                }
            }
            // A plan that cannot be read still replaces the run before it.
            Err(_) if data["event"] == "plan" => {
                let text = |key: &str| data[key].as_str().unwrap_or_default().to_string();
                let plan = Plan {
                    goal: String::new(),
                    contracts: Vec::new(),
                    parts: Vec::new(),
                    checks: Vec::new(),
                    final_check: String::new(),
                };
                found = Some((Run::new(text("run"), plan), text("session"), false));
            }
            Err(_) => {
                if let Some((.., whole)) = &mut found {
                    *whole = false;
                }
            }
        }
    }
    found
}

/// Whether the record fits the run.
fn apply_record(run: &mut Run, record: Record) -> bool {
    match record {
        Record::Plan { .. } => {}
        Record::Run { state } => run.state = state,
        Record::Part {
            id,
            state,
            attempt,
            agent,
        } => {
            let Some(part) = run.parts.iter_mut().find(|part| part.id == id) else {
                return false;
            };
            part.state = state;
            part.attempt = attempt;
            part.agent = agent;
        }
        Record::Note { note } => run.notes.push(note),
        Record::Message { part, attempt, told } => {
            count(run, &part, attempt);
            if let Some((to, text)) = told {
                let Some(to) = run.parts.iter_mut().find(|part| part.id == to) else {
                    return false;
                };
                to.inbox.push(text);
            }
        }
    }
    true
}

fn sent(run: &Run, part: &str, attempt: u32) -> u32 {
    run.sent
        .iter()
        .find(|(p, a, _)| p == part && *a == attempt)
        .map_or(0, |(.., n)| *n)
}

fn count(run: &mut Run, part: &str, attempt: u32) {
    match run.sent.iter_mut().find(|(p, a, _)| p == part && *a == attempt) {
        Some((.., n)) => *n += 1,
        None => run.sent.push((part.to_string(), attempt, 1)),
    }
}

/// Whether `id` may name a run: it names a branch and a folder, and no part has it.
fn check_run_id(id: &str, plan: &Plan) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("`{id}` is not a usable run id"));
    }
    match plan.parts.iter().find(|part| part.id.eq_ignore_ascii_case(id)) {
        Some(part) => Err(format!("`{}` is the id of the run: rename the part", part.id)),
        None => Ok(()),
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
    /// paused. One made by another session is over, and one that cannot be read whole or no
    /// longer passes the checks of a plan has failed.
    pub(crate) fn attach(
        &self,
        session: Arc<SessionStore>,
        project_root: &Path,
        permissions: &PermissionState,
    ) {
        let id = session.id();
        let run = session.with_entries(replay).map(|(mut run, made_by, whole)| {
            if !run.state.is_over() {
                let refused = if made_by != id {
                    Some(RunState::Stopped)
                } else if !whole {
                    Some(RunState::Failed {
                        why: "the session holds a record of this swarm that cannot be read, so it cannot \
                              be resumed"
                            .to_string(),
                    })
                } else {
                    run.plan
                        .validate(project_root, permissions)
                        .and_then(|()| check_run_id(&run.id, &run.plan))
                        .err()
                        .map(|why| RunState::Failed {
                            why: format!("the recorded plan is refused: {why}"),
                        })
                };
                match refused {
                    Some(state) => run.end(state),
                    None => run.reopened(),
                }
            }
            run
        });
        *self.state() = State {
            run,
            session: Some(session),
        };
    }

    pub(crate) fn detach(&self) {
        *self.state() = State::default();
    }

    /// Makes `plan` the session's swarm, waiting for approval. Returns its id, which no other
    /// session of the project gives a run.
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
        let (session, number) = match &state.session {
            Some(session) => {
                let plans = session.with_entries(|entries| {
                    entries
                        .iter()
                        .filter(|entry| {
                            matches!(&entry.kind, EntryKind::Custom { custom_type, data }
                                if custom_type == SWARM_ENTRY && data["event"] == "plan")
                        })
                        .count()
                });
                (session.id(), plans + 1)
            }
            None => (String::new(), 1),
        };
        // The end of a session id is its random part.
        let tail: Vec<char> = session.chars().filter(char::is_ascii_alphanumeric).collect();
        let tail: String = tail[tail.len().saturating_sub(8)..].iter().collect();
        let id = if tail.is_empty() {
            format!("swarm-{number}")
        } else {
            format!("swarm-{tail}-{number}")
        };
        check_run_id(&id, &plan)?;
        state.record(&Record::Plan {
            run: id.clone(),
            session,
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

    /// Makes `agent` the worker of attempt `attempt` of part `part`, which must be queued in a
    /// running swarm. Returns what other workers told the part, in this attempt or an earlier
    /// one: it belongs in the first prompt.
    pub fn bind(&self, part: &str, attempt: u32, agent: &str) -> Result<Vec<String>, String> {
        let mut state = self.state();
        let run = state.live()?;
        if run.state != RunState::Running {
            return Err(format!("the swarm is {}", run.state.label()));
        }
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
        if status.state != PartState::Queued || status.agent.is_some() {
            return Err(format!(
                "part `{part}` is {}: only a queued part without a worker takes one",
                status.state.label()
            ));
        }
        status.agent = Some(agent.to_string());
        let inbox = status.inbox.clone();
        state.record_part(part);
        Ok(inbox)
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
            .is_some_and(|run| !run.state.is_over() && (is_lead(agent) || part_of(run, agent).is_some()))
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
        if !is_lead(author) {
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

    /// The first `limit` notes numbered after `since`, and how many there are after it.
    pub fn notes_since(&self, since: u64, limit: usize) -> (Vec<Note>, usize) {
        let state = self.state();
        let notes = state.run.as_ref().map_or(&[][..], |run| &run.notes);
        let after = &notes[notes.partition_point(|note| note.seq <= since)..];
        (after.iter().take(limit).cloned().collect(), after.len())
    }

    /// Decides where the message of worker `from`, which builds `own`, to `to` goes, and counts it
    /// against the worker's limit. `framed` is the text as a peer reads it, which the peer's part
    /// keeps for its later attempts.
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
        let mut kept = None;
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
            let held: usize = peer.inbox.iter().map(|text| text.chars().count()).sum();
            if peer.inbox.len() >= MAX_INBOX || held + framed.chars().count() > MAX_INBOX_CHARS {
                Route::Board { part }
            } else {
                kept = Some(part.clone());
                match (&peer.agent, &peer.state) {
                    (Some(agent), _) => Route::Agent {
                        part,
                        agent: agent.clone(),
                    },
                    (None, PartState::Waiting | PartState::Queued) => Route::Held { part },
                    (None, _) => Route::Board { part },
                }
            }
        };
        if message.trim().is_empty() {
            return Err("the message is empty".to_string());
        }
        if message.chars().count() > MAX_MESSAGE_CHARS {
            return Err(format!(
                "a message holds at most {MAX_MESSAGE_CHARS} characters: put what is longer in a file, or \
                 shorten it for the board (`board`)"
            ));
        }
        let attempt = run.part(own).map_or(1, |part| part.attempt);
        if sent(run, own, attempt) >= MAX_MESSAGES {
            return Err(format!(
                "you have sent your {MAX_MESSAGES} messages for this part: post on the board (`board`) instead"
            ));
        }
        if matches!(route, Route::Board { .. }) {
            room(run, &from.id)?;
        }
        count(run, own, attempt);
        let told = kept.map(|part| {
            if let Some(peer) = run.parts.iter_mut().find(|p| p.id == part) {
                peer.inbox.push(framed.to_string());
            }
            (part, framed.to_string())
        });
        state.record(&Record::Message {
            part: own.to_string(),
            attempt,
            told,
        });
        Ok(route)
    }

    /// Puts a message of agent `from` for part `to`, which did not get it, on the board.
    pub(crate) fn put_message(&self, from: &str, to: &str, message: &str) -> Result<u64, String> {
        self.state().add_note(
            from,
            NoteKind::Note,
            Some(to.to_string()),
            format!("to {to}: {message}"),
        )
    }
}
