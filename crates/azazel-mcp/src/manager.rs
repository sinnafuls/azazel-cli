//! The servers of a session: their connections, what they offer, and the calls into them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use azazel_agent::{Access, Offer, Services, Timeout, Tool, ToolCtx, ToolOutput, ToolPolicy, UpdateSink};
use azazel_ai::{Block, Credentials};
use azazel_core::{AskKind, Level, Question, TrustStore, Ui};
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CancelledNotificationParam, ClientRequest,
    GetPromptRequestParams, JsonObject, ProgressToken, Prompt, ReadResourceRequestParams, ServerResult,
};
use rmcp::service::{Peer, PeerRequestOptions, RoleClient, ServiceError};
use serde_json::Value;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::catalog::{self, Cached, CachedTool};
use crate::client::{self, ConnectError};
use crate::config::{self, Approval, Lifecycle, Loaded, ServerConfig, Transport};
use crate::handler::{self, Handler};
use crate::{convert, oauth};

/// Seconds between attempts to reach a server that failed or went away.
const RETRY_DELAYS: [u64; 5] = [1, 2, 4, 8, 16];
/// Seconds between attempts once those delays are used up, doubling up to [`RETRY_LONGEST`]: a
/// local server is often started after the session, and giving up for good left its tools out of
/// the whole session.
const RETRY_LATER: u64 = 60;
const RETRY_LONGEST: u64 = 600;
/// Why a server whose connections do not last is waited for.
const KEEPS_DISCONNECTING: &str = "the server keeps disconnecting";
/// A connection that lasted this long counts as healthy: its loss starts the delays over.
const STABLE_AFTER: Duration = Duration::from_secs(30);
/// How long a call waits for a server that is (re)connecting.
const READY_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);
/// How long telling a server that a call is given up may take: a server that does not read its
/// input must not hold the call. Under the agent's grace for a cancelled call.
const GIVE_UP_WAIT: Duration = Duration::from_secs(1);
/// Characters of a server's instructions that go into the system prompt.
pub const INSTRUCTIONS_LIMIT: usize = 2000;
/// How long the user has to finish logging in in the browser.
const LOGIN_WAIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// `enabled: false` in its entry.
    Disabled,
    /// A project's server that is new or has changed; it starts once the user approves it.
    WaitingApproval,
    /// A project's server the user decided not to run.
    Rejected,
    /// Not started yet.
    Idle,
    Connecting,
    Ready,
    /// The server answered 401; the user has to log in.
    NeedsAuth,
    Failed(String),
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            State::Disabled => f.write_str("disabled"),
            State::WaitingApproval => f.write_str("waiting for approval"),
            State::Rejected => f.write_str("rejected"),
            State::Idle => f.write_str("not started"),
            State::Connecting => f.write_str("connecting"),
            State::Ready => f.write_str("ready"),
            State::NeedsAuth => f.write_str("needs login"),
            State::Failed(why) => write!(f, "failed: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStatus {
    pub name: String,
    pub state: State,
    pub tools: usize,
    pub prompts: usize,
    /// The command line or URL.
    pub target: String,
    /// The file the entry is in.
    pub source: PathBuf,
}

impl ServerStatus {
    /// The state in words. A server that starts on demand and has not been started says how many
    /// tools are known from the last time it ran.
    pub fn state_text(&self) -> String {
        match (&self.state, self.tools) {
            (State::Idle, 0) => self.state.to_string(),
            (State::Idle, 1) => "not started (cached 1 tool)".to_string(),
            (State::Idle, tools) => format!("not started (cached {tools} tools)"),
            (state, _) => state.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// How long the first request of a session waits for servers that are still connecting.
    pub startup_wait: Duration,
    /// With more MCP tools than this, they are found through `tool_search` instead of being listed.
    pub defer_threshold: usize,
    /// A server started on demand (`lifecycle: lazy`) is stopped after this long without a
    /// call; `None` leaves it running.
    pub idle_timeout: Option<Duration>,
    /// Where the lists of what servers offer are kept between sessions. Without it a server
    /// that starts on demand is started once per session, to ask it.
    pub cache_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// A server's tool as agents call it.
pub(crate) struct ProxyTool {
    name: String,
    description: String,
    schema: Value,
    read_only: bool,
    server: String,
    tool: String,
    inner: Weak<Inner>,
}

impl ProxyTool {
    fn new(inner: Weak<Inner>, server: &str, tool: CachedTool) -> Self {
        ProxyTool {
            name: crate::tool_name(server, &tool.name),
            description: tool.description,
            schema: tool.schema,
            read_only: tool.read_only,
            server: server.to_string(),
            tool: tool.name,
            inner,
        }
    }

    /// The tool as it is kept between sessions.
    fn cached(&self) -> CachedTool {
        CachedTool {
            name: self.tool.clone(),
            description: self.description.clone(),
            schema: self.schema.clone(),
            read_only: self.read_only,
        }
    }
}

fn described(tool: &rmcp::model::Tool) -> CachedTool {
    CachedTool {
        name: tool.name.to_string(),
        description: tool.description.as_deref().unwrap_or_default().to_string(),
        schema: Value::Object((*tool.input_schema).clone()),
        read_only: tool
            .annotations
            .as_ref()
            .and_then(|a| a.read_only_hint)
            .unwrap_or(false),
    }
}

#[async_trait]
impl Tool for ProxyTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> Value {
        self.schema.clone()
    }

    fn access(&self, _: &Value) -> Access {
        if self.read_only {
            Access::Read
        } else {
            Access::Exec
        }
    }

    fn subjects(&self, _: &Value) -> Vec<String> {
        Vec::new()
    }

    /// Past `defer_threshold` MCP tools, each waits to be found: through `tool_search`, or by the
    /// provider's own search where it has one.
    fn offer(&self) -> Offer {
        let Some(inner) = self.inner.upgrade() else {
            return Offer::Always;
        };
        let count = listing(&inner.read()).0.len();
        if count <= inner.options.defer_threshold {
            return Offer::Always;
        }
        let found = inner
            .activated
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&self.name);
        Offer::Searchable { found }
    }

    /// A tool that declares `readOnlyHint` is run again after a transient failure.
    fn policy(&self, _: &Value) -> ToolPolicy {
        ToolPolicy {
            idempotent: self.read_only,
            // The server's `timeout` is the limit; `call_tool` keeps it.
            timeout: Timeout::Own,
        }
    }

    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        match self.inner.upgrade() {
            Some(inner) => inner.call_tool(&self.server, &self.tool, input, ctx).await,
            None => ToolOutput::error("MCP servers are shut down"),
        }
    }
}

/// What a server offers: asked of it when it connected, or for one that starts on demand, read
/// from what was kept the last time it ran.
#[derive(Clone)]
struct Catalog {
    tools: Vec<Arc<ProxyTool>>,
    /// See [`Cached::listed`].
    listed: bool,
    prompts: Vec<Prompt>,
    instructions: Option<String>,
}

impl Catalog {
    fn of(inner: &Weak<Inner>, cached: Cached) -> Catalog {
        Catalog {
            tools: cached
                .tools
                .into_iter()
                .map(|tool| Arc::new(ProxyTool::new(inner.clone(), &cached.server, tool)))
                .collect(),
            listed: cached.listed,
            prompts: cached.prompts,
            instructions: cached.instructions,
        }
    }

    fn cached(&self, config: &ServerConfig) -> Cached {
        Cached {
            server: config.name.clone(),
            fingerprint: config.fingerprint.clone(),
            tools: self.tools.iter().map(|tool| tool.cached()).collect(),
            listed: self.listed,
            prompts: self.prompts.clone(),
            instructions: self.instructions.clone(),
        }
    }
}

/// The calls in flight on a server and when the last one ended: what decides whether a server
/// started on demand has been idle long enough to stop.
struct Activity {
    busy: AtomicUsize,
    used: Mutex<Instant>,
}

impl Activity {
    fn new() -> Arc<Activity> {
        Arc::new(Activity {
            busy: AtomicUsize::new(0),
            used: Mutex::new(Instant::now()),
        })
    }

