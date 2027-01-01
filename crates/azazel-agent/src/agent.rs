//! The agent actor: one task that owns a conversation and drives model requests and tool calls.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use azazel_ai::router::{RouteEvent, RouteState};
use azazel_ai::{
    AiError, Block, INVALID_JSON_KEY, MAX_PAUSES, Message, ModelRef, ModelSpec, Request, RequestOrigin, Role,
    Router, StopReason, StreamEvent, SystemPart, ThinkingLevel, ToolSpec, Usage,
};
use futures::StreamExt;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::compaction::{self, CompactionSettings, ContextEntry};
use crate::event::{AgentCmd, AgentEvent, AgentId, AgentInfo, Resume, UserInput};
use crate::gate::{Gate, GateDecision};
use crate::hooks::{AgentHooks, Recovery, TranscriptSink};
use crate::inspect::RequestRecord;
use crate::repair::{self, Prepared};
use crate::tool::{
    ArtifactSink, CodeFirst, Deferral, Offer, OutputRedactor, Services, ShapeCtx, ShapeRequest, Shaper,
    Timeout, Tool, ToolCtx, ToolOutput, ToolSettings, ToolSource, UpdateSink, tool_spec,
};

pub const TURN_LIMIT_TEXT: &str = "Turn limit reached. Reply with your final report now.";
/// What a stop hook's reason is wrapped in when it goes into the conversation. The mark is in the
/// text, so it survives a resume: compaction keeps the user's words and must not keep these.
pub const STOP_HOOK_OPEN: &str = "<stop-hook>\n";
pub const ABORTED_TEXT: &str = "aborted by user";
/// The result of a call that was running when the process ended, once the run is resumed.
pub const INTERRUPTED_TEXT: &str =
    "interrupted: the process stopped before this call finished; check its effects before retrying";
/// The result of a call that is left without one when the conversation goes on past it.
pub const UNFINISHED_TEXT: &str = "interrupted: this call has no result, so it may not have run or may have run \
                                   in part; check its effects before retrying";

/// Put in as a user message when a stopped or failed run is gone on with and the conversation
/// alone would not make the model go on.
pub const CONTINUE_TEXT: &str = "The run was stopped before it finished. Continue where you left off.";

/// How a run ended, as the transcript records it.
fn stop_name(stop: StopReason) -> &'static str {
    match stop {
        StopReason::Stop => "stop",
        StopReason::Length => "length",
        StopReason::ToolUse => "tool_use",
        StopReason::Error => "error",
        StopReason::Aborted => "aborted",
        StopReason::Pause => "pause",
    }
}

/// Replies a rule may withdraw per prompt; after that the reply stands, so two rules that
/// contradict each other cannot keep an agent going forever.
const MAX_RULE_STOPS: u32 = 2;

/// Automatic summaries that may fail in a row before none is tried any more; see
/// `Core::compact_failures`.
const MAX_COMPACT_FAILURES: u32 = 3;
/// Prompt cache lifetime assumed when the provider does not say (Anthropic's default).
const DEFAULT_CACHE_TTL_SECS: u64 = 300;

/// What one request produced.
enum Reply {
    Message(Box<Message>),
    /// A stream rule matched; the note to add before asking again.
    Withdrawn(String),
}

/// What is kept of a reply the user stopped: up to the last thing it said. Its calls never ran,
/// and providers refuse a message that ends in reasoning with nothing after it. `None` when the
/// model had said nothing yet.
fn cut_short(mut message: Message) -> Option<Message> {
    message
        .content
        .retain(|block| !matches!(block, Block::ToolCall { .. }));
    let said = message
        .content
        .iter()
        .rposition(|block| matches!(block, Block::Text { text } if !text.trim().is_empty()))?;
    message.content.truncate(said + 1);
    Some(message)
}

/// The `name` attribute of the tag a rule note opens with (`<rule name="no-todo" …>`).
fn rule_name(note: &str) -> String {
    note.lines()
        .next()
        .and_then(|line| line.split_once("name=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map_or_else(|| "stream rule".to_string(), |(name, _)| name.to_string())
}

/// How long an aborted tool gets to clean up before its task is dropped.
const ABORT_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Requests per prompt before the agent is told to wrap up.
    pub max_turns: Option<u32>,
    /// Tool results larger than this are cut and spilled to an artifact.
    pub max_result_bytes: usize,
    /// Times a `stop` hook may send the agent back for another turn in one run; 0 is no cap.
    pub stop_hook_retries: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_turns: None,
            max_result_bytes: 50_000,
            stop_hook_retries: 3,
        }
    }
}

pub struct AgentConfig {
    pub info: AgentInfo,
    pub system: Vec<SystemPart>,
    pub tools: Arc<dyn ToolSource>,
    pub chain: Vec<ModelSpec>,
    /// The thinking level chosen for this agent (`--thinking`, its definition's own level);
    /// `None` leaves it to the `:level` of its model, else off.
    pub thinking: Option<ThinkingLevel>,
    pub router: Arc<Router>,
    pub gate: Arc<dyn Gate>,
    pub bus: Arc<dyn AgentHooks>,
    pub services: Arc<Services>,
    pub cwd: PathBuf,
    pub initial_messages: Vec<ContextEntry>,
    pub sink: Arc<dyn TranscriptSink>,
    pub artifacts: Option<Arc<dyn ArtifactSink>>,
    pub limits: Limits,
    pub compaction: CompactionSettings,
}

#[derive(Debug, Clone, Default)]
pub struct AgentStatus {
    pub busy: bool,
    /// Runs begun so far, each announced by an [`AgentEvent::AgentStart`].
    pub runs: u64,
    /// Request number within the current prompt.
    pub turn: u32,
    /// Model that answered most recently.
    pub model: Option<ModelRef>,
    /// The virtual model that picked it for that request, when the chain names one.
    pub via: Option<ModelRef>,
    pub chain: Vec<ModelSpec>,
    /// The level requests go out at now: `thinking_set`, else the `:level` of the model the
    /// chain asks first, else off.
    pub thinking: ThinkingLevel,
    /// The level chosen for the session (`/thinking`, `--thinking`, the agent's own); `None`
    /// follows the model's.
    pub thinking_set: Option<ThinkingLevel>,
    pub context_tokens: u64,
    pub context_window: u64,
    /// Totals over the agent's lifetime, including summarisation requests.
    pub usage: Usage,
    pub requests: u32,
}

/// `value` as JSON with the keys of every object in order, so the same call written two ways is
/// one key.
fn canonical(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sorted(&map[k]))).collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    sorted(value).to_string()
}

/// Completes after `limit`, never when there is none.
async fn timeout_after(limit: Option<Duration>) {
    match limit {
        Some(limit) => tokio::time::sleep(limit).await,
        None => std::future::pending().await,
    }
}

/// Whether a failed call's text names a reason that passes: a timeout, a connection that broke,
/// a server that is busy (HTTP 429) or failing (HTTP 500, 502, 503, 504).
fn is_transient(text: &str) -> bool {
    let text = text.to_lowercase();
    const PHRASES: [&str; 7] = [
        "timed out",
        "timeout",
        "connection reset",
        "connection closed",
        "broken pipe",
        "too many requests",
        "temporarily unavailable",
    ];
    if PHRASES.iter().any(|phrase| text.contains(phrase)) {
        return true;
    }
    (text.contains("http") || text.contains("status"))
        && text
            .split(|c: char| !c.is_ascii_digit())
            .any(|token| matches!(token, "429" | "500" | "502" | "503" | "504"))
}

fn waiting_at(waiting: &VecDeque<UserInput>, id: &str) -> Result<usize, String> {
    waiting
        .iter()
        .position(|input| input.request_id.as_deref() == Some(id))
        .ok_or_else(|| format!("no queued message `{id}`: it was taken up, or never queued"))
}

fn waiting_input<'a>(waiting: &'a mut VecDeque<UserInput>, id: &str) -> Result<&'a mut UserInput, String> {
    let at = waiting_at(waiting, id)?;
    waiting
        .get_mut(at)
        .ok_or_else(|| format!("no queued message `{id}`"))
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lossless fan-out of events to any number of subscribers.
#[derive(Default)]
struct EventHub {
    inner: Mutex<HubInner>,
}

#[derive(Default)]
struct HubInner {
    subscribers: Vec<mpsc::UnboundedSender<AgentEvent>>,
    /// Every event emitted so far, subscribers or not.
    emitted: u64,
}

impl EventHub {
    fn emit(&self, event: AgentEvent) {
        let mut inner = locked(&self.inner);
        inner.emitted += 1;
        let subscribers = &mut inner.subscribers;
        match subscribers.len() {
            0 => {}
            1 => {
                if subscribers[0].send(event).is_err() {
                    subscribers.clear();
                }
            }
            _ => subscribers.retain(|s| s.send(event.clone()).is_ok()),
        }
    }

    fn subscribe(&self) -> (mpsc::UnboundedReceiver<AgentEvent>, u64) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut inner = locked(&self.inner);
        inner.subscribers.push(tx);
        (rx, inner.emitted)
    }

    fn emitted(&self) -> u64 {
        locked(&self.inner).emitted
    }
}

#[derive(Clone)]
pub struct AgentHandle {
    pub id: AgentId,
    info: AgentInfo,
    commands: mpsc::UnboundedSender<AgentCmd>,
    hub: Arc<EventHub>,
    status: Arc<Mutex<AgentStatus>>,
    /// Gives the level the status reports: a role may change under the agent.
    router: Arc<Router>,
    last_request: Arc<Mutex<Option<Arc<RequestRecord>>>>,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
    steering: watch::Receiver<u64>,
    /// The inputs that wait for the agent to go idle; the agent takes them in order.
    waiting: Waiting,
    /// Counts a steer from the moment it is sent, not when the actor reads it.
    steering_tx: Arc<watch::Sender<u64>>,
}

/// Inputs that wait for the agent to go idle, shared by the handle so that a client can change
/// them while the agent works.
type Waiting = Arc<Mutex<VecDeque<UserInput>>>;

/// An input in the queue, as clients see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedInput {
    pub id: String,
    pub follow_up: bool,
    pub text: String,
}

impl AgentHandle {
    /// Replaces the text of the waiting input named `id` (its `request_id`), keeping its images.
    pub fn queue_edit(&self, id: &str, text: String) -> Result<(), String> {
        let mut waiting = locked(&self.waiting);
        let input = waiting_input(&mut waiting, id)?;
        input.content.retain(|block| !matches!(block, Block::Text { .. }));
        input.content.insert(0, Block::text(text));
        Ok(())
    }

    /// Drops the waiting input named `id`.
    pub fn queue_remove(&self, id: &str) -> Result<(), String> {
        let mut waiting = locked(&self.waiting);
        let at = waiting_at(&waiting, id)?;
        waiting.remove(at);
        Ok(())
    }

    /// Moves the waiting input named `id` to place `to` (0 is next), or to the end when `to`
    /// is past it.
    pub fn queue_move(&self, id: &str, to: usize) -> Result<(), String> {
        let mut waiting = locked(&self.waiting);
        let at = waiting_at(&waiting, id)?;
        if let Some(input) = waiting.remove(at) {
            let to = to.min(waiting.len());
            waiting.insert(to, input);
        }
        Ok(())
    }

