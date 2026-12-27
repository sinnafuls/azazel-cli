//! Agent runtime: the `Agent` actor loop, the `Tool` and `Gate` traits, events, cancellation and
//! compaction.

pub mod agent;
pub mod compaction;
pub mod event;
pub mod gate;
pub mod hooks;
pub mod inspect;
mod repair;
pub mod tool;

pub use agent::{Agent, AgentConfig, AgentHandle, AgentStatus, Limits, QueuedInput, cut_text};
pub use compaction::{CompactionSettings, ContextEntry, HARNESS_TAGS};
pub use event::{AgentCmd, AgentEvent, AgentId, AgentInfo, Resume, UserInput};
pub use gate::{AllowAll, Gate, GateDecision};
pub use hooks::{
    AgentHooks, AttachGuard, CacheKeptWarm, FileGuard, LimitHandler, NoHooks, NullSink, OnLimit, Recovery,
    TranscriptSink,
};
pub use inspect::{Category, CategoryKind, ContextReport, RequestRecord};
pub use repair::checked_input;
pub use tool::{
    Access, ArtifactSink, CodeFirst, CodeFirstVisible, Deferral, LIVE_LINE_CHARS, Offer, OutputRedactor,
    ResultShaper, Services, ShapeCtx, ShapeRequest, Shaper, Timeout, Tool, ToolCtx, ToolOutput, ToolPolicy,
    ToolSettings, ToolSource, UpdateSink, tool_spec,
};