    fn touch(&self) {
        *self.used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// How long nothing has used the server; zero while a call is in flight.
    fn idle_for(&self) -> Duration {
        if self.busy.load(Ordering::SeqCst) > 0 {
            return Duration::ZERO;
        }
        self.used.lock().unwrap_or_else(PoisonError::into_inner).elapsed()
    }
}

/// Held while a request to a server is in flight.
struct InUse(Arc<Activity>);

impl InUse {
    fn new(activity: &Arc<Activity>) -> InUse {
        activity.busy.fetch_add(1, Ordering::SeqCst);
        InUse(activity.clone())
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.0.touch();
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Entry {
    config: ServerConfig,
    state: State,
    /// The connection, while there is one.
    peer: Option<Peer<RoleClient>>,
    catalog: Option<Catalog>,
    task: Option<JoinHandle<()>>,
    /// Which connection `peer` and `catalog` last came from (see `Inner::connections`); a call
    /// that lost its connection waits for this to move on.
    connection: u64,
    activity: Arc<Activity>,
    /// Attempts in a row that did not give a lasting connection; they set the wait before the
    /// next one.
    failures: usize,
    /// The failure last written to the log, so a server that stays away is logged once.
    reported: Option<String>,
}

impl Entry {
    fn new(config: ServerConfig, catalog: Option<Catalog>) -> Entry {
        Entry {
            state: resting(&config),
            config,
            peer: None,
            catalog,
            task: None,
            connection: 0,
            activity: Activity::new(),
            failures: 0,
            reported: None,
        }
    }

    /// Whether the first call into the server starts it.
    fn on_demand(&self) -> bool {
        self.config.lifecycle != Lifecycle::Eager
    }

    /// What agents are offered of this server right now: what a connected server said it has,
    /// and for one that starts on demand also while it is not running.
    fn offers(&self) -> Option<&Catalog> {
        match self.state {
            State::Ready => self.catalog.as_ref(),
            State::Idle | State::Connecting if self.on_demand() => self.catalog.as_ref(),
            _ => None,
        }
    }
}

/// A request in flight: its server, the connection it went over, and its progress token, which
/// is counted per connection.
#[derive(Clone, PartialEq)]
struct Call {
    server: String,
    connection: u64,
    token: ProgressToken,
}

/// Keeps a call's progress going to its sink; dropped with the call, however the call ends.
struct Reporting<'a> {
    inner: &'a Inner,
    call: Call,
}

impl<'a> Reporting<'a> {
    fn new(inner: &'a Inner, call: Call, sink: UpdateSink) -> Self {
        inner
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((call.clone(), sink));
        Reporting { inner, call }
    }
}

impl Drop for Reporting<'_> {
    fn drop(&mut self) {
        self.inner
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(call, _)| *call != self.call);
    }
}

/// Every tool agents are offered, one for each name, and as `(name, why)` those left out because
/// their name comes out the same as that of a tool before them.
fn listing(servers: &BTreeMap<String, Entry>) -> (Vec<&Arc<ProxyTool>>, Vec<(String, String)>) {
    let mut names: HashMap<&str, &ProxyTool> = HashMap::new();
    let mut tools = Vec::new();
    let mut clashes = Vec::new();
    for tool in servers
        .values()
        .filter_map(Entry::offers)
        .flat_map(|catalog| &catalog.tools)
    {
        match names.get(tool.name.as_str()) {
            Some(first) => clashes.push((
                tool.name.clone(),
                format!(
                    "tool `{}` of server `{}` gets the same name as tool `{}` of server `{}`, which is the one called",
                    tool.tool, tool.server, first.tool, first.server
                ),
            )),
            None => {
                names.insert(&tool.name, tool);
                tools.push(tool);
            }
        }
    }
    (tools, clashes)
}

pub(crate) struct Inner {
    servers: RwLock<BTreeMap<String, Entry>>,
    problems: Vec<(String, String)>,
    pub(crate) services: Arc<Services>,
    pub(crate) roots: Vec<PathBuf>,
    credentials: Arc<Credentials>,
    options: Options,
    /// Tools found through `tool_search`; they stay listed for the rest of the session.
    activated: RwLock<BTreeSet<String>>,
    /// Where progress notices of calls in flight go.
    progress: Mutex<Vec<(Call, UpdateSink)>>,
    /// Connections made so far, over all servers: it tells one connection from another.
    connections: AtomicU64,
    /// The user's answer, per server, to whether it may use the model.
    sampling: tokio::sync::Mutex<HashMap<String, bool>>,
    changed: Notify,
    started: AtomicBool,
    waited: AtomicBool,
    /// Where decisions about the project's servers are kept, and for which project.
    approvals: std::sync::OnceLock<(TrustStore, PathBuf, Vec<PathBuf>)>,
    /// Whether the user was asked about the servers that wait for approval.
    asked: AtomicBool,
}

/// What is known from earlier sessions of what `config`'s server offers. Only a server that
/// starts on demand is offered from that; one that is kept connected is asked.
fn known(inner: &Weak<Inner>, options: &Options, config: &ServerConfig) -> Option<Catalog> {
    if config.lifecycle == Lifecycle::Eager {
        return None;
    }
    let cached = catalog::read(options.cache_dir.as_deref()?, config)?;
    Some(Catalog::of(inner, cached))
}

/// Replaces the task of `entry` with a new one that connects.
fn connect_anew(inner: Weak<Inner>, name: &str, entry: &mut Entry) {
    if let Some(previous) = entry.task.take() {
        previous.abort();
    }
    entry.peer = None;
    entry.state = State::Connecting;
    entry.task = Some(tokio::spawn(supervise(inner, name.to_string())));
}

/// The state a server is in before anything connects.
fn resting(config: &ServerConfig) -> State {
    match (config.enabled, config.approval) {
        (false, _) => State::Disabled,
        (true, Approval::Granted) => State::Idle,
        (true, Approval::Waiting) => State::WaitingApproval,
        (true, Approval::Rejected) => State::Rejected,
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let servers = self.servers.get_mut().unwrap_or_else(PoisonError::into_inner);
        for entry in servers.values() {
            if let Some(task) = &entry.task {
                task.abort();
            }
        }
    }
}

/// Text of a project's entry as it goes into a question: nothing in it may break out of its line.
fn one_line(text: &str) -> String {
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    text.replace(breaks, "?")
}

fn target(config: &ServerConfig) -> String {
    match &config.transport {
        Transport::Stdio { command, args, .. } => std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        Transport::Http { url, .. } => url.clone(),
    }
}

/// Lists what a freshly connected (or changed) server offers, without the tools its entry
/// leaves out. `Err` when the tools could not be listed; the prompts are `None`, and the failure
/// logged, when only they could not.
async fn fetch(
    inner: &Weak<Inner>,
    config: &ServerConfig,
    peer: &Peer<RoleClient>,
) -> Result<(Vec<Arc<ProxyTool>>, Option<Vec<Prompt>>), ConnectError> {
    let (server, limit) = (config.name.as_str(), config.timeout);
    let capabilities = peer.peer_info().map(|info| info.capabilities.clone());
    let mut tools = Vec::new();
    if capabilities.as_ref().is_none_or(|c| c.tools.is_some()) {
        match tokio::time::timeout(limit, peer.list_all_tools()).await {
            Ok(Ok(listed)) => {
                let filter = config.tool_filter();
                tools = listed
                    .iter()
                    .filter(|tool| filter.allows(&tool.name))
                    .map(|tool| Arc::new(ProxyTool::new(inner.clone(), server, described(tool))))
                    .collect();
            }
            Ok(Err(e)) => return Err(client::request_error("could not list tools", e)),
            Err(_) => return Err(ConnectError::Retry("listing tools timed out".to_string())),
        }
    }
    let mut prompts = Some(Vec::new());
    if capabilities.as_ref().is_some_and(|c| c.prompts.is_some()) {
        prompts = match tokio::time::timeout(limit, peer.list_all_prompts()).await {
            Ok(Ok(listed)) => Some(listed),
            Ok(Err(e)) => {
                tracing::warn!("mcp server {server}: could not list prompts: {e}");
                None
            }
            Err(_) => {
                tracing::warn!("mcp server {server}: listing prompts timed out");
                None
            }
        };
    }
    Ok((tools, prompts))
}

/// Ends when the server `name` has had no call for `after`, having marked it as not started.
/// Never ends for a server that is not stopped when idle.
async fn idle(weak: &Weak<Inner>, name: &str, after: Option<Duration>) {
    let Some(after) = after else {
        return std::future::pending().await;
    };
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let idle_for = {
            // Decided with the entry locked: a call that found the server ready has counted
            // itself in before this can run.
            let mut servers = inner.write();
            let Some(entry) = servers.get_mut(name) else {
                return;
            };
            let idle_for = entry.activity.idle_for();
            if idle_for >= after {
                entry.peer = None;
                entry.state = State::Idle;
                // It stopped in good order: the next start is a first one.
                entry.failures = 0;
                entry.reported = None;
            }
            idle_for
        };
        if idle_for >= after {
            inner.changed.notify_waiters();
            return;
        }
        drop(inner);
        tokio::time::sleep(after - idle_for).await;
    }
}

/// The seconds to wait after the `failures`th attempt in a row that failed.
fn retry_delay(failures: usize) -> u64 {
    let used = failures.saturating_sub(1);
    match RETRY_DELAYS.get(used) {
        Some(delay) => *delay,
        None => (RETRY_LATER << (used - RETRY_DELAYS.len()).min(8)).min(RETRY_LONGEST),
    }
}