    /// Takes the waiting input named `id` out of the queue and steers the agent with it.
    pub fn queue_send_now(&self, id: &str) -> Result<(), String> {
        let input = {
            let mut waiting = locked(&self.waiting);
            let at = waiting_at(&waiting, id)?;
            waiting.remove(at)
        };
        let input = input.ok_or_else(|| format!("no queued message `{id}`"))?;
        if self.steer(input) {
            Ok(())
        } else {
            Err("the agent has shut down".to_string())
        }
    }

    pub fn info(&self) -> &AgentInfo {
        &self.info
    }

    /// False when the agent has shut down.
    pub fn send(&self, command: AgentCmd) -> bool {
        // The status shows a new chain at once, not when the agent's task takes the command: a
        // caller that asks for the state right after setting it would otherwise see the old one.
        if let AgentCmd::SetModel(chain) = &command {
            let mut status = locked(&self.status);
            if status.chain != *chain {
                status.model = None;
                status.via = None;
                status.chain = chain.clone();
            }
        }
        self.commands.send(command).is_ok()
    }

    pub fn prompt(&self, input: UserInput) -> bool {
        self.send(AgentCmd::Prompt(input))
    }

    pub fn steer(&self, input: UserInput) -> bool {
        // Counted as it is sent, not when the actor reads it: a reader that sees no running work
        // must still see a steer the actor has not read (a background script's wake), or it ends
        // the run without it. Sent under the counter's lock, so whoever sees the count also finds
        // the command in the channel.
        let mut sent = false;
        self.steering_tx.send_modify(|pending| {
            sent = self.send(AgentCmd::Steer(input));
            if sent {
                *pending += 1;
            }
        });
        sent
    }

    pub fn follow_up(&self, mut input: UserInput) -> bool {
        input.follow_up = true;
        // Every follow-up goes into the one queue, so they run in the order they were sent: one
        // sent through the channel while the agent was between runs could otherwise be
        // overtaken by one queued once the next run had begun. An idle agent is woken to look.
        let busy = {
            // Under the queue's lock, which the agent holds when it finds the queue empty and
            // stops being busy: one that is busy here still looks.
            let mut waiting = locked(&self.waiting);
            waiting.push_back(input);
            locked(&self.status).busy
        };
        if busy {
            return !self.commands.is_closed();
        }
        self.send(AgentCmd::Wake)
    }

    /// What waits for the agent to go idle, next first. An input sent without a name gets one
    /// that stands for its place.
    pub fn queued(&self) -> Vec<QueuedInput> {
        locked(&self.waiting)
            .iter()
            .enumerate()
            .map(|(at, input)| QueuedInput {
                id: input.request_id.clone().unwrap_or_else(|| format!("q{at}")),
                follow_up: input.follow_up,
                text: input
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        Block::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    ),
            })
            .collect()
    }

    pub fn abort(&self) -> bool {
        self.send(AgentCmd::Abort)
    }

    /// Ends the agent for good without waiting for it: what runs is aborted, and nothing sent to
    /// it and not yet read starts another run.
    pub fn close(&self) -> bool {
        self.send(AgentCmd::Shutdown)
    }

    /// Tells whoever watches the agent something the user should know. The model does not see it.
    pub fn notice(&self, text: impl Into<String>) {
        self.hub.emit(AgentEvent::Notice { text: text.into() });
    }

    /// Events from now on. Subscribe before sending the prompt whose events you want.
    pub fn subscribe(&self) -> mpsc::UnboundedReceiver<AgentEvent> {
        self.hub.subscribe().0
    }

    /// Events from now on, and how many the agent emitted before the first of them: once `n`
    /// of them are read, [`AgentHandle::emitted`] up to `base + n` has been seen. Lets a reader
    /// place what other tasks write between the agent's events in the order it happened.
    pub fn subscribe_counted(&self) -> (mpsc::UnboundedReceiver<AgentEvent>, u64) {
        self.hub.subscribe()
    }

    /// How many events the agent has emitted so far.
    pub fn emitted(&self) -> u64 {
        self.hub.emitted()
    }

    pub fn status(&self) -> AgentStatus {
        let mut status = locked(&self.status).clone();
        status.thinking = self.router.thinking(&status.chain, status.thinking_set);
        status
    }

    /// Whether the agent works, or has an input that will make it, now or since its run `seen`
    /// (see [`AgentStatus::runs`]). For a reader of events that is at an `Idle`: the agent may
    /// have taken its next input, or even answered it, since it emitted that.
    pub fn goes_on_after(&self, seen: u64) -> bool {
        // In this order: an input leaves its queue only once `busy` is set, and `busy` ends only
        // after `runs` has counted the run.
        if *self.steering.borrow() > 0 || !locked(&self.waiting).is_empty() {
            return true;
        }
        let status = locked(&self.status);
        status.busy || status.runs > seen
    }

    /// How many steering inputs wait for the agent's next step. It changes when one arrives
    /// while the agent works and when the agent takes them, so a tool that blocks (a wait for
    /// other agents) can end as soon as there is something new for the agent to read.
    pub fn steering(&self) -> watch::Receiver<u64> {
        self.steering.clone()
    }

    /// The request the agent sent last, exactly as it was sent; `None` before its first.
    pub fn last_request(&self) -> Option<Arc<RequestRecord>> {
        locked(&self.last_request).clone()
    }

    /// Asks the agent to stop and waits for its task to end.
    pub async fn shutdown(&self) {
        self.send(AgentCmd::Shutdown);
        let task = locked(&self.task).take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

pub struct Agent;

impl Agent {
    pub fn spawn(config: AgentConfig) -> AgentHandle {
        let (commands, rx) = mpsc::unbounded_channel();
        let hub = Arc::new(EventHub::default());
        let status = Arc::new(Mutex::new(AgentStatus {
            chain: config.chain.clone(),
            thinking_set: config.thinking,
            ..AgentStatus::default()
        }));
        let info = config.info.clone();
        let router = config.router.clone();
        let last_request = Arc::new(Mutex::new(None));
        let (steering_tx, steering) = watch::channel(0);
        let steering_tx = Arc::new(steering_tx);
        let waiting: Waiting = Arc::default();
        let actor = Actor {
            running: None,
            inbox: Inbox {
                rx,
                follow_up: waiting.clone(),
                closed: false,
                steer: VecDeque::new(),
                steering: steering_tx.clone(),
                counted: 0,
                chain: config.chain,
                thinking: config.thinking,
                compact: None,
                shutdown: false,
                turn_cancel: CancellationToken::new(),
            },
            core: Core {
                info: config.info,
                system: config.system,
                tools: config.tools,
                router: router.clone(),
                gate: config.gate,
                hooks: config.bus,
                services: config.services,
                cwd: config.cwd,
                sink: config.sink,
                artifacts: config.artifacts,
                limits: config.limits,
                compaction: config.compaction,
                entries: config.initial_messages,
                notes: std::collections::HashSet::new(),
                anchor: None,
                last_response: None,
                compact_failures: 0,
                forced_failed: false,
                forced_failed_now: false,
                fallback_told: 0,
                cache_ttl: None,
                hub: hub.clone(),
                status: status.clone(),
                requests: 0,
                last_request: last_request.clone(),
                reads: Mutex::new(HashMap::new()),
            },
        };
        let task = tokio::spawn(actor.run());
        AgentHandle {
            id: info.id.clone(),
            info,
            commands,
            hub,
            status,
            router,
            last_request,
            task: Arc::new(Mutex::new(Some(task))),
            steering,
            waiting,
            steering_tx,
        }
    }
}

/// Command intake. Kept apart from [`Core`] so commands can be handled while a future that borrows
/// the core is in flight.
struct Inbox {
    rx: mpsc::UnboundedReceiver<AgentCmd>,
    closed: bool,
    steer: VecDeque<UserInput>,
    /// The number of steering inputs in `steer`, for [`AgentHandle::steering`].
    steering: Arc<watch::Sender<u64>>,
    /// How many `Steer` commands `steer` holds, of the ones `steering` counts.
    counted: u64,
    follow_up: Waiting,
    chain: Vec<ModelSpec>,
    thinking: Option<ThinkingLevel>,
    /// A compaction requested while busy; runs when the prompt ends.
    compact: Option<Option<String>>,
    shutdown: bool,
    turn_cancel: CancellationToken,
}

impl Inbox {
    fn while_busy(&mut self, command: AgentCmd) {
        match command {
            AgentCmd::Prompt(input) => locked(&self.follow_up).push_back(input),
            AgentCmd::FollowUp(mut input) => {
                input.follow_up = true;
                locked(&self.follow_up).push_back(input);
            }
            AgentCmd::Steer(input) => {
                self.steer.push_back(input);
                self.counted += 1;
            }
            AgentCmd::Append(input) => self.steer.push_back(input),
            AgentCmd::Abort => self.turn_cancel.cancel(),
            AgentCmd::SetModel(chain) => self.chain = chain,
            AgentCmd::SetThinking(level) => self.thinking = level,
            AgentCmd::Compact { instructions } => self.compact = Some(instructions),
            // A run is under way: there is none to go on with.
            AgentCmd::Resume(_) | AgentCmd::Continue { .. } => {}
            AgentCmd::Shutdown => self.stop(),
            AgentCmd::Wake => {}
        }
    }

    fn stop(&mut self) {
        self.shutdown = true;
        self.turn_cancel.cancel();
    }

    /// Runs `future` to completion while still reacting to commands.
    async fn drive<T>(&mut self, future: impl Future<Output = T>) -> T {
        tokio::pin!(future);
        loop {
            tokio::select! {
                biased;
                output = &mut future => return output,
                command = self.rx.recv(), if !self.closed => match command {
                    Some(command) => self.while_busy(command),
                    None => {
                        self.closed = true;
                        self.stop();
                    }
                },
            }
        }
    }

    /// Reads the steers that are counted but still in the channel. A wait that ended because
    /// it saw the count (the user typed while a tool waited) must find the input here, not have
    /// it start a run of its own after this one.
    fn pull_counted(&mut self) {
        while !self.closed && *self.steering.borrow() > self.counted {
            match self.rx.try_recv() {
                Ok(command) => self.while_busy(command),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.closed = true;
                    self.stop();
                }
            }
        }
    }

    /// Reads every command already sent. `drive` returns as soon as its future is done, so one sent
    /// just before a tool ended can still be in the channel when the next request is built.
    fn pull_sent(&mut self) {
        while !self.closed {
            match self.rx.try_recv() {
                Ok(command) => self.while_busy(command),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.closed = true;
                    self.stop();
                }
            }
        }
    }

    /// The content of every follow-up meant for the next step, taken out of the queue.
    fn take_next_step(&mut self) -> Vec<Block> {
        let mut waiting = locked(&self.follow_up);
        let (now, later): (VecDeque<_>, VecDeque<_>) =
            waiting.drain(..).partition(|input: &UserInput| input.next_step);
        *waiting = later;
        now.into_iter().flat_map(|input| input.content).collect()
    }

    /// All queued steering inputs, and the follow-ups meant for the next step, as one user message.
    fn take_steer(&mut self) -> Option<Message> {
        self.pull_counted();
        let mut content = self.take_next_step();
        content.extend(self.steer.drain(..).flat_map(|input| input.content));
        if content.is_empty() {
            return None;
        }
        let taken = std::mem::take(&mut self.counted);
        self.steering
            .send_modify(|pending| *pending = pending.saturating_sub(taken));
        Some(Message::user_blocks(content))
    }
}

