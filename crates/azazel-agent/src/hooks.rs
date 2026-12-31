//! Seams the application plugs into the agent loop: lifecycle hooks and transcript persistence.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use azazel_ai::{AiError, Message, ModelSpec, Request};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::event::AgentInfo;
use crate::inspect::RequestRecord;

/// Called by the agent loop at fixed points. The application's event bus implements this.
#[async_trait]
pub trait AgentHooks: Send + Sync {
    /// Returning an error ends the run before the request is sent, with that text as the failure
    /// (a spending limit, for example).
    async fn turn_start(&self, _agent: &AgentInfo) -> Result<(), String> {
        Ok(())
    }

    async fn turn_end(&self, _agent: &AgentInfo) {}

    /// May rewrite the messages about to be sent. The change is not persisted.
    async fn context(&self, _agent: &AgentInfo, _messages: &mut Vec<Message>) {}

    /// The provider refused the request as too large to accept. Makes images in `messages`
    /// smaller and returns how many it changed; 0 leaves the conversation as it was.
    async fn shrink_images(&self, _agent: &AgentInfo, _messages: &mut Vec<Message>) -> usize {
        0
    }

    /// Last chance to change the request: system parts, tools, sampling.
    async fn before_request(&self, _agent: &AgentInfo, _request: &mut Request) {}

    /// A request of the agent's was answered; `request` is what was sent, `chain` the models it
    /// was sent to in order of preference, and `message` carries the model that answered and
    /// the tokens it counted.
    fn response(
        &self,
        _agent: &AgentInfo,
        _request: &Arc<Request>,
        _chain: &[ModelSpec],
        _message: &Message,
    ) {
    }

    /// A run of the agent begins: from here until `run_end`, its tool calls belong to it.
    fn run_start(&self, _: &AgentInfo) {}

    /// A run of the agent is over, however it ended: finished, cancelled, out of turns or in an
    /// error. For letting go of what the run held.
    fn run_end(&self, _: &AgentInfo) {}

    /// The agent has no more tool calls. Returning a reason keeps it going with that reason as a user
    /// message; `stop_hook_active` is true when a previous reason already did so for this prompt.
    async fn stop(&self, _agent: &AgentInfo, _stop_hook_active: bool) -> Option<String> {
        None
    }

    /// Whether a reason that `stop` just returned counts against `[limits] stop_hook_retries`.
    /// Blockers with a cap of their own (goal nudges, the advisor) answer false; every other one, a script's included, counts.
    fn stop_counts(&self, _agent: &AgentInfo, _reason: &str) -> bool {
        true
    }

    /// A `stop` hook kept blocking and the agent stopped anyway after `blocks` extra turns; `reason`
    /// is the last one it gave.
    fn stop_gave_up(&self, _agent: &AgentInfo, _blocks: u32, _reason: &str) {}

    /// Returning a reason cancels a manual compaction.
    async fn pre_compact(&self, _agent: &AgentInfo, _manual: bool) -> Option<String> {
        None
    }

    async fn post_compact(&self, _agent: &AgentInfo) {}

    /// Called with the text of the reply so far each time more of it arrives. Returning a note
    /// withdraws the reply: the request is cancelled, nothing of the reply is kept, the note is
    /// added as a user message and the request is sent again. A note that opens with
    /// `<rule name="…">` gives the stop its name in [`crate::AgentEvent::Rule`].
    ///
    /// Not async: it runs for every fragment the model sends.
    fn stream_text(&self, _agent: &AgentInfo, _so_far: &str) -> Option<String> {
        None
    }

    /// Like [`AgentHooks::stream_text`] for the reply's thinking.
    fn stream_thinking(&self, _agent: &AgentInfo, _so_far: &str) -> Option<String> {
        None
    }

    /// A request to `chain` failed with `error` because an account is out of its allowance and
    /// no model of the chain could answer. What comes back decides whether the request is
    /// sent again; the default leaves the failure as it is. `cancel` ends the run.
    async fn out_of_allowance(
        &self,
        _agent: &AgentInfo,
        _chain: &[ModelSpec],
        _error: &AiError,
        _cancel: &CancellationToken,
    ) -> Recovery {
        Recovery::Fail
    }
}