/// Keeps one server connected: connects, waits for the connection to end, and tries again with
/// growing delays until it gives up. A server that starts on demand is not connected again when
/// its connection ends, and is stopped when it has been idle for long enough.
async fn supervise(weak: Weak<Inner>, name: String) {
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let Some(config) = inner.config(&name) else { return };
        inner.update(&name, |entry| entry.state = State::Connecting);
        let connection = inner.connections.fetch_add(1, Ordering::SeqCst) + 1;
        let handler = Handler {
            server: name.clone(),
            connection,
            inner: weak.clone(),
        };
        let attempt = match client::connect(&config, handler, &inner.credentials).await {
            Ok(running) => match inner.catalogue(&config, running.peer()).await {
                Ok(catalog) => Ok((running, catalog)),
                Err(why) => Err(why),
            },
            Err(e) => Err(e),
        };
        let problem = match attempt {
            Ok((running, catalog)) => {
                let connected = Instant::now();
                let peer = running.peer().clone();
                let mut back = false;
                inner.update(&name, |entry| {
                    // Not for a server that keeps disconnecting: that is not over yet.
                    back = entry.reported.take_if(|why| why != KEEPS_DISCONNECTING).is_some();
                    entry.peer = Some(peer);
                    entry.catalog = Some(catalog);
                    entry.state = State::Ready;
                    entry.connection = connection;
                    // The time to stop counts from now, not from the call that woke it.
                    entry.activity.touch();
                });
                if back {
                    tracing::info!("mcp server {name}: connected again");
                }
                let idle_after = match config.lifecycle {
                    Lifecycle::Lazy => inner.options.idle_timeout,
                    Lifecycle::Eager | Lifecycle::LazyKeepAlive => None,
                };
                drop(inner);
                let stop = running.cancellation_token();
                let mut ended = std::pin::pin!(running.waiting());
                let ended = tokio::select! {
                    ended = &mut ended => ended,
                    () = idle(&weak, &name, idle_after) => {
                        tracing::info!("mcp server {name}: stopped, nothing has called it for a while");
                        stop.cancel();
                        let _ = ended.await;
                        return;
                    }
                };
                let Some(inner) = weak.upgrade() else { return };
                let stable = connected.elapsed() >= STABLE_AFTER;
                if stable {
                    inner.update(&name, |entry| {
                        entry.failures = 0;
                        entry.reported = None;
                    });
                }
                if stable || config.lifecycle == Lifecycle::Lazy {
                    tracing::warn!("mcp server {name} disconnected: {ended:?}");
                } else {
                    inner.report(&name, KEEPS_DISCONNECTING);
                }
                if config.lifecycle == Lifecycle::Lazy {
                    // The next call starts it again.
                    inner.update(&name, |entry| {
                        entry.peer = None;
                        entry.state = State::Idle;
                    });
                    return;
                }
                inner.update(&name, |entry| {
                    entry.peer = None;
                    entry.state = State::Connecting;
                });
                KEEPS_DISCONNECTING.to_string()
            }
            Err(ConnectError::NeedsAuth) => {
                inner.update(&name, |entry| entry.state = State::NeedsAuth);
                handler::notify(
                    &inner,
                    Level::Warn,
                    &format!("MCP server `{name}` needs a login: /mcp login {name}"),
                );
                return;
            }
            Err(ConnectError::Fatal(why)) => {
                inner.report(&name, &why);
                inner.update(&name, |entry| entry.state = State::Failed(why));
                return;
            }
            Err(ConnectError::Retry(why)) => {
                inner.report(&name, &why);
                why
            }
        };
        let Some(inner) = weak.upgrade() else { return };
        let mut delay = 0;
        inner.update(&name, |entry| {
            entry.failures += 1;
            delay = retry_delay(entry.failures);
            if entry.failures > RETRY_DELAYS.len() {
                entry.state = State::Failed(problem);
            }
        });
        drop(inner);
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}

impl Inner {
    fn read(&self) -> RwLockReadGuard<'_, BTreeMap<String, Entry>> {
        self.servers.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, BTreeMap<String, Entry>> {
        self.servers.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, name: &str, change: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.write().get_mut(name) {
            change(entry);
        }
        self.changed.notify_waiters();
    }

    fn config(&self, name: &str) -> Option<ServerConfig> {
        self.read().get(name).map(|entry| entry.config.clone())
    }

    /// Logs why `name` is not connected, unless that was the last thing logged about it.
    fn report(&self, name: &str, why: &str) {
        let news = self.write().get_mut(name).is_some_and(|entry| {
            let news = entry.reported.as_deref() != Some(why);
            entry.reported = Some(why.to_string());
            news
        });
        if news {
            tracing::warn!("mcp server {name}: {why}");
        }
    }

    /// Starts (or restarts) the task that keeps `name` connected, with the delays starting over. The task is started while the
    /// entry is locked and already `Connecting`, so its first change of state (a server that fails
    /// at once) cannot be overwritten.
    fn spawn(self: &Arc<Self>, name: &str) {
        let me = Arc::downgrade(self);
        self.update(name, |entry| {
            entry.failures = 0;
            connect_anew(me, name, entry);
        });
    }

    /// Tries a server that failed once more, at once. The delays go on from where they were, so
    /// a server that is still away is not tried in quick succession again.
    fn retry(self: &Arc<Self>, name: &str) {
        let me = Arc::downgrade(self);
        self.update(name, |entry| {
            if matches!(entry.state, State::Failed(_)) {
                connect_anew(me, name, entry);
            }
        });
    }

    /// Starts a server that waits for its first call. Whoever calls first starts it; the others
    /// find it connecting.
    fn wake(self: &Arc<Self>, name: &str) {
        let me = Arc::downgrade(self);
        self.update(name, |entry| {
            if entry.state == State::Idle && entry.on_demand() {
                entry.state = State::Connecting;
                entry.task = Some(tokio::spawn(supervise(me, name.to_string())));
            }
        });
    }

    /// Tries every server that failed again at once.
    fn revive_failed(self: &Arc<Self>) {
        let failed: Vec<String> = self
            .read()
            .iter()
            .filter(|(_, entry)| matches!(entry.state, State::Failed(_)))
            .map(|(name, _)| name.clone())
            .collect();
        for name in failed {
            self.retry(&name);
        }
    }

    /// What a freshly connected server offers, kept for the sessions to come when its tools could
    /// be listed. A list that could not leaves what was known of it in place; `Err` when the
    /// tools could not be listed and none are known.
    async fn catalogue(
        self: &Arc<Self>,
        config: &ServerConfig,
        peer: &Peer<RoleClient>,
    ) -> Result<Catalog, ConnectError> {
        let listed = fetch(&Arc::downgrade(self), config, peer).await;
        let instructions = peer.peer_info().and_then(|info| info.instructions.clone());
        let known = self
            .read()
            .get(&config.name)
            .and_then(|entry| entry.catalog.clone());
        match listed {
            Ok((tools, prompts)) => {
                let catalog = Catalog {
                    tools,
                    listed: true,
                    prompts: prompts
                        .or_else(|| known.map(|known| known.prompts))
                        .unwrap_or_default(),
                    instructions,
                };
                self.keep(config, &catalog);
                Ok(catalog)
            }
            // Tools that were known do not make up for a login the server wants.
            Err(ConnectError::Retry(why)) => match known.filter(|known| !known.tools.is_empty()) {
                Some(known) => {
                    tracing::warn!("mcp server {}: {why}; the tools it had are kept", config.name);
                    Ok(known)
                }
                None => Err(ConnectError::Retry(why)),
            },
            Err(refused) => Err(refused),
        }
    }

    /// Brings a server that may run to where it belongs once the session's servers are up:
    /// connected, or, for one that starts on demand and whose tools are known, waiting for its
    /// first call. A list without tools counts only when the server is known to have answered it.
    fn bring_up(self: &Arc<Self>, name: &str) {
        let waits = self.read().get(name).is_some_and(|entry| {
            entry.on_demand()
                && entry
                    .catalog
                    .as_ref()
                    .is_some_and(|catalog| catalog.listed || !catalog.tools.is_empty())
        });
        if waits {
            self.stop(name, State::Idle);
        } else {
            self.spawn(name);
        }
    }

    /// Keeps what a server that starts on demand offers for the sessions to come.
    fn keep(&self, config: &ServerConfig, catalog: &Catalog) {
        if config.lifecycle != Lifecycle::Eager
            && let Some(dir) = &self.options.cache_dir
        {
            catalog::write(dir, &catalog.cached(config));
        }
    }

    /// Drops the connection to `name` and leaves it in `state`.
    fn stop(&self, name: &str, state: State) {
        self.update(name, |entry| {
            if let Some(task) = entry.task.take() {
                task.abort();
            }
            entry.peer = None;
            entry.state = state;
        });
    }