struct Core {
    info: AgentInfo,
    system: Vec<SystemPart>,
    tools: Arc<dyn ToolSource>,
    router: Arc<Router>,
    gate: Arc<dyn Gate>,
    hooks: Arc<dyn AgentHooks>,
    services: Arc<Services>,
    cwd: PathBuf,
    sink: Arc<dyn TranscriptSink>,
    artifacts: Option<Arc<dyn ArtifactSink>>,
    limits: Limits,
    compaction: CompactionSettings,
    entries: Vec<ContextEntry>,
    /// Ids of the entries the harness put in as user messages (the turn limit, a rule's note, a
    /// stop hook's reason): a summary does not keep them as the user's words.
    notes: std::collections::HashSet<String>,
    /// `(entries.len(), context tokens)` as of the last response that reported usage.
    anchor: Option<(usize, u64)>,
    /// When the last response arrived and how long the provider keeps its prompt cache (seconds).
    /// Tokio's clock, so tests can move it.
    last_response: Option<(tokio::time::Instant, u64)>,
    /// Automatic summaries that failed in a row. From [`MAX_COMPACT_FAILURES`] on none is tried
    /// again until one asked for by hand succeeds: a context that cannot be summarised would
    /// otherwise cost a doomed request every turn.
    compact_failures: u32,
    /// A compaction forced by an estimate at the window failed in this streak: no other is
    /// forced until one succeeds or the context shrinks under the window.
    forced_failed: bool,
    /// The forced compaction of this turn's `maintain_context` failed, so the overflow path
    /// does not run the same failing summary again.
    forced_failed_now: bool,
    /// What the user was told about a failed summary: 0 nothing, 1 old results cleared, 2 turns
    /// dropped as well. Reset when a summary succeeds.
    fallback_told: u8,
    /// The last cache lifetime a response reported, kept for responses that report none.
    cache_ttl: Option<u64>,
    hub: Arc<EventHub>,
    status: Arc<Mutex<AgentStatus>>,
    /// Requests of its own the agent has built.
    requests: u32,
    last_request: Arc<Mutex<Option<Arc<RequestRecord>>>>,
    /// The last result each repeatable call gave: where it is in the context and what it held.
    reads: Mutex<HashMap<String, SeenRead>>,
}

/// A result of a repeatable call that was sent to the model.
struct SeenRead {
    call_id: String,
    digest: u64,
    /// The `requests` count of the agent when the result was given.
    request: u32,
}

/// Most calls the agent remembers results of.
const MAX_SEEN_READS: usize = 256;

/// Reports a run as started, and as over when dropped: the two stay paired also when the
/// agent's task is dropped or panics in the middle of one.
struct RunMark {
    hooks: Arc<dyn AgentHooks>,
    agent: AgentInfo,
}

impl RunMark {
    fn new(hooks: Arc<dyn AgentHooks>, agent: AgentInfo) -> RunMark {
        hooks.run_start(&agent);
        RunMark { hooks, agent }
    }
}

impl Drop for RunMark {
    fn drop(&mut self) {
        self.hooks.run_end(&self.agent);
    }
}

struct Actor {
    /// Set while a run is under way.
    running: Option<RunMark>,
    inbox: Inbox,
    core: Core,
}

type Call = (String, String, Value);

impl Actor {
    async fn run(mut self) {
        loop {
            // Busy before an input leaves its queue, here and below: see `goes_on_after`.
            let next = {
                let mut waiting = locked(&self.inbox.follow_up);
                locked(&self.core.status).busy = !waiting.is_empty();
                waiting.pop_front()
            };
            let command = match next {
                Some(mut input) => {
                    // One run answers all of them, not one each.
                    if input.next_step {
                        input.content.extend(self.inbox.take_next_step());
                    }
                    AgentCmd::Prompt(input)
                }
                None => match self.inbox.rx.recv().await {
                    Some(command) => command,
                    None => break,
                },
            };
            match command {
                AgentCmd::Prompt(input) | AgentCmd::FollowUp(input) => self.run_prompt(input).await,
                AgentCmd::Steer(input) => {
                    locked(&self.core.status).busy = true;
                    self.inbox
                        .steering
                        .send_modify(|pending| *pending = pending.saturating_sub(1));
                    self.run_prompt(input).await
                }
                AgentCmd::Append(input) => self.core.push(input.into_message()),
                AgentCmd::Resume(resume) => self.run_resume(resume).await,
                AgentCmd::Continue { request_id, aborted } => self.run_continue(request_id, aborted).await,
                AgentCmd::Abort => {}
                AgentCmd::SetModel(chain) => self.inbox.chain = chain,
                AgentCmd::SetThinking(level) => self.inbox.thinking = level,
                AgentCmd::Compact { instructions } => self.inbox.compact = Some(instructions),
                AgentCmd::Shutdown => break,
                AgentCmd::Wake => {}
            }
            if self.inbox.shutdown {
                break;
            }
            // Steering that came too late for the run it was meant for starts a run of its own;
            // what was only appended waits for the next prompt, as it asks for no reply.
            if *self.inbox.steering.borrow() > 0 {
                locked(&self.core.status).busy = true;
                if let Some(steer) = self.inbox.take_steer() {
                    locked(&self.inbox.follow_up).push_front(UserInput::blocks(steer.content));
                }
            }
            {
                let mut status = locked(&self.core.status);
                // A new chain: the model that answered last no longer stands for it, so the
                // status line names the model the chain asks first until the next request.
                if status.chain != self.inbox.chain {
                    status.model = None;
                    status.via = None;
                }
                status.chain = self.inbox.chain.clone();
                status.thinking_set = self.inbox.thinking;
            }
            if let Some(instructions) = self.inbox.compact.take() {
                self.manual_compact(instructions).await;
            }
        }
    }

    async fn run_prompt(&mut self, input: UserInput) {
        let cancel = self.begin();
        let request_id = input.request_id.clone();
        self.core.close_open_calls();
        self.core.push(input.into_message());
        let run_id = self.core.sink.run_started(request_id.as_deref());
        let outcome = self.turns(&cancel, 0).await;
        self.end(&run_id, outcome);
    }

    /// Goes on with a run the end of the process cut short. Calls of the last reply that have
    /// no result get one: a call that had not started, or that only reads, is run; any other
    /// is reported as interrupted. Then the request the model never answered is sent.
    async fn run_resume(&mut self, resume: Resume) {
        let cancel = self.begin();
        let open = self.core.open_calls();
        let last = self.core.entries.last().map(|entry| &entry.message);
        let outcome = if !open.is_empty() {
            let results = self.resume_tools(open, &resume.started, &cancel).await;
            self.core.push(Message::tool(results));
            if cancel.is_cancelled() {
                Ok(StopReason::Aborted)
            } else {
                self.turns(&cancel, 0).await
            }
        } else if last.is_some_and(|message| message.role != Role::Assistant) {
            self.turns(&cancel, 0).await
        } else if last
            .and_then(|message| message.meta.as_ref())
            .is_some_and(|meta| meta.stop == StopReason::Pause)
        {
            // Only half of a reply: nothing may come between it and what goes on from it.
            self.turns(&cancel, 1).await
        } else {
            // The reply was whole; only the end of the run was not recorded.
            Ok(last
                .and_then(|message| message.meta.as_ref())
                .map_or(StopReason::Stop, |meta| meta.stop))
        };
        self.end(&resume.run_id, outcome);
    }

    /// Goes on with a run whose end was recorded before it was done, as a run of its own.
    /// Calls left without a result are not run: a reply that was cut off may hold half of one.
    /// A request that failed, or had nothing but the prompt to answer, is sent as it was.
    /// A reply at the end (which providers refuse, or continue as their own words) or results
    /// the user stopped get [`CONTINUE_TEXT`] after them.
    async fn run_continue(&mut self, request_id: Option<String>, aborted: bool) {
        let cancel = self.begin();
        self.core.close_open_calls();
        let last = self.core.entries.last().map(|entry| entry.message.role);
        if last == Some(Role::Assistant) || (aborted && last == Some(Role::Tool)) {
            self.core.push_note(CONTINUE_TEXT);
        }
        let run_id = self.core.sink.run_started(request_id.as_deref());
        let outcome = self.turns(&cancel, 0).await;
        self.end(&run_id, outcome);
    }

    async fn resume_tools(
        &mut self,
        calls: Vec<Call>,
        started: &[String],
        cancel: &CancellationToken,
    ) -> Vec<Block> {
        let tools = self.core.tools.tools(&self.core.info);
        let core = &self.core;
        let mut results = Vec::with_capacity(calls.len());
        for (call_id, name, input) in calls {
            let call = repair::prepare(call_id, name, input, &tools);
            let again = !started.contains(&call.call_id)
                || call
                    .tool
                    .as_ref()
                    .is_some_and(|tool| tool.replay_safe(&call.input));
            results.push(if again {
                self.inbox.drive(core.run_tool(call, cancel)).await
            } else {
                core.interrupted((call.call_id, call.name, call.input))
            });
        }
        results
    }

    /// Marks the start of a run and returns the token that ends it.
    fn begin(&mut self) -> CancellationToken {
        let cancel = CancellationToken::new();
        self.inbox.turn_cancel = cancel.clone();
        {
            let mut status = locked(&self.core.status);
            status.busy = true;
            status.runs += 1;
        }
        self.running = Some(RunMark::new(self.core.hooks.clone(), self.core.info.clone()));
        self.core.emit(AgentEvent::AgentStart);
        cancel
    }

    fn end(&mut self, run_id: &str, outcome: Result<StopReason, String>) {
        {
            let mut status = locked(&self.core.status);
            status.busy = false;
            status.context_tokens = self.core.estimate();
        }
        self.running = None;
        self.core.sink.run_ended(
            run_id,
            match &outcome {
                Ok(stop) => stop_name(*stop),
                Err(_) => "failed",
            },
        );
        self.core.emit(match outcome {
            Ok(stop) => AgentEvent::Idle { stop },
            Err(error) => AgentEvent::Failed { error },
        });
    }

    async fn manual_compact(&mut self, instructions: Option<String>) {
        let cancel = CancellationToken::new();
        self.inbox.turn_cancel = cancel.clone();
        let chain = self.inbox.chain.clone();
        let result = self
            .inbox
            .drive(
                self.core
                    .compact(&chain, &cancel, true, true, instructions.as_deref()),
            )
            .await;
        if let Err(error) = result {
            self.core.emit(AgentEvent::Failed {
                error: format!("compaction failed: {error}"),
            });
        }
    }

