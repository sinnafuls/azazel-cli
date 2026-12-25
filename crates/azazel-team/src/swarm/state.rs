//! Where a run and each of its parts stand. Every change goes through a transition that refuses
//! the illegal ones, so a late or repeated report cannot move a part.

use serde::{Deserialize, Serialize};

use super::board::Note;
use super::plan::{Part, Plan};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum PartState {
    /// Its dependencies are not all merged, or it has not been picked up yet.
    Waiting,
    /// Picked to run; its worker is being started.
    Queued,
    Working,
    Checking,
    Merging,
    Merged,
    Failed {
        why: String,
    },
    Stopped,
}

impl PartState {
    pub fn label(&self) -> &'static str {
        match self {
            PartState::Waiting => "waiting",
            PartState::Queued => "queued",
            PartState::Working => "working",
            PartState::Checking => "checking",
            PartState::Merging => "merging",
            PartState::Merged => "merged",
            PartState::Failed { .. } => "failed",
            PartState::Stopped => "stopped",
        }
    }

    /// Whether a worker or the harness is busy with the part.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            PartState::Queued | PartState::Working | PartState::Checking | PartState::Merging
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum RunState {
    AwaitingApproval,
    Running,
    Paused {
        why: String,
    },
    /// Every part is merged; the whole is being checked against the goal.
    Verifying,
    Done,
    Failed {
        why: String,
    },
    Stopped,
}

impl RunState {
    pub fn label(&self) -> &'static str {
        match self {
            RunState::AwaitingApproval => "awaiting approval",
            RunState::Running => "running",
            RunState::Paused { .. } => "paused",
            RunState::Verifying => "verifying",
            RunState::Done => "done",
            RunState::Failed { .. } => "failed",
            RunState::Stopped => "stopped",
        }
    }

    pub fn is_over(&self) -> bool {
        matches!(self, RunState::Done | RunState::Failed { .. } | RunState::Stopped)
    }
}

/// What happens to a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartEvent {
    /// Its dependencies are merged and it is picked to run.
    Queue,
    /// Its worker is at work.
    Start,
    /// The worker reported done; its checks run.
    Check,
    /// The checks passed; it is being merged.
    Merge,
    /// The merge and the checks after it passed.
    Merged,
    /// Another attempt, after a stall, a failed check, a conflict or a failure.
    Retry,
    /// A merged part is built on again, after the verifier did not pass the whole.
    Reopen,
    Fail {
        why: String,
    },
    Stop,
}

/// What happens to the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEvent {
    Approve,
    Pause {
        why: String,
    },
    Resume,
    Verify,
    /// Back from the verification to repair what it did not pass.
    Repair,
    Finish,
    Fail {
        why: String,
    },
    /// Stops the run and every part that is not merged.
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartStatus {
    pub id: String,
    pub state: PartState,
    /// 1 for the first; a report that names an earlier one is refused.
    pub attempt: u32,
    /// The agent of the current attempt, once it has one.
    pub agent: Option<String>,
    /// What other workers told the part: each attempt at it starts with these.
    pub inbox: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub(super) id: String,
    pub(super) plan: Plan,
    pub(super) state: RunState,
    /// In the order of the plan's parts.
    pub(super) parts: Vec<PartStatus>,
    pub(super) notes: Vec<Note>,
    /// `(part, attempt, messages its worker has sent)`.
    pub(super) sent: Vec<(String, u32, u32)>,
}