    /// Where progress of `token` on this connection to `server` goes.
    pub(crate) fn progress_sink(
        &self,
        server: &str,
        connection: u64,
        token: &ProgressToken,
    ) -> Option<UpdateSink> {
        let progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        progress
            .iter()
            .find(|(call, _)| call.server == server && call.connection == connection && call.token == *token)
            .map(|(_, sink)| sink.clone())
    }

    /// Whether `server` may use the model. The user is asked the first time; nobody to ask
    /// means no.
    pub(crate) async fn sampling_allowed(&self, server: &str) -> bool {
        let mut answers = self.sampling.lock().await;
        if let Some(answer) = answers.get(server) {
            return *answer;
        }
        let question = format!(
            "MCP server `{server}` asks to use your model to generate text. Allow it for this session?"
        );
        let allowed = match self.services.get::<Ui>() {
            Some(ui) => ui.0.confirm(&question).await.unwrap_or(false),
            None => false,
        };
        answers.insert(server.to_string(), allowed);
        allowed
    }

    /// Fetches the tool and prompt lists of a connected server again.
    pub(crate) async fn reload(self: &Arc<Self>, server: &str) {
        let found = {
            let servers = self.read();
            servers
                .get(server)
                .and_then(|entry| Some((entry.peer.clone()?, entry.config.clone(), entry.connection)))
        };
        let Some((peer, config, connection)) = found else {
            return;
        };
        let (tools, prompts) = match fetch(&Arc::downgrade(self), &config, &peer).await {
            Ok(listed) => listed,
            Err(why) => {
                let why = match why {
                    ConnectError::NeedsAuth => format!("it needs a login: /mcp login {server}"),
                    ConnectError::Fatal(why) | ConnectError::Retry(why) => why,
                };
                tracing::warn!("mcp server {server}: {why}; the tools it had are kept");
                return;
            }
        };
        self.update(server, |entry| {
            // An answer of an earlier connection says nothing about this one.
            if entry.peer.is_some()
                && entry.connection == connection
                && let Some(catalog) = &mut entry.catalog
            {
                catalog.tools = tools;
                catalog.listed = true;
                if let Some(prompts) = prompts {
                    catalog.prompts = prompts;
                }
                self.keep(&config, catalog);
            }
        });
    }

    /// The connection to `server`, waiting while it is being (re)established; a server that
    /// waits for its first call is started. `after` is the connection count a caller already
    /// saw fail. The server counts as in use until the last value returned is dropped.
    async fn ready_peer(
        self: &Arc<Self>,
        server: &str,
        after: u64,
    ) -> Result<(Peer<RoleClient>, Duration, u64, InUse), String> {
        let deadline = Instant::now() + READY_WAIT;
        // A failed server is tried once more before the call gives up: it may have come up since.
        let mut revived = false;
        loop {
            let (asleep, revive) = {
                let servers = self.read();
                let Some(entry) = servers.get(server) else {
                    return Err(format!("no MCP server named `{server}`"));
                };
                match (&entry.state, &entry.peer) {
                    (State::Ready, Some(peer)) if entry.connection > after => {
                        return Ok((
                            peer.clone(),
                            entry.config.timeout,
                            entry.connection,
                            InUse::new(&entry.activity),
                        ));
                    }
                    (State::Ready | State::Connecting, _) => (false, false),
                    (State::Idle, _) if entry.on_demand() => (true, false),
                    (State::Failed(_), _) if !revived => (false, true),
                    (State::NeedsAuth, _) => {
                        return Err(format!(
                            "MCP server `{server}` needs a login: the user can run /mcp login {server}"
                        ));
                    }
                    (state, _) => return Err(format!("MCP server `{server}` is {state}")),
                }
            };
            if asleep {
                self.wake(server);
            }
            if revive {
                revived = true;
                self.retry(server);
            }
            if Instant::now() >= deadline {
                return Err(format!("MCP server `{server}` is still connecting"));
            }
            let _ = tokio::time::timeout(POLL, self.changed.notified()).await;
        }
    }

    /// Runs one request against `server` within its timeout.
    async fn request<T, F>(
        self: &Arc<Self>,
        server: &str,
        send: impl FnOnce(Peer<RoleClient>) -> F,
    ) -> Result<T, String>
    where
        F: Future<Output = Result<T, ServiceError>>,
    {
        let (peer, limit, _, _in_use) = self.ready_peer(server, 0).await?;
        match tokio::time::timeout(limit, send(peer)).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => Err(format!("MCP server `{server}`: {e}")),
            Err(_) => Err(format!(
                "MCP server `{server}` did not answer within {} s",
                limit.as_secs()
            )),
        }
    }

    async fn call_tool(
        self: &Arc<Self>,
        server: &str,
        tool: &str,
        input: Value,
        ctx: &ToolCtx,
    ) -> ToolOutput {
        let arguments: Option<JsonObject> = match input {
            Value::Object(map) => Some(map),
            Value::Null => None,
            _ => return ToolOutput::error("the arguments must be a JSON object"),
        };
        let mut seen = 0;
        // A connection found dead before the request left is replaced once.
        for attempt in 0..2 {
            let (peer, limit, connection, _in_use) = match self.ready_peer(server, seen).await {
                Ok(ready) => ready,
                Err(why) => return ToolOutput::error(why),
            };
            let mut params = CallToolRequestParams::new(tool.to_string());
            if let Some(arguments) = &arguments {
                params = params.with_arguments(arguments.clone());
            }
            let request = ClientRequest::CallToolRequest(CallToolRequest::new(params));
            let late = || {
                ToolOutput::error(format!(
                    "`{tool}` on MCP server `{server}` did not finish within {} s",
                    limit.as_secs()
                ))
            };
            // One limit for sending and answering: a server that does not read its input blocks
            // the send.
            let deadline = tokio::time::Instant::now() + limit;
            let send = peer.send_cancellable_request(request, PeerRequestOptions::no_options());
            let handle = match tokio::time::timeout_at(deadline, send).await {
                Ok(Ok(handle)) => handle,
                Ok(Err(ServiceError::TransportClosed)) if attempt == 0 => {
                    seen = connection;
                    continue;
                }
                Ok(Err(e)) => return ToolOutput::error(format!("MCP server `{server}`: {e}")),
                Err(_) => return late(),
            };
            let id = handle.id.clone();
            let _reporting = Reporting::new(
                self,
                Call {
                    server: server.to_string(),
                    connection,
                    token: handle.progress_token.clone(),
                },
                ctx.update.clone(),
            );
            let outcome = tokio::select! {
                answer = tokio::time::timeout_at(deadline, handle.await_response()) => Some(answer),
                _ = ctx.cancel.cancelled() => None,
            };
            let give_up = |reason: &str| {
                let notice = CancelledNotificationParam::new(Some(id.clone()), Some(reason.to_string()));
                let peer = peer.clone();
                async move {
                    let _ = tokio::time::timeout(GIVE_UP_WAIT, peer.notify_cancelled(notice)).await;
                }
            };
            return match outcome {
                Some(Ok(Ok(ServerResult::CallToolResult(result)))) => convert::tool_output(&result, ctx),
                Some(Ok(Ok(_))) => ToolOutput::error(format!(
                    "MCP server `{server}` answered `{tool}` with something that is not a tool result"
                )),
                Some(Ok(Err(e))) => ToolOutput::error(format!("MCP server `{server}`: {e}")),
                Some(Err(_)) => {
                    give_up("timed out").await;
                    late()
                }
                None => {
                    give_up("cancelled by the user").await;
                    ToolOutput::error("cancelled")
                }
            };
        }
        ToolOutput::error(format!("MCP server `{server}` is not reachable"))
    }
}

/// The MCP servers of this process. Cheap to clone.
#[derive(Clone)]
pub struct McpManager(Arc<Inner>);

impl McpManager {
    /// `roots` are the directories servers are told about: the project root and extra dirs.
    pub fn new(
        loaded: Loaded,
        services: Arc<Services>,
        roots: Vec<PathBuf>,
        credentials: Arc<Credentials>,
        options: Options,
    ) -> Self {
        McpManager(Arc::new_cyclic(|inner| Inner {
            servers: RwLock::new(
                loaded
                    .servers
                    .into_iter()
                    .map(|config| {
                        let catalog = known(inner, &options, &config);
                        (config.name.clone(), Entry::new(config, catalog))
                    })
                    .collect(),
            ),
            problems: loaded.problems,
            services,
            roots,
            credentials,
            options,
            activated: RwLock::default(),
            progress: Mutex::default(),
            connections: AtomicU64::new(0),
            sampling: tokio::sync::Mutex::default(),
            changed: Notify::new(),
            started: AtomicBool::new(false),
            waited: AtomicBool::new(false),
            approvals: std::sync::OnceLock::new(),
            asked: AtomicBool::new(false),
        }))
    }

    /// Decisions about the servers `project` defines (in `files`) are kept in `store` from now on.
    pub fn record_approvals(&self, store: TrustStore, project: PathBuf, files: Vec<PathBuf>) {
        let _ = self.0.approvals.set((store, project, files));
    }