    /// `pauses` is how many replies in a row the provider had paused when this begins.
    async fn turns(&mut self, cancel: &CancellationToken, mut pauses: u32) -> Result<StopReason, String> {
        let mut turn = 0u32;
        let mut stop_hook_active = false;
        let mut stop_blocks = 0u32;
        let mut overflowed = false;
        let mut shrunk = false;
        let mut final_report = false;
        let mut rule_stops = 0u32;
        loop {
            if cancel.is_cancelled() {
                return Ok(StopReason::Aborted);
            }
            turn += 1;
            // The note would follow a paused reply, so it waits for the continuation.
            if !final_report && pauses == 0 && self.core.limits.max_turns.is_some_and(|max| turn > max) {
                self.core.push_note(TURN_LIMIT_TEXT);
                final_report = true;
            }
            locked(&self.core.status).turn = turn;
            self.core.emit(AgentEvent::TurnStart { turn });
            if let Err(reason) = self
                .inbox
                .drive(self.core.hooks.turn_start(&self.core.info))
                .await
            {
                self.core.emit(AgentEvent::TurnEnd);
                return Err(reason);
            }

            let mut chain = self.inbox.chain.clone();
            let thinking = self.inbox.thinking;
            // Not between a paused reply and its continuation, which must follow it unchanged.
            if pauses == 0
                && let Err(error) = self.inbox.drive(self.core.maintain_context(&chain, cancel)).await
            {
                tracing::warn!("compaction skipped: {error}");
            }
            let (request, mut tools) = self
                .inbox
                .drive(self.core.build_request(
                    &chain,
                    thinking,
                    !final_report,
                    self.core.turns_left_note(turn),
                ))
                .await;
            let mut request = Arc::new(request);
            self.core.record_request(&request);

            let watched = rule_stops < MAX_RULE_STOPS;
            // A request that fails because the account is out of allowance is sent again when
            // the application gets the allowance back, waits for it, or names other models.
            let reply = loop {
                let reply = self.stream_message(&chain, &request, cancel, watched).await;
                let Err(error @ (AiError::Quota { .. } | AiError::RateLimit { .. })) = &reply else {
                    break reply;
                };
                let recovery = self
                    .inbox
                    .drive(
                        self.core
                            .hooks
                            .out_of_allowance(&self.core.info, &chain, error, cancel),
                    )
                    .await;
                if cancel.is_cancelled() {
                    break Err(AiError::Aborted);
                }
                match recovery {
                    Recovery::Fail => break reply,
                    // A model chosen by hand in the meantime is the one that is asked.
                    Recovery::Retry => chain = self.inbox.chain.clone(),
                    Recovery::Model(next) => {
                        self.inbox.chain = next.clone();
                        locked(&self.core.status).chain = next.clone();
                        chain = next;
                        // The tools and the system text depend on the model that is asked (the
                        // edit tools differ by family), so the request is built again for it.
                        let (next_request, next_tools) = self
                            .inbox
                            .drive(self.core.build_request(
                                &chain,
                                thinking,
                                !final_report,
                                self.core.turns_left_note(turn),
                            ))
                            .await;
                        request = Arc::new(next_request);
                        tools = next_tools;
                        self.core.record_request(&request);
                    }
                }
            };
            // A request too big in bytes is first sent again with smaller images; only when that
            // is not enough is the conversation summarised.
            if !shrunk && matches!(reply, Err(AiError::PayloadTooLarge)) {
                shrunk = true;
                if self.inbox.drive(self.core.shrink_images()).await {
                    self.core.emit(AgentEvent::TurnEnd);
                    continue;
                }
            }
            let message = match reply {
                Ok(Reply::Message(message)) => *message,
                Ok(Reply::Withdrawn(note)) => {
                    rule_stops += 1;
                    self.core.emit(AgentEvent::Rule {
                        name: rule_name(&note),
                    });
                    self.core.push_note(note);
                    self.core.emit(AgentEvent::TurnEnd);
                    continue;
                }
                Err(AiError::Aborted) => {
                    self.core.emit(AgentEvent::TurnEnd);
                    return Ok(StopReason::Aborted);
                }
                Err(refused @ (AiError::ContextOverflow | AiError::PayloadTooLarge)) if !overflowed => {
                    overflowed = true;
                    self.core.emit(AgentEvent::TurnEnd);
                    // The forced summary of this turn just failed: the same one would again.
                    let compacted = if self.core.forced_failed_now {
                        Err(AiError::InvalidRequest(
                            "the summary failed a moment ago".to_string(),
                        ))
                    } else {
                        self.inbox
                            .drive(self.core.compact(&chain, cancel, true, false, None))
                            .await
                    };
                    match compacted {
                        Ok(true) => continue,
                        Ok(false) => {
                            return Err(format!("{refused}; nothing left to compact"));
                        }
                        Err(error) => {
                            // The provider said the request is too large, so the window check is
                            // met by definition: drop turns without a summary and retry once.
                            self.core.forced_failed = true;
                            let dropped = match self.core.own_window(&chain) {
                                Some(window) => self.core.trim_without_summary(window, 0, 0, true),
                                None => false,
                            };
                            if dropped && !matches!(error, AiError::Aborted) && !cancel.is_cancelled() {
                                continue;
                            }
                            return Err(format!("{refused}; compaction failed: {error}"));
                        }
                    }
                }
                Err(error) => {
                    self.core.emit(AgentEvent::TurnEnd);
                    return Err(error.to_string());
                }
            };
            overflowed = false;
            shrunk = false;

            let stop = message.meta.as_ref().map_or(StopReason::Stop, |m| m.stop);
            let calls: Vec<Call> = message
                .tool_calls()
                .map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone()))
                .collect();
            self.core.record_response(&message);
            self.core
                .hooks
                .response(&self.core.info, &request, &chain, &message);
            self.core.push(message.clone());
            let (context_tokens, context_window) = self.core.keep_context();
            self.core.emit(AgentEvent::MessageEnd {
                message,
                context_tokens,
                context_window,
            });

            // A reply that also calls tools is answered with their results instead.
            if stop == StopReason::Pause && calls.is_empty() && !final_report && pauses < MAX_PAUSES {
                // What the user typed meanwhile waits: nothing may follow a paused reply.
                pauses += 1;
                self.inbox.drive(self.core.hooks.turn_end(&self.core.info)).await;
                self.core.emit(AgentEvent::TurnEnd);
                continue;
            }
            pauses = 0;

            if calls.is_empty() || final_report {
                self.inbox.drive(self.core.hooks.turn_end(&self.core.info)).await;
                self.core.emit(AgentEvent::TurnEnd);
                if final_report {
                    return Ok(stop);
                }
                if let Some(steer) = self.inbox.take_steer() {
                    self.core.push(steer);
                    continue;
                }
                let keep_going = self
                    .inbox
                    .drive(self.core.hooks.stop(&self.core.info, stop_hook_active))
                    .await;
                if let Some(reason) = keep_going {
                    let counted = self.core.hooks.stop_counts(&self.core.info, &reason);
                    let cap = self.core.limits.stop_hook_retries;
                    if counted && cap > 0 && stop_blocks >= cap {
                        // A check that can never pass would keep the run busy for ever.
                        self.core
                            .hooks
                            .stop_gave_up(&self.core.info, stop_blocks, &reason);
                    } else {
                        stop_blocks += u32::from(counted);
                        self.core
                            .push_note(format!("{STOP_HOOK_OPEN}{reason}\n</stop-hook>"));
                        stop_hook_active = true;
                        continue;
                    }
                } else {
                    stop_blocks = 0;
                }
                // A message that arrived while the stop hooks ran gets its turn now, instead of
                // waiting in the queue until the next prompt.
                if let Some(steer) = self.inbox.take_steer() {
                    self.core.push(steer);
                    continue;
                }
                return Ok(stop);
            }

            let results = self.run_tools(calls, &tools, cancel).await;
            self.core.push(Message::tool(results));
            self.inbox.drive(self.core.hooks.turn_end(&self.core.info)).await;
            self.core.emit(AgentEvent::TurnEnd);
            if cancel.is_cancelled() {
                return Ok(StopReason::Aborted);
            }
            self.inbox.pull_sent();
            if let Some(steer) = self.inbox.take_steer() {
                self.core.push(steer);
            }
        }
    }

    /// One assistant message, re-entering the router when a stream fails part-way. With `watched`
    /// the hooks see the reply as it grows and may withdraw it.
    async fn stream_message(
        &mut self,
        chain: &[ModelSpec],
        request: &Request,
        cancel: &CancellationToken,
        watched: bool,
    ) -> Result<Reply, AiError> {
        let (route_tx, mut route_rx) = mpsc::unbounded_channel();
        let mut route = RouteState::with_events(route_tx);
        let router = self.core.router.clone();
        loop {
            // Its own token, so a withdrawn reply ends this request without ending the prompt.
            let request_cancel = cancel.child_token();
            let started = self
                .inbox
                .drive(router.stream_with(chain, request, request_cancel.clone(), &mut route))
                .await;
            self.core.forward_route_events(&mut route_rx);
            let (model, mut stream) = started?;
            let via = route.via().cloned();
            self.core.sink.request_started(
                &model.to_string(),
                via.as_ref().map(ToString::to_string).as_deref(),
            );
            {
                let mut status = locked(&self.core.status);
                status.model = Some(model.clone());
                status.via = via;
            }
            self.core.emit(AgentEvent::MessageStart);

            let (mut text, mut thinking) = (String::new(), String::new());
            let (error, partial) = loop {
                match self.inbox.drive(stream.next()).await {
                    Some(StreamEvent::Done { message }) => return Ok(Reply::Message(Box::new(message))),
                    Some(StreamEvent::Error { error, partial }) => break (error, partial),
                    Some(event) => {
                        let note = match &event {
                            StreamEvent::TextDelta { delta, .. } if watched => {
                                text.push_str(delta);
                                self.core.hooks.stream_text(&self.core.info, &text)
                            }
                            StreamEvent::ThinkingDelta { delta, .. } if watched => {
                                thinking.push_str(delta);
                                self.core.hooks.stream_thinking(&self.core.info, &thinking)
                            }
                            _ => None,
                        };
                        self.core.emit(AgentEvent::Stream(event));
                        if let Some(note) = note {
                            request_cancel.cancel();
                            return Ok(Reply::Withdrawn(note));
                        }
                    }
                    None => {
                        break (
                            AiError::Network("stream ended without a terminal event".to_string()),
                            None,
                        );
                    }
                }
            };
            match error {
                AiError::Aborted => {
                    // Keep what the model had already said, marked as cut short.
                    if let Some(mut message) = partial.and_then(cut_short) {
                        if let Some(meta) = &mut message.meta {
                            meta.stop = StopReason::Aborted;
                        }
                        self.core.push(message.clone());
                        let (context_tokens, context_window) = self.core.keep_context();
                        self.core.emit(AgentEvent::MessageEnd {
                            message,
                            context_tokens,
                            context_window,
                        });
                    }
                    return Err(AiError::Aborted);
                }
                // Another model is not asked on its own: a refusal says what the user is to decide.
                AiError::ContextOverflow
                | AiError::PayloadTooLarge
                | AiError::InvalidRequest(_)
                | AiError::Refused { .. } => {
                    return Err(error);
                }
                error => {
                    router.report_stream_failure(&model, &error, &mut route);
                    self.core.forward_route_events(&mut route_rx);
                }
            }
        }
    }

    /// Runs the calls of one assistant message: concurrently when every call allows it, otherwise
    /// one after another in order. Always returns one result per call.
    async fn run_tools(
        &mut self,
        calls: Vec<Call>,
        tools: &[Arc<dyn Tool>],
        cancel: &CancellationToken,
    ) -> Vec<Block> {
        let calls: Vec<Prepared> = calls
            .into_iter()
            .map(|(call_id, name, input)| repair::prepare(call_id, name, input, tools))
            .collect();
        let concurrent = calls.len() > 1
            && calls
                .iter()
                .all(|call| call.tool.as_ref().is_none_or(|t| t.concurrency_safe(&call.input)));
        let core = &self.core;
        if concurrent {
            let running = calls.into_iter().map(|call| core.run_tool(call, cancel));
            return self.inbox.drive(run_bounded(running, MAX_PARALLEL_TOOLS)).await;
        }
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            results.push(self.inbox.drive(core.run_tool(call, cancel)).await);
        }
        results
    }
}