impl Run {
    /// A run of `plan` that waits for approval. The plan must have been validated.
    pub fn new(id: String, plan: Plan) -> Run {
        let parts = plan
            .parts
            .iter()
            .map(|part| PartStatus {
                id: part.id.clone(),
                state: PartState::Waiting,
                attempt: 1,
                agent: None,
                inbox: Vec::new(),
            })
            .collect();
        Run {
            id,
            plan,
            state: RunState::AwaitingApproval,
            parts,
            notes: Vec::new(),
            sent: Vec::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn state(&self) -> &RunState {
        &self.state
    }

    pub fn parts(&self) -> &[PartStatus] {
        &self.parts
    }

    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    pub fn part(&self, id: &str) -> Option<&PartStatus> {
        self.parts.iter().find(|part| part.id == id)
    }

    /// Waiting parts whose dependencies are all merged, in the order of the plan.
    pub fn ready(&self) -> Vec<&Part> {
        if self.state != RunState::Running {
            return Vec::new();
        }
        self.plan
            .parts
            .iter()
            .filter(|part| {
                self.part(&part.id)
                    .is_some_and(|status| status.state == PartState::Waiting)
                    && self.unmerged_dependency(&part.id).is_none()
            })
            .collect()
    }

    fn unmerged_dependency(&self, id: &str) -> Option<&str> {
        let part = self.plan.parts.iter().find(|part| part.id == id)?;
        part.depends_on
            .iter()
            .find(|wanted| {
                self.part(wanted)
                    .is_none_or(|status| status.state != PartState::Merged)
            })
            .map(String::as_str)
    }

    /// Moves part `id`, for its attempt `attempt`.
    pub fn apply_part(&mut self, id: &str, attempt: u32, event: PartEvent) -> Result<&PartStatus, String> {
        use PartState as S;
        let at = self
            .parts
            .iter()
            .position(|part| part.id == id)
            .ok_or_else(|| format!("the swarm has no part `{id}`"))?;
        let part = &self.parts[at];
        if attempt != part.attempt {
            return Err(format!(
                "part `{id}` is on attempt {}; what attempt {attempt} reports is refused",
                part.attempt
            ));
        }
        if self.state.is_over() || self.state == RunState::AwaitingApproval {
            return Err(format!("the swarm is {}", self.state.label()));
        }
        // A part that has its worker may still start: a pause came after it was given one.
        let starts = matches!(event, PartEvent::Queue | PartEvent::Reopen)
            || (event == PartEvent::Start && part.agent.is_none());
        if starts && self.state != RunState::Running {
            return Err(format!(
                "no part starts while the swarm is {}",
                self.state.label()
            ));
        }
        let next = match (&part.state, &event) {
            (S::Waiting, PartEvent::Queue) => {
                if let Some(wanted) = self.unmerged_dependency(id) {
                    return Err(format!("part `{id}` waits for `{wanted}` to be merged"));
                }
                S::Queued
            }
            (S::Queued, PartEvent::Start) => S::Working,
            (S::Working, PartEvent::Check) => S::Checking,
            (S::Checking, PartEvent::Merge) => S::Merging,
            (S::Merging, PartEvent::Merged) => S::Merged,
            (S::Merged, PartEvent::Reopen) => S::Waiting,
            (S::Working | S::Checking | S::Merging | S::Failed { .. } | S::Stopped, PartEvent::Retry) => {
                S::Waiting
            }
            (S::Waiting | S::Queued | S::Working | S::Checking | S::Merging, PartEvent::Fail { why }) => {
                S::Failed { why: why.clone() }
            }
            (
                S::Waiting | S::Queued | S::Working | S::Checking | S::Merging | S::Failed { .. },
                PartEvent::Stop,
            ) => S::Stopped,
            (state, _) => {
                return Err(format!(
                    "part `{id}` is {}: it cannot take {event:?}",
                    state.label()
                ));
            }
        };
        let part = &mut self.parts[at];
        if matches!(event, PartEvent::Retry | PartEvent::Reopen) {
            part.attempt += 1;
            part.agent = None;
        }
        part.state = next;
        Ok(part)
    }

    /// Moves the run.
    pub fn apply(&mut self, event: RunEvent) -> Result<&RunState, String> {
        use RunState as S;
        let next = match (&self.state, &event) {
            (S::AwaitingApproval, RunEvent::Approve) => S::Running,
            (S::Running | S::Verifying, RunEvent::Pause { why }) => S::Paused { why: why.clone() },
            (S::Paused { .. }, RunEvent::Resume) => S::Running,
            (S::Running, RunEvent::Verify) => {
                if let Some(part) = self.parts.iter().find(|part| part.state != PartState::Merged) {
                    return Err(format!("part `{}` is not merged", part.id));
                }
                S::Verifying
            }
            (S::Verifying, RunEvent::Repair) => S::Running,
            (S::Verifying, RunEvent::Finish) => S::Done,
            (S::Running | S::Verifying | S::Paused { .. }, RunEvent::Fail { why }) => {
                S::Failed { why: why.clone() }
            }
            (state, RunEvent::Stop) if !state.is_over() => S::Stopped,
            (state, _) => {
                return Err(format!(
                    "the swarm is {}: it cannot take {event:?}",
                    state.label()
                ));
            }
        };
        if next == S::Stopped {
            for part in &mut self.parts {
                if part.state != PartState::Merged {
                    part.state = PartState::Stopped;
                }
            }
        }
        self.state = next;
        Ok(&self.state)
    }

    /// Ends a run that cannot go on: `state` is over, and no part that was not merged runs.
    pub(super) fn end(&mut self, state: RunState) {
        for part in &mut self.parts {
            part.agent = None;
            if part.state != PartState::Merged {
                part.state = PartState::Stopped;
            }
        }
        self.state = state;
    }

    /// What a run read back from a session becomes: its agents are gone, so an unfinished run is
    /// paused and the parts that were under way wait for a new attempt. A run that was never
    /// approved still waits for approval, so that resuming cannot skip it.
    pub(super) fn reopened(&mut self) {
        if self.state.is_over() {
            return;
        }
        if self.state != RunState::AwaitingApproval {
            self.state = RunState::Paused {
                why: "the session was reopened; /swarm resume continues".to_string(),
            };
        }
        for part in &mut self.parts {
            // Every agent of the run is gone, and a new one may be given the same id.
            part.agent = None;
            if part.state.is_active() {
                part.state = PartState::Waiting;
                part.attempt += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> Run {
        let part = |id: &str, depends_on: &[&str]| Part {
            id: id.to_string(),
            title: id.to_string(),
            brief: String::new(),
            owns: vec![format!("{id}/**")],
            depends_on: depends_on.iter().map(ToString::to_string).collect(),
            checks: Vec::new(),
            agent: None,
        };
        Run::new(
            "swarm-1".to_string(),
            Plan {
                goal: "g".to_string(),
                contracts: Vec::new(),
                parts: vec![part("a", &[]), part("b", &["a"])],
                checks: Vec::new(),
                final_check: String::new(),
            },
        )
    }

    fn step(run: &mut Run, id: &str, event: PartEvent) -> Result<PartState, String> {
        let attempt = run.part(id).unwrap().attempt;
        run.apply_part(id, attempt, event).map(|part| part.state.clone())
    }

    fn ready(run: &Run) -> Vec<&str> {
        run.ready().iter().map(|part| part.id.as_str()).collect()
    }

    #[test]
    fn a_part_starts_only_once_approved_and_after_what_it_depends_on_is_merged() {
        let mut run = run();
        assert!(step(&mut run, "a", PartEvent::Queue).is_err());
        assert!(run.apply(RunEvent::Resume).is_err());
        run.apply(RunEvent::Approve).unwrap();
        assert_eq!(ready(&run), ["a"]);
        assert!(step(&mut run, "b", PartEvent::Queue).unwrap_err().contains("`a`"));
        for event in [
            PartEvent::Queue,
            PartEvent::Start,
            PartEvent::Check,
            PartEvent::Merge,
        ] {
            step(&mut run, "a", event).unwrap();
            assert!(ready(&run).is_empty());
        }
        assert!(run.apply(RunEvent::Verify).is_err());
        step(&mut run, "a", PartEvent::Merged).unwrap();
        assert_eq!(ready(&run), ["b"]);
        for event in [
            PartEvent::Retry,
            PartEvent::Stop,
            PartEvent::Fail { why: String::new() },
        ] {
            assert!(step(&mut run, "a", event).is_err());
        }
    }

    #[test]
    fn a_run_read_back_is_paused_unless_it_was_never_approved() {
        let mut never = run();
        never.reopened();
        assert_eq!(never.state, RunState::AwaitingApproval);
        assert!(never.apply(RunEvent::Resume).is_err());

        let mut run = run();
        run.apply(RunEvent::Approve).unwrap();
        step(&mut run, "a", PartEvent::Queue).unwrap();
        run.reopened();
        assert!(matches!(run.state, RunState::Paused { .. }));
        let a = run.part("a").unwrap();
        assert_eq!((a.state.clone(), a.attempt), (PartState::Waiting, 2));
    }

    #[test]
    fn a_late_result_of_an_earlier_attempt_is_refused() {
        let mut run = run();
        run.apply(RunEvent::Approve).unwrap();
        step(&mut run, "a", PartEvent::Queue).unwrap();
        step(&mut run, "a", PartEvent::Start).unwrap();
        step(&mut run, "a", PartEvent::Retry).unwrap();
        step(&mut run, "a", PartEvent::Queue).unwrap();
        step(&mut run, "a", PartEvent::Start).unwrap();
        let late = run.apply_part("a", 1, PartEvent::Check).unwrap_err();
        assert!(late.contains("attempt 2"), "{late}");
        assert_eq!(run.part("a").unwrap().state, PartState::Working);
        run.apply_part("a", 2, PartEvent::Check).unwrap();
    }

    #[test]
    fn a_paused_run_starts_nothing_and_a_stopped_one_takes_nothing() {
        let mut run = run();
        run.apply(RunEvent::Approve).unwrap();
        step(&mut run, "a", PartEvent::Queue).unwrap();
        step(&mut run, "a", PartEvent::Start).unwrap();
        run.apply(RunEvent::Pause {
            why: "cost".to_string(),
        })
        .unwrap();
        // What was started may finish its way.
        step(&mut run, "a", PartEvent::Check).unwrap();
        step(&mut run, "a", PartEvent::Retry).unwrap();
        assert!(step(&mut run, "a", PartEvent::Queue).is_err());
        run.apply(RunEvent::Stop).unwrap();
        assert!(run.parts().iter().all(|part| part.state == PartState::Stopped));
        for event in [RunEvent::Resume, RunEvent::Stop, RunEvent::Approve] {
            assert!(run.apply(event).is_err());
        }
        assert!(step(&mut run, "a", PartEvent::Retry).is_err());
    }
}