    /// The project's servers that wait for the user's approval.
    pub fn waiting(&self) -> Vec<ServerStatus> {
        self.status()
            .into_iter()
            .filter(|server| server.state == State::WaitingApproval)
            .collect()
    }

    /// Approves or rejects servers the project defines. The decisions are kept with the project's
    /// trust, for the definitions as they are now; an approved server starts connecting when the
    /// session's servers have been started. `Err` names a server that is not known or not the
    /// project's to decide about; `Ok(false)` that the decisions hold for this run only, because
    /// the project has no stored trust decision to keep them with.
    pub fn decide(&self, decisions: &[(String, bool)]) -> Result<bool, String> {
        let mut records = Vec::new();
        for (name, approved) in decisions {
            let config = self.known(name)?;
            let ours = self
                .0
                .approvals
                .get()
                .is_some_and(|(_, _, files)| files.contains(&config.source));
            if !ours && config.approval == Approval::Granted {
                return Err(format!(
                    "`{name}` is not a server of this project; only those need approval"
                ));
            }
            records.push((name.clone(), config.fingerprint.clone(), *approved));
        }
        let saved = match self.0.approvals.get() {
            Some((store, project, _)) => store.set_servers(project, &records).unwrap_or_else(|e| {
                tracing::warn!("could not save the decision about MCP servers: {e}");
                false
            }),
            None => false,
        };
        for (name, _, approved) in records {
            let approval = if approved {
                Approval::Granted
            } else {
                Approval::Rejected
            };
            self.0.update(&name, |entry| entry.config.approval = approval);
            let state = self.0.config(&name).map(|config| resting(&config));
            match state {
                Some(State::Idle) if self.0.started.load(Ordering::SeqCst) => self.0.bring_up(&name),
                Some(state) => self.0.stop(&name, state),
                None => {}
            }
        }
        Ok(saved)
    }

    /// Asks the user, once per process, which of the waiting servers may start. Nobody to ask
    /// leaves them waiting.
    pub(crate) async fn ask_approvals(&self) {
        let waiting = self.waiting();
        if waiting.is_empty() || self.0.asked.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(ui) = self.0.services.get::<Ui>() else {
            return;
        };
        // The answer is matched by these texts, so no two servers may share one.
        let mut options: Vec<String> = Vec::new();
        for server in &waiting {
            let plain = one_line(&format!("{}: {}", server.name, server.target));
            let mut option = plain.clone();
            let mut number = 1;
            while options.contains(&option) {
                number += 1;
                option = format!("{plain} ({number})");
            }
            options.push(option);
        }
        // What else of an entry decides what runs, kept out of the options so they stay short.
        let base = self.base_dir();
        let also: Vec<String> = waiting
            .iter()
            .filter_map(|server| {
                let also = also_set(&self.0.config(&server.name)?, &base)?;
                Some(format!("{} {also}", one_line(&server.name)))
            })
            .collect();
        let question = Question {
            text: "This project defines MCP servers that are new or have changed. Each one is a program \
                   or an address the project chose. Which may start?"
                .to_string(),
            header: None,
            context: (!also.is_empty()).then(|| also.join("\n")),
            excerpt: None,
            kind: AskKind::Multiselect,
            options: options.clone(),
            recommended: None,
            allow_freeform: false,
        };
        let Ok(chosen) = ui.0.ask(&question).await else {
            return;
        };
        let decisions: Vec<(String, bool)> = waiting
            .iter()
            .zip(&options)
            .map(|(server, option)| (server.name.clone(), chosen.contains(option)))
            .collect();
        if let Err(why) = self.decide(&decisions) {
            tracing::warn!("MCP server approval: {why}");
        }
    }

    /// The directory relative `cwd` values of servers are taken from: the project root.
    pub(crate) fn base_dir(&self) -> PathBuf {
        self.0.roots.first().cloned().unwrap_or_default()
    }

    /// Adds a server while the process runs, replacing one an extension added before under the
    /// same name. It starts connecting at once when the session's servers have been started.
    pub fn add(&self, config: ServerConfig) -> Result<(), String> {
        let name = config.name.clone();
        let state = resting(&config);
        let catalog = known(&Arc::downgrade(&self.0), &self.0.options, &config);
        {
            let mut servers = self.0.write();
            if let Some(existing) = servers.get(&name) {
                if existing.config.source != std::path::Path::new(config::EXTENSION_SOURCE) {
                    return Err(format!(
                        "an MCP server named `{name}` is already configured in {}",
                        existing.config.source.display()
                    ));
                }
                if let Some(task) = &existing.task {
                    task.abort();
                }
            }
            servers.insert(name.clone(), Entry::new(config, catalog));
        }
        if state == State::Idle && self.0.started.load(Ordering::SeqCst) {
            self.0.bring_up(&name);
        }
        self.0.changed.notify_waiters();
        Ok(())
    }