impl Core {
    fn emit(&self, event: AgentEvent) {
        self.hub.emit(event);
    }

    /// Adds a message the harness wrote, not the user.
    fn push_note(&mut self, text: impl Into<String>) {
        self.push(Message::user(text));
        if let Some(entry) = self.entries.last() {
            self.notes.insert(entry.id.clone());
        }
    }

    /// Brings the status's context figure up to the context as it stands and returns the lead's
    /// figures for the reply's `message_end`, so that it tells what `get_state` said at that
    /// moment whatever the agent does next. A sub-agent's reply carries none.
    fn keep_context(&self) -> (Option<u64>, Option<u64>) {
        let mut status = locked(&self.status);
        status.context_tokens = self.estimate();
        if self.info.depth == 0 {
            (Some(status.context_tokens), Some(status.context_window))
        } else {
            (None, None)
        }
    }

    fn push(&mut self, message: Message) {
        let id = self.sink.message(&message);
        self.entries.push(ContextEntry {
            id,
            message,
            summary: false,
        });
    }

    /// The calls of the last message that have no result: the reply is the last thing said.
    fn open_calls(&self) -> Vec<Call> {
        match self.entries.last() {
            Some(last) if last.message.role == Role::Assistant => last
                .message
                .tool_calls()
                .map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Answers the calls the conversation is about to go on past without a result (the process
    /// ended while they ran, or the conversation was taken up in the middle of a run), so that
    /// the next request is one a provider accepts.
    fn close_open_calls(&mut self) {
        let results: Vec<Block> = self
            .open_calls()
            .into_iter()
            .map(|(call_id, _, _)| Block::tool_result(call_id, UNFINISHED_TEXT, true))
            .collect();
        if !results.is_empty() {
            self.push(Message::tool(results));
        }
    }

    /// The result of a call that was running when the process ended and cannot be run again.
    fn interrupted(&self, call: Call) -> Block {
        let (call_id, name, input) = call;
        self.emit(AgentEvent::ToolStart {
            call_id: call_id.clone(),
            name,
            input,
        });
        let output = ToolOutput::error(INTERRUPTED_TEXT);
        let result = Block::ToolResult {
            call_id: call_id.clone(),
            content: output.content.clone(),
            is_error: true,
        };
        self.emit(AgentEvent::ToolEnd {
            call_id,
            output,
            duration_ms: 0,
        });
        result
    }

    /// Books the usage of a response and anchors the context estimate to it. Call before `push`.
    fn record_response(&mut self, message: &Message) {
        let Some(meta) = &message.meta else { return };
        self.add_usage(&meta.usage);
        if meta.usage.cache_ttl_secs.is_some() {
            self.cache_ttl = meta.usage.cache_ttl_secs;
        }
        self.last_response = Some((
            tokio::time::Instant::now(),
            self.cache_ttl.unwrap_or(DEFAULT_CACHE_TTL_SECS),
        ));
        let input = meta.usage.input + meta.usage.cache_read + meta.usage.cache_write;
        // A reply that counts only its output says nothing about the size of the conversation:
        // the anchor before it, or a pure estimate, is nearer.
        if input > 0 {
            self.anchor = Some((self.entries.len() + 1, meta.usage.context_tokens()));
        }
        // The request this answers now has a model and, when the provider counts, a size.
        let answered = locked(&self.last_request).as_ref().map(|sent| {
            Arc::new(RequestRecord {
                model: Some(format!("{}/{}", meta.provider, meta.model)),
                reported: (input > 0).then_some(input),
                ..RequestRecord::clone(sent)
            })
        });
        if let Some(record) = answered {
            self.keep_request(record);
        }
    }

    /// Keeps `request` as the one sent last, so it can be taken apart without building it again.
    fn record_request(&mut self, request: &Arc<Request>) {
        self.requests += 1;
        let record = Arc::new(RequestRecord {
            agent: self.info.id.clone(),
            seq: self.requests,
            request: request.clone(),
            window: locked(&self.status).context_window,
            model: None,
            reported: None,
        });
        self.keep_request(record);
    }

    fn keep_request(&self, record: Arc<RequestRecord>) {
        // Only the lead's is written down: it is the one a session is asked about afterwards. And
        // only once per request, when it has been answered.
        if self.info.depth == 0 && record.model.is_some() {
            self.sink.request(record.clone());
        }
        *locked(&self.last_request) = Some(record);
    }

    fn add_usage(&self, usage: &Usage) {
        let mut status = locked(&self.status);
        status.usage.add(usage);
        status.requests += 1;
    }

    /// Tokens the next request will carry: the last reported usage plus an estimate of everything
    /// appended since, or a pure estimate when no usage is available.
    fn estimate(&self) -> u64 {
        let rest = |from: usize| -> u64 {
            self.entries[from..]
                .iter()
                .map(|e| compaction::estimate_message(&e.message))
                .sum()
        };
        match self.anchor {
            Some((len, tokens)) if len <= self.entries.len() => tokens + rest(len),
            _ => {
                self.system
                    .iter()
                    .map(|p| compaction::estimate_text(&p.text))
                    .sum::<u64>()
                    + rest(0)
            }
        }
    }

    fn forward_route_events(&self, events: &mut mpsc::UnboundedReceiver<RouteEvent>) {
        while let Ok(event) = events.try_recv() {
            self.emit(match event {
                RouteEvent::Retry {
                    attempt,
                    model,
                    error,
                    delay,
                    max_attempts,
                } => AgentEvent::Retry {
                    attempt,
                    model,
                    stalled_secs: match error {
                        AiError::Stalled { secs } => Some(secs),
                        _ => None,
                    },
                    max_attempts,
                    delay_ms: Some(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX)),
                    error: Some(error.to_string()),
                },
                RouteEvent::Fallback { from, to, .. } => AgentEvent::Fallback { from, to },
                RouteEvent::Account {
                    provider,
                    from,
                    to,
                    until,
                    limit,
                } => AgentEvent::Account {
                    provider,
                    from,
                    to,
                    until,
                    limit,
                },
                RouteEvent::TierDropped { model, tier } => AgentEvent::TierDropped { model, tier },
            });
        }
    }

    /// Has the hooks make the images of the context smaller; true when any got smaller. Only
    /// the context in memory changes: the session keeps the originals.
    async fn shrink_images(&mut self) -> bool {
        let mut messages = self.entries.iter().map(|entry| entry.message.clone()).collect();
        let changed = self.hooks.shrink_images(&self.info, &mut messages).await;
        if changed == 0 {
            return false;
        }
        for (entry, message) in self.entries.iter_mut().zip(messages) {
            entry.message = message;
        }
        self.emit(AgentEvent::Notice {
            text: format!(
                "The request was too large for the provider, so images were scaled down ({changed}). The session keeps the originals."
            ),
        });
        true
    }

    /// Elides old tool results and compacts when the context is close to the model's window.
    async fn maintain_context(
        &mut self,
        chain: &[ModelSpec],
        cancel: &CancellationToken,
    ) -> Result<(), AiError> {
        // A virtual model has no window of its own: that of the model that answered last holds.
        let answered = locked(&self.status).model.clone();
        let (window, login) = match self.router.limits_model(chain, answered.as_ref()) {
            Some(model) => (
                self.router.model_info(&model).context_window,
                self.router.is_login(&model),
            ),
            None => return Ok(()),
        };
        let mut estimate = self.estimate();
        {
            let mut status = locked(&self.status);
            status.context_tokens = estimate;
            status.context_window = window;
        }
        if !self.compaction.enabled {
            return Ok(());
        }
        // At or past the model's real window the next request fails, so it is compacted even after
        // repeated failures and even when a plain cut would leave nothing to summarise.
        let real_window = window;
        self.forced_failed_now = false;
        let window = self.capped_window(window, login);
        let compact_at = self.compaction.compact_at(window);
        // After a pause longer than the prompt cache lives, rewriting history costs nothing.
        // A warmer renews the cache until `cache.warm_minutes` after the last response; its last
        // ping then keeps the cache one lifetime longer.
        let warm_for = self
            .services
            .get::<crate::CacheKeptWarm>()
            .map_or(Duration::ZERO, |w| w.0);
        let cache_expired = self
            .last_response
            .is_some_and(|(at, ttl)| at.elapsed() > warm_for + Duration::from_secs(ttl));
        if cache_expired || estimate as f64 > self.compaction.micro_threshold * window as f64 {
            let targets = compaction::micro_targets(&self.entries, self.compaction.keep_tool_results);
            let freed: u64 = targets
                .iter()
                .map(|&i| compaction::elidable_tokens(&self.entries[i]))
                .sum();
            // An elision rewrites history the provider has cached, so it is done in batches worth
            // that cost, or when the alternative is a summary, which rewrites it anyway.
            let worth_it = cache_expired
                || freed as f64 >= self.compaction.micro_min_savings * window as f64
                || estimate > compact_at;
            let targets = if worth_it { targets } else { Vec::new() };
            let mut changed = false;
            let recall = self.recall_offered();
            for i in targets {
                if let Some(note) = compaction::elide(&mut self.entries[i], recall) {
                    self.sink.context_edit(&self.entries[i].id, &note);
                    changed = true;
                }
            }
            if changed {
                self.anchor = None;
                estimate = self.estimate();
            }
        }
        let overflowing = estimate >= real_window;
        if !overflowing {
            self.forced_failed = false;
        }
        if estimate > compact_at {
            if self.compact_failures < MAX_COMPACT_FAILURES || (overflowing && !self.forced_failed) {
                if let Err(error) = self.compact(chain, cancel, overflowing, false, None).await {
                    if matches!(error, AiError::Aborted) || cancel.is_cancelled() {
                        return Err(error);
                    }
                    self.compact_failures += 1;
                    if overflowing {
                        self.forced_failed = true;
                        self.forced_failed_now = true;
                    }
                    self.trim_without_summary(window, real_window, compact_at, self.forced_failed);
                    return Err(error);
                }
            } else {
                // Summaries are suspended after repeated failures; the context still has to shrink.
                self.trim_without_summary(window, real_window, compact_at, self.forced_failed);
            }
        }
        Ok(())
    }

    /// What replaces a summary that cannot be had, with no request to a model: every old tool
    /// result that may be elided goes (the newest `keep_tool_results` stay). When `may_drop` (a
    /// forced summary failed in this streak) and the context is still at the model's real window,
    /// everything before the boundary a summary would cut at is replaced by a summary entry made
    /// without a model: the earlier summary, a line saying the turns were dropped, the user's
    /// messages and the recall note. It is recorded like a compaction, so a resumed session
    /// rebuilds the same context. What is taken out stays in the session for `session_recall`.
    fn trim_without_summary(
        &mut self,
        window: u64,
        real_window: u64,
        compact_at: u64,
        may_drop: bool,
    ) -> bool {
        if self.estimate() <= compact_at {
            return false;
        }
        let recall = self.recall_offered();
        let mut changed = false;
        for i in compaction::micro_targets(&self.entries, self.compaction.keep_tool_results) {
            if let Some(note) = compaction::elide(&mut self.entries[i], recall) {
                self.sink.context_edit(&self.entries[i].id, &note);
                changed = true;
            }
        }
        if changed {
            self.anchor = None;
        }
        let mut estimate = self.estimate();
        let mut dropped = false;
        if may_drop
            && estimate >= real_window
            && let Some(cut) = compaction::cut_point(&self.entries, self.compaction.keep_recent_tokens, true)
        {
            let tokens_before = estimate;
            let span = &self.entries[..cut];
            let (previous_message, rest) = match span.split_first() {
                Some((first, rest)) if first.summary => (Some(&first.message), rest),
                _ => (None, span),
            };
            let last = span.last().map(|e| e.id.clone()).unwrap_or_default();
            let mut summary = previous_message.map(compaction::summary_text).unwrap_or_default();
            if recall {
                summary.push_str(&format!(
                    "

[Earlier turns up to entry {last} were dropped because no summary could be made; session_recall can read them]"
                ));
            } else {
                summary.push_str(
                    "

[Earlier turns were dropped because no summary could be made]",
                );
            }
            summary.push_str(&compaction::kept_from_span(
                rest,
                previous_message,
                self.compaction.keep_user_messages,
                compaction::kept_budget(&self.compaction, window),
                compaction::MAX_NAMES,
                &self.notes,
                self.services.get::<crate::OutputRedactor>().as_deref(),
            ));
            if recall {
                summary = format!("{}{}", summary.trim_end(), compaction::recall_note(&last));
            }
            let id = self
                .sink
                .compaction(&summary, &self.entries[cut].id, tokens_before);
            let kept = self.entries.split_off(cut);
            self.entries.clear();
            self.entries.push(ContextEntry {
                id,
                message: compaction::summary_message(&summary),
                summary: true,
            });
            self.entries.extend(kept);
            self.anchor = None;
            estimate = self.estimate();
            dropped = true;
        }
        if !(changed || dropped) {
            return false;
        }
        locked(&self.status).context_tokens = estimate;
        let level = if dropped { 2 } else { 1 };
        if self.fallback_told < level {
            self.fallback_told = level;
            let what = if dropped {
                "older results were cleared and the oldest turns dropped from the context"
            } else {
                "older results were cleared"
            };
            self.emit(AgentEvent::Notice {
                text: format!("The summary failed, so {what} instead; the session still holds them."),
            });
        }
        dropped
    }

    /// A login pays for every request by its size out of a usage window, so its context is
    /// kept to a smaller budget than the model's window.
    fn capped_window(&self, window: u64, login: bool) -> u64 {
        match self.compaction.login_max_tokens {
            cap if login && cap > 0 => window.min(cap),
            _ => window,
        }
    }

    /// The window this agent's own context is kept to (not the summariser's).
    fn own_window(&self, chain: &[ModelSpec]) -> Option<u64> {
        let answered = locked(&self.status).model.clone();
        let model = self.router.limits_model(chain, answered.as_ref())?;
        Some(self.capped_window(
            self.router.model_info(&model).context_window,
            self.router.is_login(&model),
        ))
    }

    /// Whether the agent is offered the tool that reads back what was taken out of its context.
    fn recall_offered(&self) -> bool {
        self.tools
            .tools(&self.info)
            .iter()
            .any(|tool| tool.name() == compaction::RECALL_TOOL)
    }

    /// Replaces the older part of the context with a summary. `Ok(false)` when there was nothing
    /// to summarise or a hook cancelled a manual compaction.
    async fn compact(
        &mut self,
        chain: &[ModelSpec],
        cancel: &CancellationToken,
        forced: bool,
        manual: bool,
        instructions: Option<&str>,
    ) -> Result<bool, AiError> {
        if let Some(reason) = self.hooks.pre_compact(&self.info, manual).await
            && manual
        {
            tracing::info!("compaction cancelled by hook: {reason}");
            return Ok(false);
        }
        let Some(cut) = compaction::cut_point(&self.entries, self.compaction.keep_recent_tokens, forced)
        else {
            return Ok(false);
        };
        let tokens_before = self.estimate();

        let smol = [ModelSpec::Role("smol".to_string())];
        let summariser: &[ModelSpec] = if self.router.resolve(&smol).is_empty() {
            chain
        } else {
            &smol
        };
        let (summariser_window, max_output) = match self.router.resolve(summariser).first() {
            Some(model) => {
                let info = self.router.model_info(model);
                let limit = u64::from(info.max_output)
                    .min(compaction::SUMMARY_MAX_OUTPUT)
                    .min(self.compaction.reserve_tokens.max(1));
                (info.context_window, limit)
            }
            None => return Err(AiError::InvalidRequest("no model configured".to_string())),
        };
        let span = &self.entries[..cut];
        let (previous_message, span) = match span.split_first() {
            Some((first, rest)) if first.summary => (Some(&first.message), rest),
            _ => (None, span),
        };
        // Roughly three characters per token, leaving room for the summary itself and a margin.
        let budget_chars = (summariser_window.saturating_sub(max_output + 4096).max(4096) * 3) as usize;
        // A previous summary may not take more than half of what the summariser can read.
        let previous = previous_message.map(compaction::summary_text).map(|mut p| {
            let mut end = p.len().min(budget_chars / 2);
            while !p.is_char_boundary(end) {
                end -= 1;
            }
            p.truncate(end);
            p
        });
        // What is sent besides the span (system prompt, previous summary, instructions) comes off
        // the span's share.
        let fixed_chars = compaction::SUMMARY_SYSTEM.len()
            + compaction::SUMMARY_IDS.len()
            + compaction::SUMMARY_UPDATE.len()
            + previous.as_ref().map_or(0, |p| p.len())
            + instructions.map_or(0, str::len)
            + 256;
        let max_chars = budget_chars.saturating_sub(fixed_chars).max(1024);
        let mut prompt = String::new();
        let updating = previous.is_some();
        if let Some(previous) = previous {
            prompt.push_str(&format!(
                "<previous-summary>\n{previous}\n</previous-summary>\n\n"
            ));
        }
        // With the recall tool the summary can say which entry holds a detail it leaves out.
        let recall = self.recall_offered();
        let last_summarised = span.last().map(|entry| entry.id.clone());
        let rendered = if recall {
            compaction::render_span_ids(span, max_chars)
        } else {
            compaction::render_span(span, max_chars)
        };
        prompt.push_str(&format!("<conversation>\n{rendered}</conversation>"));
        if let Some(instructions) = instructions.filter(|i| !i.trim().is_empty()) {
            prompt.push_str(&format!("\n\nAdditional instructions: {instructions}"));
        }
        let request = Request {
            system: vec![SystemPart {
                text: {
                    let mut text = compaction::SUMMARY_SYSTEM.to_string();
                    if updating {
                        text.push_str(compaction::SUMMARY_UPDATE);
                    }
                    if recall {
                        text.push_str(compaction::SUMMARY_IDS);
                    }
                    text
                },
                name: String::new(),
                cache_boundary: false,
            }],
            messages: vec![Message::user(prompt)],
            origin: Some(RequestOrigin::purpose(&self.info.session_id, "compaction")),
            one_off: true,
            max_output: u32::try_from(max_output).ok(),
            ..Request::default()
        };
        let (_, mut stream) = self.router.stream(summariser, &request, cancel.clone()).await?;
        let reply = loop {
            match stream.next().await {
                Some(StreamEvent::Done { message }) => break message,
                Some(StreamEvent::Error { error, .. }) => return Err(error),
                Some(_) => {}
                None => {
                    return Err(AiError::Network(
                        "stream ended without a terminal event".to_string(),
                    ));
                }
            }
        };
        if let Some(meta) = &reply.meta {
            self.add_usage(&meta.usage);
        }
        // A summary cut off at the output cap is missing its end (the next steps): not accepted
        // unless the compaction is forced.
        // After a context overflow a truncated summary still beats failing the run.
        if !forced
            && reply
                .meta
                .as_ref()
                .is_some_and(|m| m.stop == azazel_ai::StopReason::Length)
        {
            return Err(AiError::InvalidRequest(
                "the summary was cut off at the output limit".to_string(),
            ));
        }
        let mut summary = reply.text();
        if summary.trim().is_empty() {
            return Err(AiError::InvalidRequest(
                "the summariser returned no text".to_string(),
            ));
        }
        // What a summary tends to lose is added from the text itself, not asked of the model.
        summary = format!(
            "{}{}",
            summary.trim_end(),
            compaction::kept_from_span(
                span,
                previous_message,
                self.compaction.keep_user_messages,
                compaction::kept_budget(
                    &self.compaction,
                    self.own_window(chain).unwrap_or(summariser_window),
                ),
                compaction::MAX_NAMES,
                &self.notes,
                self.services.get::<crate::OutputRedactor>().as_deref(),
            )
        );
        let budget = compaction::files_budget(
            &self.compaction,
            self.own_window(chain).unwrap_or(summariser_window),
        );
        let guard = self.services.get::<crate::AttachGuard>();
        let paths = if budget == 0 {
            Vec::new()
        } else {
            let info = &self.info;
            let allowed = guard
                .as_ref()
                .map(|g| move |p: &std::path::Path| g.0.may_attach(info, p));
            compaction::candidate_files(
                span,
                &self.entries[cut..],
                &self.cwd,
                allowed.as_ref().map(|f| f as &dyn Fn(&std::path::Path) -> bool),
            )
        };
        if !paths.is_empty() {
            let cwd = self.cwd.clone();
            let redactor = self.services.get::<crate::OutputRedactor>();
            let files = tokio::task::spawn_blocking(move || {
                compaction::read_files(&paths, &cwd, budget, redactor.as_deref())
            })
            .await
            .unwrap_or_default();
            summary.push_str(&files);
        }
        if let Some(last) = last_summarised.filter(|_| recall) {
            summary = format!("{}{}", summary.trim_end(), compaction::recall_note(&last));
        }

        let id = self
            .sink
            .compaction(&summary, &self.entries[cut].id, tokens_before);
        let kept = self.entries.split_off(cut);
        self.entries.clear();
        self.entries.push(ContextEntry {
            id,
            message: compaction::summary_message(&summary),
            summary: true,
        });
        self.entries.extend(kept);
        self.anchor = None;
        self.compact_failures = 0;
        self.forced_failed = false;
        self.fallback_told = 0;
        let tokens_after = self.estimate();
        locked(&self.status).context_tokens = tokens_after;
        self.emit(AgentEvent::Compaction {
            tokens_before,
            tokens_after,
        });
        self.hooks.post_compact(&self.info).await;
        Ok(true)
    }

    /// The warning for the last two turns an agent with a turn limit may use tools in; the turn
    /// after them is the final report, asked for without tools.
    fn turns_left_note(&self, turn: u32) -> Option<String> {
        let left = self.limits.max_turns?.checked_sub(turn)? + 1;
        match left {
            2 => Some("2 turns left: finish the task and report what is done and what is not".to_string()),
            1 => Some("1 turn left: finish the task and report what is done and what is not".to_string()),
            _ => None,
        }
    }

    /// The request for the next turn and the tools that may be called in its response. Tools
    /// meant for other model families than the one `chain` asks first are left out.
    async fn build_request(
        &mut self,
        chain: &[ModelSpec],
        thinking: Option<ThinkingLevel>,
        with_tools: bool,
        budget_note: Option<String>,
    ) -> (Request, Vec<Arc<dyn Tool>>) {
        let mut messages: Vec<Message> = self.entries.iter().map(|e| e.message.clone()).collect();
        self.hooks.context(&self.info, &mut messages).await;
        let mut tools = if with_tools {
            self.tools.tools(&self.info)
        } else {
            Vec::new()
        };
        let model = self.router.resolve(chain).first().cloned();
        if let Some(model) = &model {
            tools.retain(|tool| tool.offered_to(model));
        }
        let searching = model
            .as_ref()
            .is_some_and(|model| self.router.searches_tools(model));
        let code_first = self
            .services
            .get::<CodeFirst>()
            .filter(|code_first| code_first.applies(&tools));
        let (specs, system) = self.offer_tools(&mut tools, searching, code_first.as_deref());
        let mut request = Request {
            system,
            messages,
            tools: specs,
            thinking: thinking.unwrap_or_default(),
            thinking_explicit: thinking.is_some(),
            max_output: None,
            temperature: None,
            cache_key: Some(format!("{}:{}", self.info.session_id, self.info.id)),
            one_off: false,
            // The tier is the session's, so every agent's own requests carry it; summaries and
            // other side requests stay at the provider's default.
            tier: self.router.tier(),
            hosted: Vec::new(),
            tail: Vec::new(),
            origin: Some(RequestOrigin {
                session: self.info.session_id.clone(),
                agent: if self.info.depth == 0 {
                    "lead".to_string()
                } else {
                    self.info.id.clone()
                },
                def: Some(self.info.def.clone()),
            }),
        };
        self.hooks.before_request(&self.info, &mut request).await;
        if let Some(text) = budget_note {
            request.tail.push(SystemPart {
                text,
                name: "turn-budget".to_string(),
                cache_boundary: false,
            });
        }
        // A hook may have withdrawn tools; only what was offered can be called, and in code-first
        // mode what is hidden from the list but reached through a script.
        tools.retain(|t| {
            request.tools.iter().any(|spec| spec.name == t.name())
                || code_first
                    .as_ref()
                    .is_some_and(|hidden| hidden.hides(&self.info, t.name()))
        });
        (request, tools)
    }

    /// The specs of `tools` and the system prompt for a request. Where the provider searches for
    /// tools itself (`searching`), tools waiting to be found and those `[tools] defer` names are
    /// sent marked to stay out of the prompt, and the prompt names them so the model knows to
    /// search; the harness's own search tools are left out. Elsewhere the tools waiting to be
    /// found are left out until a search tool of the harness finds them. Deferred tools stay in
    /// `tools`: the model may call them once it found them.
    fn offer_tools(
        &self,
        tools: &mut Vec<Arc<dyn Tool>>,
        searching: bool,
        code_first: Option<&CodeFirst>,
    ) -> (Vec<ToolSpec>, Vec<SystemPart>) {
        tools.retain(|tool| match tool.offer() {
            Offer::Always => true,
            Offer::Searchable { found } => searching || found,
            Offer::Search => !searching,
        });
        let deferral = self.services.get::<Deferral>();
        // Code-first: hidden tools get no spec (so neither deferral nor a search has anything to
        // do with them) but stay in `tools`, where a direct call still finds them.
        let mut specs: Vec<ToolSpec> = tools
            .iter()
            .filter(|tool| !code_first.is_some_and(|hidden| hidden.hides(&self.info, tool.name())))
            .map(|tool| ToolSpec {
                defer: searching
                    && (matches!(tool.offer(), Offer::Searchable { .. })
                        || deferral
                            .as_ref()
                            .is_some_and(|deferral| deferral.covers(tool.name()))),
                ..tool_spec(tool.as_ref())
            })
            .collect();
        let mut system = self.system.clone();
        // The API wants at least one tool in the prompt.
        if specs.iter().all(|spec| spec.defer) {
            for spec in &mut specs {
                spec.defer = false;
            }
        }
        let mut deferred: Vec<&str> = specs
            .iter()
            .filter(|spec| spec.defer)
            .map(|spec| spec.name.as_str())
            .collect();
        if !deferred.is_empty() {
            deferred.sort_unstable();
            system.push(SystemPart {
                text: format!(
                    "These tools are not shown until you find them with the tool search tool; search by what \
                     you need and they become callable: {}",
                    deferred.join(", ")
                ),
                name: "deferred-tools".to_string(),
                cache_boundary: false,
            });
        }
        (specs, system)
    }

    async fn run_tool(&self, call: Prepared, cancel: &CancellationToken) -> Block {
        let note = call.note();
        let Prepared {
            call_id,
            name,
            input,
            tool,
            schema,
            repairs,
        } = call;
        self.emit(AgentEvent::ToolStart {
            call_id: call_id.clone(),
            name: name.clone(),
            input: input.clone(),
        });
        let started = Instant::now();
        let mut output = self
            .execute(&call_id, &name, input, tool, &schema, &repairs, cancel)
            .await;
        // After the cut for size, so the model always sees what it called wrong.
        if let Some(note) = note {
            output.content.push(Block::text(note));
        }
        let result = Block::ToolResult {
            call_id: call_id.clone(),
            content: output.content.clone(),
            is_error: output.is_error,
        };
        self.emit(AgentEvent::ToolEnd {
            call_id,
            output,
            duration_ms: started.elapsed().as_millis() as u64,
        });
        result
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one tool call's parts, prepared once by the caller"
    )]
    async fn execute(
        &self,
        call_id: &str,
        name: &str,
        input: Value,
        tool: Option<Arc<dyn Tool>>,
        schema: &Value,
        repairs: &[String],
        cancel: &CancellationToken,
    ) -> ToolOutput {
        let Some(tool) = tool else {
            return ToolOutput::error(format!("unknown tool `{name}`"));
        };
        if input.get(INVALID_JSON_KEY).is_some() {
            return ToolOutput::error(format!(
                "`{name}`: the arguments were not valid JSON (often cut off because they were too long); send one complete JSON object, and split large content over several calls. {}",
                repair::expected(schema)
            ));
        }
        if let Some(message) = repair::mismatch(name, schema, &input) {
            return ToolOutput::error(message);
        }
        if cancel.is_cancelled() {
            return ToolOutput::error(ABORTED_TEXT);
        }
        let decision = tokio::select! {
            _ = cancel.cancelled() => return ToolOutput::error(ABORTED_TEXT),
            decision = self.gate.before(&self.info, tool.as_ref(), call_id, &input) => decision,
        };
        let input = match decision {
            GateDecision::Deny { reason } => return ToolOutput::error(reason),
            GateDecision::Allow {
                input: Some(replacement),
            } => replacement,
            GateDecision::Allow { input: None } => input,
        };

        self.sink.tool_started(call_id, name, &input, repairs);
        let hub = self.hub.clone();
        let update_id = call_id.to_string();
        // Live output is shown and replayed before the result is, so it is cleaned here too.
        let redactor = self.services.get::<OutputRedactor>();
        let ctx = ToolCtx {
            agent: self.info.clone(),
            agent_id: self.info.id.clone(),
            session_id: self.info.session_id.clone(),
            call_id: call_id.to_string(),
            cwd: self.cwd.clone(),
            cancel: cancel.clone(),
            update: UpdateSink::live(move |text, replace| {
                let text = match redactor.as_ref().map(|redactor| redactor.redact_view(&text)) {
                    Some(std::borrow::Cow::Owned(clean)) => clean,
                    _ => text,
                };
                hub.emit(AgentEvent::ToolUpdate {
                    call_id: update_id.clone(),
                    text,
                    replace,
                })
            }),
            services: self.services.clone(),
        };
        let settings = self
            .services
            .get::<ToolSettings>()
            .map(|s| *s)
            .unwrap_or_default();
        let policy = tool.policy(&input);
        let limit = match policy.timeout {
            Timeout::Own => None,
            Timeout::Configured => settings.call_timeout,
            Timeout::After(limit) => Some(limit),
        };
        let attempts = if policy.idempotent {
            1 + settings.retries
        } else {
            1
        };
        let mut retried = 0u32;
        let mut output = loop {
            // A task of its own, so a panicking tool fails this call and nothing else.
            let runner = tool.clone();
            let (call_input, call_ctx) = (input.clone(), ctx.clone());
            let mut task = tokio::spawn(async move { runner.call(call_input, &call_ctx).await });
            let (mut output, timed_out) = tokio::select! {
                joined = &mut task => (match joined {
                    Ok(output) => output,
                    Err(e) if e.is_panic() => ToolOutput::error(format!("tool `{name}` panicked")),
                    Err(_) => ToolOutput::error(ABORTED_TEXT),
                }, false),
                _ = cancel.cancelled() => {
                    if tokio::time::timeout(ABORT_GRACE, &mut task).await.is_err() {
                        task.abort();
                    }
                    return ToolOutput::error(ABORTED_TEXT);
                }
                _ = timeout_after(limit) => {
                    task.abort();
                    let secs = limit.map_or(0, |limit| limit.as_secs());
                    (ToolOutput::error(format!(
                        "`{name}` timed out after {secs}s and was stopped; try again, ask for less, or use another approach"
                    )), true)
                }
            };
            let again = output.is_error
                && retried + 1 < attempts
                && (timed_out || is_transient(&output.text_content()));
            if !again {
                if retried > 0 {
                    let outcome = if output.is_error {
                        "still failed"
                    } else {
                        "succeeded"
                    };
                    output.content.push(Block::text(format!(
                        "[{outcome} after {retried} {}]",
                        if retried == 1 { "retry" } else { "retries" }
                    )));
                }
                break output;
            }
            let wait = settings.backoff.saturating_mul(1 << retried.min(6));
            retried += 1;
            tokio::select! {
                _ = cancel.cancelled() => return ToolOutput::error(ABORTED_TEXT),
                _ = tokio::time::sleep(wait) => {}
            }
        };
        // Secrets go first, so nothing below (the digester, the saved copy, hooks) holds one. A
        // result the digester wants whole is cut after it has run; any other is cut now, so
        // hooks and handlers never hold megabytes.
        if let Some(redactor) = self.services.get::<OutputRedactor>() {
            crate::tool::redact_output(&mut output, &redactor);
        }
        let bytes = text_bytes(&output);
        let digested = !output.is_error
            && self
                .services
                .get::<Shaper>()
                .is_some_and(|shaper| shaper.0.takes(name, &input, bytes));
        let cut = if digested {
            None
        } else {
            self.limit_output(call_id, name, &input, &mut output, None)
        };
        self.gate
            .after(&self.info, tool.as_ref(), call_id, &mut output)
            .await;
        if !output.is_error {
            let in_context = |id: &str| self.in_context(id);
            tool.shape(
                &input,
                &mut output,
                &ShapeCtx {
                    agent_id: &self.info.id,
                    call_id,
                    in_context: &in_context,
                },
            );
        }
        if !output.is_error
            && let Some(shaper) = self.services.get::<Shaper>()
        {
            let last_user = self.last_user_text();
            shaper
                .0
                .shape(
                    ShapeRequest {
                        agent: &self.info,
                        call_id,
                        name,
                        input: &input,
                        last_user: last_user.as_deref(),
                        cwd: &self.cwd,
                        services: &self.services,
                        cancel,
                    },
                    &mut output,
                )
                .await;
        }
        // What the shaper, hooks and scripts added is bounded too; a result saved once is not
        // saved again.
        self.limit_output(call_id, name, &input, &mut output, cut);
        if settings.cache_reads && tool.repeatable(&input) {
            self.answer_repeat(call_id, name, &input, &mut output);
        }
        output
    }

    /// Replaces the result of a call the agent made before with a note that says so, when the
    /// output is the same and the earlier result is still in the context. The call has run, so
    /// what it records (that a file was read) is kept; an output that differs, or an error, is
    /// shown in full. Comparing outputs makes a stale answer impossible: whatever changed the
    /// files, a different result comes through.
    fn answer_repeat(&self, call_id: &str, name: &str, input: &Value, output: &mut ToolOutput) {
        if output.is_error
            || output
                .content
                .iter()
                .any(|block| !matches!(block, Block::Text { .. }))
        {
            return;
        }
        let text = output.text_content();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&text, &mut hasher);
        let digest = std::hash::Hasher::finish(&hasher);
        let key = format!("{name}\u{1f}{}\u{1f}{}", canonical(input), self.cwd.display());
        let mut seen = locked(&self.reads);
        if let Some(before) = seen.get(&key)
            && before.digest == digest
            && self.in_context(&before.call_id)
        {
            let ago = self.requests.saturating_sub(before.request);
            let note = format!(
                "(unchanged since your identical `{name}` call {ago} turn{} ago; its result above is still current)",
                if ago == 1 { "" } else { "s" }
            );
            // Not worth a note when the result is hardly bigger than it.
            if text.len() > note.len() * 2 {
                output.content = vec![Block::text(note)];
                return;
            }
        }
        if seen.len() >= MAX_SEEN_READS {
            seen.clear();
        }
        seen.insert(
            key,
            SeenRead {
                call_id: call_id.to_string(),
                digest,
                request: self.requests,
            },
        );
    }

