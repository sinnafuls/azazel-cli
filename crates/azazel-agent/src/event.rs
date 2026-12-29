//! Commands an agent accepts and the events it emits.

use azazel_ai::{Block, Message, ModelRef, ModelSpec, StopReason, StreamEvent, ThinkingLevel, Tier};
use serde::{Serialize, Serializer, ser::SerializeStruct};
use serde_json::Value;

use crate::tool::ToolOutput;

pub type AgentId = String;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentInfo {
    pub id: AgentId,
    /// Name of the agent definition (`lead` for the main agent).
    pub def: String,
    pub parent: Option<AgentId>,
    /// 0 for the lead.
    pub depth: u32,
    pub session_id: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserInput {
    /// `Text` and `Image` blocks.
    pub content: Vec<Block>,
    /// The name whoever sent the input gave it; recorded with the run it starts.
    pub request_id: Option<String>,
    /// Sent as a follow-up: only these can be edited, moved or taken back while they wait.
    pub follow_up: bool,
    /// A follow-up a working agent reads before its next request, with all others like it,
    /// instead of once it is idle. Unlike a steer it does not end a wait the agent is in.
    pub next_step: bool,
}

impl UserInput {
    pub fn text(text: impl Into<String>) -> Self {
        UserInput {
            content: vec![Block::text(text)],
            request_id: None,
            follow_up: false,
            next_step: false,
        }
    }

    /// Text and images, with nothing else said about them.
    pub fn blocks(content: Vec<Block>) -> Self {
        UserInput {
            content,
            request_id: None,
            follow_up: false,
            next_step: false,
        }
    }

    pub fn into_message(self) -> Message {
        Message::user_blocks(self.content)
    }
}

/// A run the end of the process cut short, to be gone on with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resume {
    /// The run, as [`crate::TranscriptSink::run_started`] named it.
    pub run_id: String,
    /// The calls of the last reply that had started when the process ended.
    pub started: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum AgentCmd {
    /// Start working on this input. While the agent is busy it is queued like `FollowUp`.
    Prompt(UserInput),
    /// Deliver after the current tool batch, before the next request.
    Steer(UserInput),
    /// Deliver once the agent would otherwise go idle.
    FollowUp(UserInput),
    /// Add to the context without asking for a reply (while busy it is delivered like `Steer`).
    Append(UserInput),
    /// Go on, as a new run, with one that was stopped or failed before it was done. Sent only
    /// when the user asks. Ignored while busy.
    Continue {
        /// The name the prompt of that run was given; the new run carries it.
        request_id: Option<String>,
        /// The run was stopped (`aborted`) rather than failed.
        aborted: bool,
    },
    /// Go on with a run that was cut short: the calls of the last reply that have no result get
    /// one, and a request that was never answered is sent again. Ignored while busy.
    Resume(Resume),
    Abort,
    SetModel(Vec<ModelSpec>),
    /// The thinking level for the session; `None` goes back to the `:level` of the model.
    SetThinking(Option<ThinkingLevel>),
    Compact {
        instructions: Option<String>,
    },
    Shutdown,
    /// Look at the queue of follow-ups again; sent when one is queued while the agent is idle.
    #[doc(hidden)]
    Wake,
}

/// One prompt produces `AgentStart`, then per request `TurnStart`, `MessageStart`, `Stream`*,
/// `MessageEnd`, (`ToolStart`, `ToolUpdate`*, `ToolEnd`)*, `TurnEnd`, and finally `Idle` or `Failed`.
/// A request whose reply a rule withdrew has `Rule` in place of `MessageEnd`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    AgentStart,
    TurnStart {
        turn: u32,
    },
    MessageStart,
    /// Non-terminal stream events of the message in progress; serialised as `{"event": …}`.
    #[serde(serialize_with = "serialize_stream")]
    Stream(StreamEvent),
    MessageEnd {
        message: Message,
        /// The lead's context size once this message is in it, taken when the reply landed.
        #[serde(skip_serializing_if = "Option::is_none")]
        context_tokens: Option<u64>,
        /// The model's context window at that moment (the lead's only).
        #[serde(skip_serializing_if = "Option::is_none")]
        context_window: Option<u64>,
    },
    ToolStart {
        call_id: String,
        name: String,
        input: Value,
    },
    ToolUpdate {
        call_id: String,
        text: String,
        /// `text` is the last lines the tool printed, partial line included, and replaces what
        /// was shown; otherwise it is one more line.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace: bool,
    },
    ToolEnd {
        call_id: String,
        output: ToolOutput,
        duration_ms: u64,
    },
    TurnEnd,
    /// The message in progress was discarded and the same model is being asked again.
    Retry {
        attempt: u32,
        model: ModelRef,
        /// The model had sent nothing for this many seconds: the attempt was given up as
        /// stalled. Absent after any other failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stalled_secs: Option<u64>,
        /// How many times the model is asked in all before the chain moves on; absent when
        /// that is unlimited.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_attempts: Option<u32>,
        /// How long the router waits before it asks again, in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delay_ms: Option<u64>,
        /// Why the attempt failed, as the provider said it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Fallback {
        from: ModelRef,
        to: ModelRef,
    },
    /// Account `from` of `provider` is out of allowance until `until` (Unix seconds); requests
    /// now use account `to`. `limit` names what ran out (`5-hour limit`).
    Account {
        provider: String,
        from: String,
        to: String,
        until: u64,
        limit: String,
    },
    /// `model` refused the service tier and is asked without one from now on.
    TierDropped {
        model: ModelRef,
        tier: Tier,
    },
    /// A rule matched the reply as it was written: the message in progress was discarded and the
    /// request is sent again with the rule added.
    Rule {
        name: String,
    },
    Compaction {
        tokens_before: u64,
        tokens_after: u64,
    },
    /// Something the user should know that is not a failure.
    Notice {
        text: String,
    },
    Idle {
        stop: StopReason,
    },
    Failed {
        error: String,
    },
}

impl AgentEvent {
    /// Whether this event ends the work started by a prompt.
    pub fn is_terminal(&self) -> bool {
        matches!(self, AgentEvent::Idle { .. } | AgentEvent::Failed { .. })
    }
}

fn serialize_stream<S: Serializer>(event: &StreamEvent, serializer: S) -> Result<S::Ok, S::Error> {
    let mut s = serializer.serialize_struct("Stream", 1)?;
    s.serialize_field("event", event)?;
    s.end()
}