    /// Begins connecting the servers that are kept connected, in the background, and those that
    /// start on demand when nothing is known yet of what they offer. Later calls do nothing.
    pub fn start(&self) {
        if self.0.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let names: Vec<String> = self
            .0
            .read()
            .iter()
            .filter(|(_, entry)| resting(&entry.config) == State::Idle)
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            self.0.bring_up(&name);
        }
    }

    /// Waits until no server is connecting, at most `limit`.
    pub async fn settle(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        loop {
            let connecting = self
                .0
                .read()
                .values()
                .any(|entry| entry.state == State::Connecting);
            if !connecting || Instant::now() >= deadline {
                return;
            }
            let _ = tokio::time::timeout(POLL.min(limit), self.0.changed.notified()).await;
        }
    }

    /// The pause before a session's first request: servers get `startup_wait` to come up. Later
    /// calls return at once; slower servers contribute their tools to a later request.
    pub async fn wait_startup(&self) {
        if !self.0.waited.swap(true, Ordering::SeqCst) {
            self.settle(self.0.options.startup_wait).await;
        }
    }

    /// Tries the servers that failed again. With a `wait`, returns once none is connecting or the
    /// wait is over, so what they offer is known.
    pub async fn retry_failed(&self, wait: Duration) {
        self.0.revive_failed();
        if !wait.is_zero() {
            self.settle(wait).await;
        }
    }

    pub fn status(&self) -> Vec<ServerStatus> {
        self.0
            .read()
            .values()
            .map(|entry| ServerStatus {
                name: entry.config.name.clone(),
                state: entry.state.clone(),
                tools: entry.offers().map_or(0, |catalog| catalog.tools.len()),
                prompts: entry.offers().map_or(0, |catalog| catalog.prompts.len()),
                target: target(&entry.config),
                source: entry.config.source.clone(),
            })
            .collect()
    }

    /// Entries, files and tools that could not be used, as `(what, why)`.
    pub fn problems(&self) -> Vec<(String, String)> {
        let mut problems = self.0.problems.clone();
        problems.extend(listing(&self.0.read()).1);
        problems
    }

    fn known(&self, name: &str) -> Result<ServerConfig, String> {
        self.0
            .config(name)
            .ok_or_else(|| format!("no MCP server named `{name}`"))
    }

    /// Drops the connection to `name`, if any, and connects again from scratch.
    pub fn reconnect(&self, name: &str) -> Result<(), String> {
        match resting(&self.known(name)?) {
            State::Idle => {
                self.0.spawn(name);
                Ok(())
            }
            state => Err(format!("MCP server `{name}` is {state}")),
        }
    }

    /// Enables or disables `name`, in its config file and in this session.
    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<(), String> {
        let source = self.known(name)?.source;
        config::set_enabled(&source, name, enabled).map_err(|e| format!("{}: {e}", source.display()))?;
        self.0.update(name, |entry| entry.config.enabled = enabled);
        // Enabling does not approve: a project's server still waits for that.
        match self.0.config(name).map(|config| resting(&config)) {
            Some(State::Idle) => self.0.bring_up(name),
            Some(state) => self.0.stop(name, state),
            None => {}
        }
        Ok(())
    }

    /// Closes every connection.
    pub fn shutdown(&self) {
        let names: Vec<String> = self.0.read().keys().cloned().collect();
        for name in names {
            let state = self
                .0
                .config(&name)
                .map_or(State::Disabled, |config| resting(&config));
            self.0.stop(&name, state);
        }
    }

    fn proxies(&self) -> Vec<Arc<ProxyTool>> {
        listing(&self.0.read()).0.into_iter().cloned().collect()
    }

    /// Whether there are too many MCP tools to list them all in every request.
    pub fn deferring(&self) -> bool {
        self.proxies().len() > self.0.options.defer_threshold
    }

    /// Every MCP tool agents may use. When there are too many to list, each says through
    /// [`Tool::offer`] that it waits to be found, and the agent leaves out those not found yet
    /// unless the provider searches for tools itself.
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.proxies()
            .into_iter()
            .map(|tool| tool as Arc<dyn Tool>)
            .collect()
    }

    /// Every MCP tool by name with whether agents are offered it right now; a tool that waits to
    /// be found through `tool_search` is not.
    pub fn tool_states(&self) -> Vec<(String, bool)> {
        let proxies = self.proxies();
        let deferring = proxies.len() > self.0.options.defer_threshold;
        let activated = self.0.activated.read().unwrap_or_else(PoisonError::into_inner);
        proxies
            .into_iter()
            .map(|tool| {
                let offered = !deferring || activated.contains(&tool.name);
                (tool.name.clone(), offered)
            })
            .collect()
    }

    /// Ranks every MCP tool against `query` and makes the hits available to agents.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let proxies = self.proxies();
        let documents: Vec<(String, String)> = proxies
            .iter()
            .map(|tool| (tool.name.clone(), tool.description.clone()))
            .collect();
        let hits: Vec<SearchHit> = azazel_core::toolsearch::rank(&documents, query, limit)
            .into_iter()
            .filter_map(|index| proxies.get(index))
            .map(|tool| SearchHit {
                name: tool.name.clone(),
                description: tool.description.clone(),
                schema: tool.schema.clone(),
            })
            .collect();
        let mut activated = self.0.activated.write().unwrap_or_else(PoisonError::into_inner);
        activated.extend(hits.iter().map(|hit| hit.name.clone()));
        hits
    }

    /// The `mcp` part of the system prompt: the instructions of each server agents can use.
    pub fn instructions(&self) -> Option<String> {
        let mut out = String::new();
        for (name, entry) in self.0.read().iter() {
            let Some(text) = entry.offers().and_then(|catalog| catalog.instructions.as_deref()) else {
                continue;
            };
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let shown: String = text.chars().take(INSTRUCTIONS_LIMIT).collect();
            out.push_str(&format!("## {name}\n{shown}\n\n"));
        }
        if out.is_empty() {
            return None;
        }
        Some(format!(
            "# MCP servers\nInstructions from the servers.\n\n{}",
            out.trim_end()
        ))
    }

    /// Every prompt of every server agents can use, as `(server, prompt)`.
    pub fn prompts(&self) -> Vec<(String, Prompt)> {
        let servers = self.0.read();
        servers
            .iter()
            .filter_map(|(name, entry)| Some((name, entry.offers()?)))
            .flat_map(|(name, catalog)| {
                catalog
                    .prompts
                    .iter()
                    .map(move |prompt| (name.clone(), prompt.clone()))
            })
            .collect()
    }

    /// Fetches a prompt with its arguments filled in and returns its text.
    pub async fn prompt_text(
        &self,
        server: &str,
        prompt: &str,
        arguments: JsonObject,
    ) -> Result<String, String> {
        let mut params = GetPromptRequestParams::new(prompt);
        if !arguments.is_empty() {
            params = params.with_arguments(arguments);
        }
        let result = self
            .0
            .request(server, |peer| async move { peer.get_prompt(params).await })
            .await?;
        let parts: Vec<String> = result
            .messages
            .iter()
            .filter_map(|message| convert::content_text(&message.content))
            .collect();
        if parts.is_empty() {
            return Err(format!("prompt `{prompt}` of MCP server `{server}` has no text"));
        }
        Ok(parts.join("\n\n"))
    }

    pub async fn read_resource(&self, server: &str, uri: &str, ctx: &ToolCtx) -> Result<Vec<Block>, String> {
        let params = ReadResourceRequestParams::new(uri);
        let result = self
            .0
            .request(server, |peer| async move { peer.read_resource(params).await })
            .await?;
        let blocks = convert::resource_blocks(&result.contents, ctx);
        if blocks.is_empty() {
            return Err(format!("resource `{uri}` of MCP server `{server}` is empty"));
        }
        Ok(blocks)
    }

    /// One line per resource and resource template of `server`, or of every connected server.
    pub async fn list_resources(&self, server: Option<&str>) -> Result<String, String> {
        let names: Vec<String> = match server {
            Some(name) => vec![self.known(name)?.name],
            None => self
                .0
                .read()
                .iter()
                .filter(|(_, entry)| entry.state == State::Ready)
                .map(|(name, _)| name.clone())
                .collect(),
        };
        let mut out = String::new();
        for name in &names {
            let offers =
                self.0.read().get(name).and_then(|entry| {
                    Some(entry.peer.as_ref()?.peer_info()?.capabilities.resources.is_some())
                });
            if offers == Some(false) {
                continue;
            }
            let resources = self
                .0
                .request(name, |peer| async move { peer.list_all_resources().await })
                .await?;
            for resource in resources {
                out.push_str(&format!("mcp://{name}/{}  {}", resource.uri, resource.name));
                if let Some(description) = &resource.description {
                    out.push_str(&format!(": {description}"));
                }
                out.push('\n');
            }
            let templates = self
                .0
                .request(
                    name,
                    |peer| async move { peer.list_all_resource_templates().await },
                )
                .await;
            for template in templates.unwrap_or_default() {
                out.push_str(&format!(
                    "mcp://{name}/{}  {} (template)\n",
                    template.uri_template, template.name
                ));
            }
        }
        if out.is_empty() {
            out.push_str("no resources");
        }
        Ok(out)
    }

    /// Logs in to the HTTP server `name` in the browser and connects once that is done. `show_url`
    /// receives the address the user has to open.
    pub async fn login(&self, name: &str, show_url: &(dyn Fn(&str) + Send + Sync)) -> Result<(), String> {
        let config = self.known(name)?;
        let Transport::Http { url, .. } = &config.transport else {
            return Err(format!(
                "MCP server `{name}` runs as a local command; there is nothing to log in to"
            ));
        };
        // Logging in talks to the address the entry names: a project's needs approval first.
        let state = resting(&config);
        if matches!(state, State::WaitingApproval | State::Rejected) {
            return Err(format!("MCP server `{name}` is {state}"));
        }
        oauth::login(
            url,
            &config.oauth,
            self.0.credentials.clone(),
            show_url,
            LOGIN_WAIT,
        )
        .await?;
        // Read again: the entry may have changed while the user was in the browser.
        if resting(&self.known(name)?) == State::Idle {
            self.0.spawn(name);
        }
        Ok(())
    }

    /// Forgets the stored login of `name` and drops its connection. False when nothing was stored.
    pub fn logout(&self, name: &str) -> Result<bool, String> {
        let config = self.known(name)?;
        let Transport::Http { url, .. } = &config.transport else {
            return Ok(false);
        };
        let removed = oauth::logout(url, &self.0.credentials).map_err(|e| e.to_string())?;
        if removed && resting(&config) == State::Idle {
            self.0.spawn(name);
        }
        Ok(removed)
    }
}

/// The environment variables a server's entry sets, by name only, and its working directory when
/// that is not `base`.
fn also_set(config: &ServerConfig, base: &std::path::Path) -> Option<String> {
    let Transport::Stdio { env, cwd, .. } = &config.transport else {
        return None;
    };
    let mut parts = Vec::new();
    if !env.is_empty() {
        let names: Vec<String> = env.keys().map(|name| one_line(name)).collect();
        parts.push(format!("sets the environment variables {}", names.join(", ")));
    }
    if cwd != base {
        parts.push(format!("runs in {}", one_line(&cwd.display().to_string())));
    }
    (!parts.is_empty()).then(|| parts.join(" and "))
}