    /// The text of the last message the user sent, as far as the context still has it. What the
    /// harness put in as a user message is not theirs.
    fn last_user_text(&self) -> Option<String> {
        self.entries.iter().rev().find_map(|entry| {
            if entry.summary || entry.message.role != Role::User || self.notes.contains(&entry.id) {
                return None;
            }
            let text: Vec<&str> = compaction::users_blocks(&entry.message).collect();
            // A resumed session has forgotten which entries were notes: their text still tells.
            Some(text.join("\n")).filter(|text| !text.is_empty() && !compaction::is_harness_text(text))
        })
    }

    /// Whether the result of call `call_id` is in the context with its content: not elided, not
    /// summarised away.
    fn in_context(&self, call_id: &str) -> bool {
        self.entries.iter().any(|entry| {
            entry.message.content.iter().any(|block| {
                matches!(block, Block::ToolResult { call_id: id, content, .. }
                    if id == call_id && !compaction::is_elided(content))
            })
        })
    }

    /// Cuts text beyond `max_result_bytes`, storing the full text as an artifact. A result read
    /// from an artifact is cut again but not saved again: the artifact is already its source.
    /// `earlier` is what an earlier pass of this call returned: its artifact is named again, not
    /// saved again. Returns the artifact (if any) when the text was cut. The text is already
    /// redacted.
    fn limit_output(
        &self,
        call_id: &str,
        name: &str,
        input: &Value,
        output: &mut ToolOutput,
        earlier: Option<Option<String>>,
    ) -> Option<Option<String>> {
        let max = self.limits.max_result_bytes;
        // A text this call already cut carries its note, which is a little over the budget.
        let slack = if earlier.is_some() { max / 4 + 500 } else { 0 };
        if text_bytes(output) <= max + slack {
            return earlier;
        }
        let text = output.text_content();
        let source = (name == "read")
            .then(|| input.get("path").and_then(Value::as_str))
            .flatten()
            .filter(|path| path.starts_with("artifact://"))
            .map(str::to_string);
        // The page of an artifact starts at its `offset`, so its lines are numbered from there.
        let base = source.as_ref().map(|_| {
            input
                .get("offset")
                .and_then(Value::as_u64)
                .map_or(0, |offset| offset.saturating_sub(1) as usize)
        });
        // Call ids repeat across sessions, so the session leads the name.
        let again = earlier.is_some();
        let uri = match (earlier, source) {
            (Some(uri), _) => uri,
            (None, Some(source)) => Some(source),
            (None, None) => self
                .artifacts
                .as_ref()
                .and_then(|a| a.spill(&format!("{}-{call_id}", self.info.session_id), &text)),
        };
        output.content.retain(|b| !matches!(b, Block::Text { .. }));
        output.content.insert(
            0,
            Block::text(if again {
                // Its lines are those of the cut text with what was added, not of the artifact.
                let mut cut = cut_text(&text, max, None, 0);
                if let Some(uri) = &uri {
                    cut.push_str(&format!(
                        "
[added text cut; earlier full output: {uri}]"
                    ));
                }
                cut
            } else {
                cut_text(&text, max, uri.as_deref(), base.unwrap_or(0))
            }),
        );
        Some(uri)
    }
}