/// What to do about a request that failed for lack of allowance.
#[derive(Debug, Clone, PartialEq)]
pub enum Recovery {
    /// Nothing: the failure ends the run.
    Fail,
    /// Send the request again: the allowance is back, or may be.
    Retry,
    /// Send the request to these models, and the agent's later requests too.
    Model(Vec<ModelSpec>),
}

/// Decides what happens when an account runs out of allowance in the middle of a run: the
/// application registers one as the service [`OnLimit`].
#[async_trait]
pub trait LimitHandler: Send + Sync {
    async fn out_of_allowance(
        &self,
        agent: &AgentInfo,
        chain: &[ModelSpec],
        error: &AiError,
        cancel: &CancellationToken,
    ) -> Recovery;
}

/// The service under which the [`LimitHandler`] of a run is registered.
pub struct OnLimit(pub Arc<dyn LimitHandler>);

/// Decides whether the contents of a file may be put in front of the model without the model
/// asking for them: after a summary, files it read earlier are attached again. The application
/// registers one as the service [`AttachGuard`]; without it no file is attached.
pub trait FileGuard: Send + Sync {
    /// `path` is absolute. False for a file the permission rules would not let `agent` read.
    fn may_attach(&self, agent: &AgentInfo, path: &std::path::Path) -> bool;
}

/// A service that says `cache.warming` keeps the prompt cache alive while the session idles, so
/// the agent need not treat a pause as an expired cache. It holds how long the warmer keeps
/// going after the last response (`cache.warm_minutes`); after that the cache runs out as usual.
pub struct CacheKeptWarm(pub std::time::Duration);

/// The service under which the [`FileGuard`] of a run is registered.
pub struct AttachGuard(pub Arc<dyn FileGuard>);

pub struct NoHooks;

impl AgentHooks for NoHooks {}

/// Where the agent records its transcript. Ids returned here identify entries in later calls.
pub trait TranscriptSink: Send + Sync {
    /// Appends a message and returns its entry id.
    fn message(&self, message: &Message) -> String;

    /// Records that the content of entry `target` is replaced by `replacement` in future context.
    fn context_edit(&self, target: &str, replacement: &str);

    /// Records that everything before entry `first_kept` is replaced by `summary`; returns the id
    /// of the compaction entry.
    fn compaction(&self, summary: &str, first_kept: &str, tokens_before: u64) -> String;

    /// Records that a run began: the work one prompt starts. Called right after the prompt's
    /// message was appended. Returns the run's id, which [`TranscriptSink::run_ended`] repeats.
    /// `request_id` is the name whoever sent the prompt gave it.
    fn run_started(&self, _request_id: Option<&str>) -> String {
        String::new()
    }

    /// Records that a request went out to `model`; `via` is the virtual model that picked it.
    fn request_started(&self, _model: &str, _via: Option<&str>) {}

    /// Records that a tool call was let through and is about to run. `name` is the tool's own
    /// name and `input` what it runs with; `repairs` says what was mended in the call as the
    /// model sent it (another name for the tool, a number sent as a string), empty when nothing.
    fn tool_started(&self, _call_id: &str, _name: &str, _input: &Value, _repairs: &[String]) {}

    /// Records how the run `run_id` ended: a stop reason, or `failed`. A run without this
    /// record was cut short by the end of the process.
    fn run_ended(&self, _run_id: &str, _stop: &str) {}

    /// Called with the lead's newest request once it is answered. A sink that keeps it lets the
    /// request be inspected from outside the process. Taking it apart
    /// ([`RequestRecord::report`]) serialises every tool schema, so do that off the caller's
    /// task.
    fn request(&self, _record: Arc<RequestRecord>) {}
}

/// Keeps nothing; hands out sequential ids. For agents whose transcript is not persisted.
#[derive(Default)]
pub struct NullSink {
    next: AtomicU64,
}

impl NullSink {
    fn id(&self) -> String {
        format!("{:08x}", self.next.fetch_add(1, Ordering::Relaxed))
    }
}

impl TranscriptSink for NullSink {
    fn message(&self, _message: &Message) -> String {
        self.id()
    }

    fn context_edit(&self, _target: &str, _replacement: &str) {}

    fn compaction(&self, _summary: &str, _first_kept: &str, _tokens_before: u64) -> String {
        self.id()
    }
}
