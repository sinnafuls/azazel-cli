//! A swarm: the lead splits a goal into parts, and workers build them at the same time.
//!
//! The harness owns the state of the run; no agent edits it as a file. [`Plan`] is what the lead
//! proposes, [`Run`] where it stands, [`Swarm`] the one of the open session, kept in its transcript.

mod board;
pub mod integrate;
mod plan;
mod run;
mod state;
mod store;

pub use board::{BOARD_TOOL, Note, NoteKind};
pub(crate) use board::{BoardTools, defuse};
pub use plan::{Contract, Part, Plan};
pub use run::{Clock, SWARM_TOOL, SwarmExt, SwarmRunner, SwarmSettings};
pub use state::{PartEvent, PartState, PartStatus, Run, RunEvent, RunState};
pub(crate) use store::Route;
pub use store::{
    LEAD_NOTES, MAX_INBOX, MAX_INBOX_CHARS, MAX_MESSAGE_CHARS, MAX_MESSAGES, MAX_NOTES, MAX_WORKER_NOTES,
    SWARM_ENTRY, Swarm,
};