fn text_bytes(output: &ToolOutput) -> usize {
    output
        .content
        .iter()
        .map(|b| match b {
            Block::Text { text } => text.len(),
            _ => 0,
        })
        .sum()
}

/// The most lines one `read` of an artifact returns; the same as `MAX_READ_LINES` in
/// azazel-core, which this crate cannot reach.
const READ_LINES: usize = 2000;

/// `text` cut to about `max` bytes, head and tail with a note between that says what was left out
/// and, with `uri`, where the whole text is.
pub fn cut_text(text: &str, max: usize, uri: Option<&str>, base: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    // Build and test output ends with the errors, so keep the end as well as the start.
    let (head, tail) = split_head_tail(text, max);
    let start = text.len() - tail.len();
    let at_line_start = |at: usize| at == 0 || at == text.len() || text.as_bytes()[at - 1] == b'\n';
    let saved = |hint: &str| match uri {
        Some(uri) => format!("; full output saved to {uri}{hint}"),
        None => String::new(),
    };
    // One note names what was cut: lines when the cut falls between lines, bytes when it
    // does not (one very long line), so the model can fetch just that part.
    let note = if at_line_start(head.len()) && at_line_start(start) {
        // `base` lines precede `text` in the file it is a page of.
        let first = head.matches('\n').count() + 1;
        let last = text[..start].matches('\n').count();
        let total = text.matches('\n').count() + usize::from(!text.ends_with('\n'));
        // A page of the cut lines that fits the budget (with room for its own note), measured on
        // the real line lengths.
        let room = max.saturating_sub(max / 8 + 200);
        let (mut page, mut used) = (0, 0);
        for line in text[head.len()..start].split_inclusive('\n').take(READ_LINES) {
            used += line.len();
            if used > room && page > 0 {
                break;
            }
            page += 1;
        }
        let cut_lines = last + 1 - first;
        let more = if page < cut_lines {
            format!(", then on from offset={}", base + first + page)
        } else {
            String::new()
        };
        let hint = saved(&format!(
            " (`read` it with offset={} and limit={page}{more})",
            base + first
        ));
        format!(
            "[lines {}-{} of {} cut ({} bytes){hint}]",
            base + first,
            base + last,
            base + total,
            start - head.len()
        )
    } else {
        let hint = if !text.contains('\n') {
            saved(" (one long line; `read` returns it whole)")
        } else {
            let line = base + text[..head.len()].matches('\n').count() + 1;
            saved(&format!(
                " (the cut falls inside line {line}, so it is not reachable by line; read the pages around it)"
            ))
        };
        format!("[bytes {}-{start} of {} cut{hint}]", head.len() + 1, text.len())
    };
    let gap = if head.is_empty() || head.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{head}{gap}{note}\n{tail}")
}