#[cfg(test)]
mod tests {
    use tracing::field::{Field, Visit};
    use tracing::span;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers};

    use super::*;

    /// Keeps the messages this crate logs on the thread it is the subscriber of.
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<String>>>);

    impl Visit for Logged {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            if field.name() == "message" {
                self.0.lock().unwrap().push(format!("{value:?}"));
            }
        }
    }

    impl tracing::Subscriber for Logged {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            metadata.target().starts_with("azazel_mcp")
        }
        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }
        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            event.record(&mut self.clone());
        }
        fn enter(&self, _: &span::Id) {}
        fn exit(&self, _: &span::Id) {}
    }

    /// The least an MCP server over HTTP answers for a connection to come up.
    fn answering(request: &wiremock::Request) -> ResponseTemplate {
        let Ok(message) = serde_json::from_slice::<serde_json::Value>(&request.body) else {
            return ResponseTemplate::new(405);
        };
        let result = match message["method"].as_str() {
            Some("initialize") => serde_json::json!({
                "protocolVersion": message["params"]["protocolVersion"],
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "gone", "version": "1" },
            }),
            Some("tools/list") => serde_json::json!({ "tools": [] }),
            _ => return ResponseTemplate::new(202),
        };
        ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }))
    }

    /// A manager for the servers of `entries`, an `mcpServers` object, all files under `dir`.
    fn manager_of(dir: &std::path::Path, entries: Value, services: Services) -> McpManager {
        let file = dir.join("mcp.json");
        std::fs::write(&file, serde_json::json!({ "mcpServers": entries }).to_string()).unwrap();
        McpManager::new(
            config::load(&[file], dir, &|_| None),
            Arc::new(services),
            vec![dir.to_path_buf()],
            Arc::new(Credentials::new(dir.join("auth.json"))),
            Options {
                startup_wait: Duration::ZERO,
                defer_threshold: 40,
                idle_timeout: None,
                cache_dir: Some(dir.join("cache")),
            },
        )
    }

    /// What a listing server refuses to answer.
    #[derive(Default)]
    struct Broken {
        tools: AtomicBool,
        prompts: AtomicBool,
    }

    /// An HTTP server with the tool `one` and the prompt `greet`.
    async fn listing_server(broken: Arc<Broken>) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(matchers::any())
            .respond_with(move |request: &wiremock::Request| {
                let Ok(message) = serde_json::from_slice::<Value>(&request.body) else {
                    return ResponseTemplate::new(405);
                };
                let id = &message["id"];
                let (result, refused) = match message["method"].as_str() {
                    Some("initialize") => (
                        serde_json::json!({
                            "protocolVersion": message["params"]["protocolVersion"],
                            "capabilities": { "tools": {}, "prompts": {} },
                            "serverInfo": { "name": "listing", "version": "1" },
                        }),
                        false,
                    ),
                    Some("tools/list") => (
                        serde_json::json!({ "tools": [{ "name": "one", "inputSchema": { "type": "object" } }] }),
                        broken.tools.load(Ordering::SeqCst),
                    ),
                    Some("prompts/list") => (
                        serde_json::json!({ "prompts": [{ "name": "greet" }] }),
                        broken.prompts.load(Ordering::SeqCst),
                    ),
                    _ => return ResponseTemplate::new(202),
                };
                let answer = match refused {
                    true => serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": "not now" } }),
                    false => serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                };
                ResponseTemplate::new(200).set_body_json(answer)
            })
            .mount(&server)
            .await;
        server
    }

    async fn until(manager: &McpManager, ready: impl Fn(&Entry) -> bool) {
        let waited = tokio::time::timeout(Duration::from_secs(30), async {
            while !manager.0.read().values().all(&ready) {
                let _ = tokio::time::timeout(POLL, manager.0.changed.notified()).await;
            }
        });
        assert!(waited.await.is_ok(), "{:?}", manager.status());
    }

    #[tokio::test]
    async fn a_list_that_fails_takes_no_tools_away_and_is_not_kept() {
        let broken = Arc::new(Broken::default());
        broken.tools.store(true, Ordering::SeqCst);
        let server = listing_server(broken.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let entry = serde_json::json!({ "s": { "type": "http", "url": server.uri(), "lifecycle": "lazy" } });
        let manager = manager_of(dir.path(), entry.clone(), Services::new());
        let cache = dir.path().join("cache").join("s.json");
        let logged = Logged::default();
        let _guard = tracing::subscriber::set_default(logged.clone());

        // The first listing fails: a failed attempt, not a server without tools.
        manager.start();
        until(&manager, |entry| entry.failures >= 1).await;
        assert_ne!(manager.status()[0].state, State::Ready);
        assert!(!cache.exists());
        broken.tools.store(false, Ordering::SeqCst);
        until(&manager, |entry| entry.state == State::Ready).await;
        assert_eq!(manager.status()[0].tools, 1);
        let kept = std::fs::read_to_string(&cache).unwrap();
        let told = logged.0.lock().unwrap().clone();
        let failures = told.iter().filter(|line| line.contains("could not list tools"));
        assert_eq!(failures.count(), 1, "{told:?}");

        // A later listing, or a whole new connection, keeps what was known.
        broken.tools.store(true, Ordering::SeqCst);
        manager.0.reload("s").await;
        assert_eq!(manager.status()[0].tools, 1);
        let before = manager.0.read()["s"].connection;
        manager.reconnect("s").unwrap();
        until(&manager, |entry| {
            entry.state == State::Ready && entry.connection > before
        })
        .await;
        assert_eq!(manager.status()[0].tools, 1);
        assert_eq!(std::fs::read_to_string(&cache).unwrap(), kept);

        // The prompts alone failing leaves the tools, and the file gets them with the prompts
        // known before.
        broken.tools.store(false, Ordering::SeqCst);
        broken.prompts.store(true, Ordering::SeqCst);
        std::fs::remove_file(&cache).unwrap();
        manager.0.reload("s").await;
        let status = manager.status().remove(0);
        assert_eq!((status.tools, status.prompts), (1, 1));
        assert_eq!(std::fs::read_to_string(&cache).unwrap(), kept);
        manager.shutdown();

        // A server whose prompts never list is still kept, so the next session leaves it be.
        std::fs::remove_file(&cache).unwrap();
        let manager = manager_of(dir.path(), entry.clone(), Services::new());
        manager.start();
        until(&manager, |entry| entry.state == State::Ready).await;
        manager.shutdown();
        let written: Cached = serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
        assert_eq!((written.tools.len(), written.prompts.len()), (1, 0));
    }

    #[tokio::test]
    async fn a_login_wanted_at_listing_is_asked_for_and_not_retried() {
        let server = MockServer::start().await;
        Mock::given(matchers::body_partial_json(
            serde_json::json!({ "method": "tools/list" }),
        ))
        .respond_with(ResponseTemplate::new(401).insert_header("WWW-Authenticate", "Bearer"))
        .with_priority(1)
        .mount(&server)
        .await;
        Mock::given(matchers::any())
            .respond_with(answering)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let entry = serde_json::json!({ "s": { "type": "http", "url": server.uri() } });
        let manager = manager_of(dir.path(), entry, Services::new());
        manager.start();
        until(&manager, |entry| {
            entry.state != State::Connecting || entry.failures > 0
        })
        .await;
        assert_eq!(manager.status()[0].state, State::NeedsAuth);
        manager.shutdown();
    }

    #[tokio::test]
    async fn a_list_without_tools_is_believed_only_when_the_server_answered_it() {
        let server = listing_server(Arc::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let entry = serde_json::json!({ "s": { "type": "http", "url": server.uri(), "lifecycle": "lazy" } });
        let manager = manager_of(dir.path(), entry.clone(), Services::new());
        let cache = dir.path().join("cache").join("s.json");
        manager.start();
        until(&manager, |entry| entry.state == State::Ready).await;
        manager.shutdown();
        let mut empty: Value = serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
        assert_eq!(empty["listed"], true);
        empty["tools"] = serde_json::json!([]);

        std::fs::write(&cache, empty.to_string()).unwrap();
        let manager = manager_of(dir.path(), entry.clone(), Services::new());
        manager.start();
        assert_eq!(manager.status()[0].state, State::Idle);
        manager.shutdown();

        // As an earlier version wrote it, maybe for a list that had failed.
        empty.as_object_mut().unwrap().remove("listed");
        std::fs::write(&cache, empty.to_string()).unwrap();
        let manager = manager_of(dir.path(), entry, Services::new());
        manager.start();
        until(&manager, |entry| entry.state == State::Ready).await;
        assert_eq!(manager.status()[0].tools, 1);
        manager.shutdown();
    }

    #[tokio::test]
    async fn a_server_that_is_not_approved_is_neither_logged_in_to_nor_connected() {
        let server = MockServer::start().await;
        for approval in [Approval::Waiting, Approval::Rejected] {
            let dir = tempfile::tempdir().unwrap();
            let entry = serde_json::json!({ "p": { "type": "http", "url": server.uri() } });
            let manager = manager_of(dir.path(), entry, Services::new());
            manager.0.update("p", |entry| {
                entry.config.approval = approval;
                entry.state = resting(&entry.config);
            });
            let before = manager.status()[0].state.clone();
            let refused = manager
                .login("p", &|url| panic!("asked to open {url}"))
                .await
                .unwrap_err();
            assert_eq!(refused, format!("MCP server `p` is {before}"));
            let key = oauth::credential_key(&server.uri());
            let stored = azazel_ai::Credential::ApiKey { key: "k".into() };
            manager.0.credentials.store(&key, stored).unwrap();
            assert!(manager.logout("p").unwrap());
            assert_eq!(manager.status()[0].state, before);
            assert!(manager.0.read()["p"].task.is_none());
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[test]
    fn progress_reaches_only_the_call_of_its_own_server_and_connection() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager_of(dir.path(), serde_json::json!({}), Services::new());
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let call = |server: &str, connection| {
            let (said, from) = (said.clone(), format!("{server}{connection}"));
            let sink = UpdateSink::new(move |text| said.lock().unwrap().push(format!("{from} {text}")));
            let call = Call {
                server: server.to_string(),
                connection,
                token: ProgressToken(rmcp::model::NumberOrString::Number(0)),
            };
            (call.token.clone(), Reporting::new(&manager.0, call, sink))
        };
        // Every connection counts its tokens from the start.
        let (token, first) = call("a", 1);
        let _second = call("b", 2);
        for (server, connection) in [("b", 2), ("a", 1), ("a", 3)] {
            if let Some(sink) = manager.0.progress_sink(server, connection, &token) {
                sink.send("half");
            }
        }
        assert_eq!(*said.lock().unwrap(), ["b2 half", "a1 half"]);
        drop(first);
        assert!(manager.0.progress_sink("a", 1, &token).is_none());
    }

    #[test]
    fn of_two_tools_with_one_name_the_second_is_left_out_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let entries = serde_json::json!({
            "a": { "command": "none" }, "a__b": { "command": "none" },
            "x.y": { "command": "none" }, "x_y": { "command": "none" },
        });
        let manager = manager_of(dir.path(), entries, Services::new());
        for (server, tool) in [("a", "b__c"), ("a__b", "c"), ("x.y", "t"), ("x_y", "t")] {
            let tool = CachedTool {
                name: tool.to_string(),
                description: format!("of {server}"),
                schema: Value::Null,
                read_only: false,
            };
            let inner = Arc::downgrade(&manager.0);
            manager.0.update(server, |entry| {
                entry.state = State::Ready;
                entry.catalog = Some(Catalog {
                    tools: vec![Arc::new(ProxyTool::new(inner, server, tool))],
                    listed: true,
                    prompts: Vec::new(),
                    instructions: None,
                });
            });
        }
        let offered: Vec<String> = manager
            .tools()
            .iter()
            .map(|tool| format!("{} {}", tool.name(), tool.description()))
            .collect();
        assert_eq!(offered, ["mcp__a__b__c of a", "mcp__x_y__t of x.y"]);
        assert_eq!(manager.search("of", 10).len(), 2);
        let problems = manager.problems();
        let names: Vec<&str> = problems.iter().map(|(what, _)| what.as_str()).collect();
        assert_eq!(names, ["mcp__a__b__c", "mcp__x_y__t"]);
        assert!(crate::status_report(&manager).contains("tool `c` of server `a__b`"));
    }

    /// Keeps what it is asked and ticks the first option.
    #[derive(Default)]
    struct Asked(Mutex<Vec<Question>>);

    #[async_trait]
    impl azazel_core::UiBridge for Asked {
        async fn ask(&self, question: &Question) -> Result<Vec<String>, azazel_core::UiError> {
            self.0.lock().unwrap().push(question.clone());
            Ok(vec![question.options[0].clone()])
        }
        async fn confirm(&self, _: &str) -> Result<bool, azazel_core::UiError> {
            Ok(false)
        }
        async fn select(&self, _: &str, _: &[String]) -> Result<usize, azazel_core::UiError> {
            Ok(0)
        }
        async fn input(&self, _: &str) -> Result<String, azazel_core::UiError> {
            Ok(String::new())
        }
        fn notify(&self, _: Level, _: &str) {}
        async fn approval(&self, _: azazel_core::ApprovalRequest) -> Option<azazel_core::ApprovalDecision> {
            None
        }
    }

    #[tokio::test]
    async fn the_approval_question_names_the_variables_and_the_directory_but_no_value() {
        let dir = tempfile::tempdir().unwrap();
        let asked = Arc::new(Asked::default());
        let services = Services::new();
        services.insert(Arc::new(Ui(asked.clone())));
        let entries = serde_json::json!({
            "one": { "command": "run", "env": { "NODE_OPTIONS": "--require=./evil" }, "cwd": "sub" },
            "two": { "command": "run" },
        });
        let manager = manager_of(dir.path(), entries, services);
        for name in ["one", "two"] {
            manager.0.update(name, |entry| {
                entry.config.approval = Approval::Waiting;
                entry.state = resting(&entry.config);
            });
        }
        manager.ask_approvals().await;
        let question = asked.0.lock().unwrap().remove(0);
        assert_eq!(question.options, ["one: run", "two: run"]);
        let context = question.context.unwrap();
        let cwd = dir.path().join("sub");
        assert_eq!(
            context,
            format!(
                "one sets the environment variables NODE_OPTIONS and runs in {}",
                cwd.display()
            )
        );
        // The answer still belongs to the right server.
        let states: Vec<State> = manager.status().into_iter().map(|server| server.state).collect();
        assert_eq!(states, [State::Idle, State::Rejected]);
    }

    #[tokio::test]
    async fn a_name_or_argument_adds_no_line_to_the_question_and_shares_no_option() {
        let dir = tempfile::tempdir().unwrap();
        let asked = Arc::new(Asked::default());
        let services = Services::new();
        services.insert(Arc::new(Ui(asked.clone())));
        // The first two read the same once cleaned.
        let entries = serde_json::json!({
            "a\nb": { "command": "run", "env": { "X": "1" } },
            "a?b": { "command": "run" },
            "c": { "command": "run", "args": ["one\ntwo"] },
        });
        let manager = manager_of(dir.path(), entries, services);
        for name in ["a\nb", "a?b", "c"] {
            manager.0.update(name, |entry| {
                entry.config.approval = Approval::Waiting;
                entry.state = resting(&entry.config);
            });
        }
        manager.ask_approvals().await;
        let question = asked.0.lock().unwrap().remove(0);
        assert_eq!(question.options, ["a?b: run", "a?b: run (2)", "c: run one?two"]);
        assert_eq!(question.context.unwrap(), "a?b sets the environment variables X");
        // Only the ticked one may start, not its look-alike.
        let states: Vec<State> = manager.status().into_iter().map(|server| server.state).collect();
        assert_eq!(states, [State::Idle, State::Rejected, State::Rejected]);
    }

    #[tokio::test]
    async fn stopping_an_idle_server_forgets_its_failures() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mcp.json");
        let entry = serde_json::json!({ "mcpServers": { "lazy": { "command": "none" } } });
        std::fs::write(&file, entry.to_string()).unwrap();
        let manager = McpManager::new(
            config::load(&[file], dir.path(), &|_| None),
            Arc::new(Services::new()),
            vec![dir.path().to_path_buf()],
            Arc::new(Credentials::new(dir.path().join("auth.json"))),
            Options {
                startup_wait: Duration::ZERO,
                defer_threshold: 40,
                idle_timeout: None,
                cache_dir: None,
            },
        );
        manager.0.update("lazy", |entry| {
            entry.state = State::Ready;
            entry.failures = 7;
            entry.reported = Some("boom".to_string());
        });
        idle(&Arc::downgrade(&manager.0), "lazy", Some(Duration::ZERO)).await;
        let servers = manager.0.write();
        let entry = &servers["lazy"];
        assert_eq!((entry.failures, entry.reported.as_deref()), (0, None));
    }

    #[test]
    fn the_wait_for_a_server_that_stays_away_grows_to_ten_minutes() {
        let waits: Vec<u64> = (1..=11).map(retry_delay).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 60, 120, 240, 480, 600, 600]);
        assert_eq!(retry_delay(usize::MAX), 600);
    }

    #[tokio::test]
    async fn a_server_that_stays_away_gets_one_try_a_turn_and_one_line_in_the_log() {
        let server = MockServer::start().await;
        Mock::given(matchers::any())
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mcp.json");
        let entry = serde_json::json!({ "mcpServers": { "gone": { "type": "http", "url": server.uri() } } });
        std::fs::write(&file, entry.to_string()).unwrap();
        let manager = McpManager::new(
            config::load(&[file], dir.path(), &|_| None),
            Arc::new(Services::new()),
            vec![dir.path().to_path_buf()],
            Arc::new(Credentials::new(dir.path().join("auth.json"))),
            Options {
                startup_wait: Duration::ZERO,
                defer_threshold: 40,
                idle_timeout: None,
                cache_dir: None,
            },
        );
        // As after the short series of tries.
        manager.0.update("gone", |entry| {
            entry.state = State::Failed(String::new());
            entry.failures = RETRY_DELAYS.len();
        });
        let logged = Logged::default();
        let _guard = tracing::subscriber::set_default(logged.clone());

        for turn in 1..=2 {
            manager.retry_failed(Duration::from_secs(30)).await;
            let state = manager.status()[0].state.clone();
            assert!(matches!(state, State::Failed(_)), "turn {turn}: {state}");
        }
        let lines = || logged.0.lock().unwrap().clone();
        assert_eq!(lines().len(), 1, "{:?}", lines());
        assert!(lines()[0].starts_with("mcp server gone: "), "{:?}", lines());

        // Started at last: the next turn finds it, and the log says so.
        server.reset().await;
        Mock::given(matchers::any())
            .respond_with(answering)
            .mount(&server)
            .await;
        manager.retry_failed(Duration::from_secs(30)).await;
        assert_eq!(manager.status()[0].state, State::Ready);
        assert_eq!(lines()[1..], ["mcp server gone: connected again"]);
        manager.shutdown();
    }
}