/// How many concurrency-safe tool calls of one message run at a time.
const MAX_PARALLEL_TOOLS: usize = 8;

/// Runs `futures` at most `limit` at a time and returns their outputs in the order given.
async fn run_bounded<F: std::future::Future>(
    futures: impl IntoIterator<Item = F>,
    limit: usize,
) -> Vec<F::Output> {
    // A permit per running call: a slow early call holds one, but never keeps later ones from starting.
    let permits = tokio::sync::Semaphore::new(limit.max(1));
    let permits = &permits;
    futures::future::join_all(futures.into_iter().map(|future| async move {
        let _permit = permits.acquire().await;
        future.await
    }))
    .await
}

/// Splits `text` into a head (40% of `budget`) and a tail (60%), each cut at a line boundary
/// where one exists. The two never overlap.
fn split_head_tail(text: &str, budget: usize) -> (&str, &str) {
    let head_max = budget * 2 / 5;
    let mut end = head_max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(nl) = text[..end].rfind('\n') {
        end = nl + 1;
    }
    let tail_max = (budget - head_max).min(text.len() - end);
    let mut start = text.len() - tail_max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    if let Some(nl) = text[start..].find('\n') {
        // Snap to a line start only when that costs under half the tail; a long last line
        // would otherwise take the whole tail with it.
        if !text[..start].ends_with('\n') && (nl + 1) * 2 < tail_max {
            start += nl + 1;
        }
    }
    (&text[..end], &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn the_note_pages_the_cut_part_and_names_long_lines_by_bytes() {
        let text: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let cut = cut_text(&text, 10_000, Some("artifact://s-c1"), 0);
        assert!(
            cut.contains("`read` it with offset=")
                && cut.contains("limit=")
                && cut.contains(", then on from offset="),
            "{cut}"
        );
        assert!(cut.len() < 11_000);
        let one = "x".repeat(50_000);
        assert!(cut_text(&one, 1000, Some("artifact://a"), 0).contains("one long line"));
        let mixed = format!("a\n{}\nb\n", "x".repeat(50_000));
        let cut = cut_text(&mixed, 1000, Some("artifact://a"), 0);
        assert!(
            cut.contains("not reachable by line") && !cut.contains("one long line"),
            "{cut}"
        );
        assert!(!cut_text(&one, 1000, None, 0).starts_with('\n'));
    }

    #[test]
    fn a_long_last_line_does_not_swallow_the_tail() {
        let text = format!("{}{}", "line\n".repeat(500), "x".repeat(2000));
        let (_, tail) = split_head_tail(&text, 1000);
        assert!(tail.len() > 500, "{}", tail.len());
    }

    #[test]
    fn long_text_keeps_head_and_tail_at_line_boundaries() {
        let text: String = (0..1000).map(|i| format!("line {i}\n")).collect();
        let (head, tail) = split_head_tail(&text, 1000);
        assert!(head.starts_with("line 0\n") && head.ends_with('\n'));
        assert!(tail.ends_with("line 999\n") && tail.starts_with("line "));
        assert!(head.len() <= 400 && tail.len() <= 600);
        assert!(head.len() + tail.len() < text.len());
        assert!(tail.len() > head.len());
    }

    #[tokio::test]
    async fn bounded_run_keeps_order_and_limit() {
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let futs = (0..20u64).map(|i| {
            let (running, peak) = (running.clone(), peak.clone());
            async move {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                // Earlier calls finish last, so order only holds if results are put back in place.
                tokio::time::sleep(Duration::from_millis(40 - i)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                i
            }
        });
        let out = run_bounded(futs, MAX_PARALLEL_TOOLS).await;
        assert_eq!(out, (0..20).collect::<Vec<_>>());
        assert_eq!(peak.load(Ordering::SeqCst), MAX_PARALLEL_TOOLS);
    }
}
