//! One background session (`azazel host`): a session that serves the RPC protocol on a local
//! socket instead of standard input and output, and goes on working while nobody is connected.
//!
//! The session itself is the one of `azazel rpc` ([`crate::rpc::serve_lines`]). This module
//! stands between it and the clients:
//!
//! - every event frame is appended to `<home>/run/<id>.log`, for `azazel logs` and for a client
//!   that attaches later;
//! - any number of clients are attached (`attach`): the commands of each reach the session, each
//!   is answered on its own connection, and all of them are sent the session's frames. A client
//!   that attaches is told where the session stands (the reply being written, the tools that
//!   run, what waits) before the frames that follow. Any connection may send `stop`;
//! - approvals and questions wait until some client answers them, and are closed on the other
//!   clients once one has; those raised while nobody is attached are sent to the next client;
//! - `<home>/run/<id>.json` says what the session is doing, for `azazel ps`.
//!
//! The process ends on `stop`, or when the session has had nothing to do and no client for
//! `idle` (ten minutes unless `azazel host` was told otherwise). When it is killed instead, its
//! entry stays, and `azazel attach` starts it again on the same session: a run that was cut
//! short is then gone on with (`[session] resume_runs`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use azazel_core::{Attended, Event, Level};
use azazel_protocol::{
    Attached, Command, Frame, MessageRow, Queued, Replay, Request, Response, RunningTool, Snapshot, State,
    Streaming, UiRequest,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::app::{Active, App};
use crate::attention::{Attention, Kind};
use crate::detach::socket::{self, Accept, Listener};
use crate::print::{EXIT_FAILED, EXIT_OK};
use crate::rpc::browser::{self, Browser};
use crate::rpc::{self, Waiting};
use crate::running::{self, Entry, Lock};
use crate::schedule::Scheduler;
use crate::schedule::triggers::{self, Dispatch};

/// The ids of the commands the host itself sends the session. Their responses stay here.
const STATE_ID: &str = "azazel-host:state";
const PROMPT_ID: &str = "azazel-host:prompt";
/// How often the host looks at whether its entry is out of date and whether it has been idle
/// for long enough to end.
const TICK: Duration = Duration::from_millis(500);
const LEAD: &str = "lead";
/// The member of a command's id, as the session sees it, that names the connection the command
/// came on. Two clients may number their commands alike; the session answers each as the host
/// renamed it.
const CONN: &str = "azazel-host:conn";
/// How many messages of the conversation a client that attaches is told.
const TAIL: usize = 20;
/// The most bytes of conversation the `snapshot.tail` of an attach holds. Messages are taken from
/// the newest back and the first that would pass the bound is left out with the older ones.
const TAIL_BYTES: usize = 256 * 1024;
/// The most bytes of the log one attach replays, taken from its end; a client that asked for more
/// is told `gap`. A replay is queued in memory until the client has read it.
const REPLAY_MAX: u64 = 8 * 1024 * 1024;
/// A log longer than this is trimmed while nobody is attached and the lead is idle...
const LOG_TRIM_AT: u64 = 64 * 1024 * 1024;
/// ...to its newest frames of about this many bytes.
const LOG_KEEP: u64 = 16 * 1024 * 1024;
/// How many named inputs are remembered, to take one that is sent again only once.
const NAMED: usize = 256;

pub struct Options {
    /// The id the session is listed under.
    pub id: String,
    /// How long to stay with nothing to do and nobody attached.
    pub idle: Duration,
    /// The first message.
    pub prompt: Option<String>,
    /// The name whoever started the session gave the first message.
    pub request_id: Option<String>,
    /// The options the process was started with that one started in its place is to have.
    pub carried: Vec<String>,
}

/// What a connection's reader tells the host.
enum Msg {
    Line { conn: u64, line: String },
    Gone { conn: u64 },
}

/// Input that is said to the clients, and logged, once the session has taken it.
struct Echo {
    kind: &'static str,
    text: String,
    request_id: Option<String>,
}

/// A request to the user that may still wait for its answer.
struct Pending {
    request_id: String,
    line: String,
}

/// What is in flight, as the frames so far say: what a client that attaches now has missed
/// and cannot read from the session file.
#[derive(Default)]
pub(crate) struct Live {
    /// The lead is between the start and the end of a run.
    pub(crate) busy: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) streaming: Vec<Streaming>,
    pub(crate) tools: Vec<(RunningTool, Instant)>,
    pub(crate) queue: VecDeque<Queued>,
}

impl Live {
    /// Takes in an event frame.
    pub(crate) fn on_frame(&mut self, kind: &str, frame: &Value) {
        let agent = frame["agent"].as_str().unwrap_or_default();
        let lead = agent == LEAD;
        match kind {
            "agent_start" if lead => {
                self.busy = true;
                self.last_error = None;
                // The run is the answer to the oldest input that starts one; input that
                // steers starts one only when nothing else waits.
                let at = self.queue.iter().position(|queued| queued.kind != "steer");
                self.queue.remove(at.unwrap_or(0));
            }
            // Input that steers is taken up between two requests.
            "turn_start" if lead && frame["turn"].as_u64().is_some_and(|turn| turn > 1) => {
                self.queue.retain(|queued| queued.kind != "steer");
            }
            "message_start" => {
                self.streaming.retain(|reply| reply.agent != agent);
                self.streaming.push(Streaming {
                    agent: agent.to_string(),
                    ..Streaming::default()
                });
            }
            "stream" => {
                let Some(reply) = self.streaming.iter_mut().find(|reply| reply.agent == agent) else {
                    return;
                };
                let delta = frame["event"]["delta"].as_str().unwrap_or_default();
                match frame["event"]["type"].as_str() {
                    Some("text_delta") => reply.text.push_str(delta),
                    Some("thinking_delta") => reply.thinking.push_str(delta),
                    _ => {}
                }
            }
            // The whole queue, after a client changed it (or the terminal did).
            "queue" => {
                self.queue = serde_json::from_value(frame["queue"].clone()).unwrap_or_default();
            }
            "message_end" | "rule" | "retry" => self.streaming.retain(|reply| reply.agent != agent),
            "tool_start" => self.tools.push((
                RunningTool {
                    agent: agent.to_string(),
                    call_id: frame["call_id"].as_str().unwrap_or_default().to_string(),
                    name: frame["name"].as_str().unwrap_or_default().to_string(),
                    input: frame["input"].clone(),
                    elapsed_ms: 0,
                },
                Instant::now(),
            )),
            "tool_end" => self
                .tools
                .retain(|(tool, _)| !(tool.agent == agent && frame["call_id"] == tool.call_id.as_str())),
            "idle" | "failed" => {
                self.streaming.retain(|reply| reply.agent != agent);
                self.tools.retain(|(tool, _)| tool.agent != agent);
                if lead {
                    self.busy = false;
                    if kind == "failed" {
                        self.last_error = frame["error"].as_str().map(str::to_string);
                    }
                }
            }
            _ => {}
        }
    }
}

struct Host {
    app: Arc<App>,
    entry: Entry,
    log: File,
    /// The size of the log.
    log_len: u64,
    /// Where the last line of the log starts: the `at` of the last frame logged.
    last_at: Option<u64>,
    /// How much of the log the clients so far have been sent.
    seen: u64,
    /// Command lines on their way to the session; `None` once the session is told to end.
    input: Option<mpsc::UnboundedSender<String>>,
    waiting: Arc<Waiting>,
    /// What each open connection is written, by connection.
    conns: HashMap<u64, mpsc::UnboundedSender<String>>,
    /// How many pictures of the agents' browser wait to be written to each connection: one that
    /// is behind is sent no more until it has caught up.
    pictures: HashMap<u64, Arc<browser::Pictures>>,
    /// The agents' browser, as the clients see it. Its pictures and states go to the clients
    /// only: they are not frames of the session, and are neither logged nor replayed.
    browser: Option<Arc<Browser>>,
    /// What tells each client that has used the browser about it.
    pumps: HashMap<u64, tokio::task::JoinHandle<()>>,
    /// The connections that are clients of the session, and the process each said it is.
    attached: BTreeMap<u64, Option<u32>>,
    /// Which of them are programs (a trigger, a schedule) with nobody behind them.
    automated: HashSet<u64>,
    /// The attached clients that are people, for the loop guard, which stops a run only while
    /// nobody is attached.
    attended: Arc<Attended>,
    pending: Vec<Pending>,
    live: Live,
    /// Where in the log the lead's run in progress begins: at the input that started it.
    run_start: Option<u64>,
    /// Where in the log the input that has not started its run yet stands.
    input_at: Option<u64>,
    /// The named input that went through here, the last [`NAMED`]: one sent again is said once.
    named: VecDeque<String>,
    /// Input sent to the session whose answer is not in yet, by connection and id: it is said to
    /// the others only when the session takes it.
    echoes: Vec<(u64, String, Echo)>,
    /// The `at` the last frame was stamped with; see [`next_at`].
    last_stamp: Option<u64>,
    /// A `get_state` of the host's own has not been answered yet.
    state_asked: bool,
    /// Something happened that the entry may not say yet.
    stale: bool,
    /// `stop` was asked for: the session ends as soon as the lead has nothing to do.
    stopping: bool,
    idle: Duration,
    /// Since when the session has had nothing to do and nobody attached.
    quiet_since: Option<Instant>,
    attention: Attention,
}

fn now() -> String {
    jiff::Timestamp::now().to_string()
}

/// The session `azazel bg` and `/bg` start: `azazel host` serves it until it is stopped.
pub async fn run(app: Arc<App>, active: Active, options: Options) -> u8 {
    let home = app.paths.home.clone();
    let id = options.id;
    azazel_core::process::die_with(std::process::id());
    // Everything that can fail does so before the session starts work.
    let prepared = (|| -> Result<(Lock, Listener, String, File), String> {
        running::create_run_dir(&home).map_err(|e| format!("cannot create the run directory: {e}"))?;
        let alive = Lock::acquire(&running::host_lock(&home, &id))
            .map_err(|e| format!("cannot lock the background session: {e}"))?
            .ok_or_else(|| format!("a background session `{id}` is already running"))?;
        let name = socket::name_for(&home, &id).map_err(|e| format!("cannot place the socket: {e}"))?;
        let listener = socket::listen(&name).map_err(|e| format!("cannot listen on {name}: {e}"))?;
        let log = File::options()
            .create(true)
            .append(true)
            .open(running::log_file(&home, &id))
            .map_err(|e| format!("cannot write the log: {e}"))?;
        Ok((alive, listener, name, log))
    })();
    let (alive, listener, socket_name, log) = match prepared {
        Ok(prepared) => prepared,
        Err(e) => {
            eprintln!("azazel: {e}");
            running::note_failure(&home, &id, &e);
            app.finish(&active).await;
            return EXIT_FAILED;
        }
    };
    // Before the entry is written: from then on others know the process and may ask it to end, which
    // without a handler would kill it and leave the entry behind.
    let terminated = terminations();
    let entry = Entry {
        id: id.clone(),
        pid: std::process::id(),
        session_id: active.session.id(),
        session_file: active.session.path(),
        cwd: app.paths.cwd.clone(),
        name: active.session.name(),
        started: now(),
        socket: socket_name.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        state: "idle".to_string(),
        cost_usd: None,
        mode: Some(app.permissions.mode().to_string()),
        args: options.carried,
        interrupted_at: None,
        last_error: None,
        agents: 0,
    };
    // A run the last process of this session did not finish is gone on with.
    let resume = options.prompt.is_none()
        && app.config.session.resume_runs
        && active.session.interrupted_run(None).is_some();
    let (input, commands) = mpsc::unbounded_channel::<String>();
    let (lines, frames) = mpsc::unbounded_channel::<Option<String>>();
    let waiting = Arc::new(Waiting::default());
    // Ids go on from the highest this session's log holds: a late answer to a request of the
    // process before must not answer one of this process.
    waiting.continue_after(last_request_number(&running::log_file(&home, &id)));
    let log_len = log.metadata().map(|meta| meta.len()).unwrap_or(0);
    let last_at = last_line_start(&running::log_file(&home, &id), log_len);
    let attended = Arc::new(Attended::default());
    app.registry.services.insert(attended.clone());
    let mut host = Host {
        attention: Attention::new(
            azazel_tui::term::Caps::detect(&|_| None),
            app.config.notify.clone(),
        ),
        app: app.clone(),
        entry,
        log,
        log_len,
        last_at,
        seen: log_len,
        input: Some(input),
        waiting: waiting.clone(),
        conns: HashMap::new(),
        pictures: HashMap::new(),
        browser: Browser::of(&app.registry.services),
        pumps: HashMap::new(),
        attached: BTreeMap::new(),
        attended,
        automated: HashSet::new(),
        pending: Vec::new(),
        live: Live::default(),
        run_start: None,
        input_at: None,
        named: VecDeque::new(),
        echoes: Vec::new(),
        last_stamp: None,
        state_asked: false,
        stale: false,
        stopping: false,
        idle: options.idle,
        quiet_since: None,
    };
    if let Some(prompt) = options.prompt {
        host.entry.state = "working".to_string();
        host.user_input(None, "prompt", &prompt, options.request_id.as_deref());
        let mut command = json!({ "id": PROMPT_ID, "type": "prompt", "text": prompt });
        if let Some(request_id) = options.request_id {
            host.take_name(&request_id);
            command["request_id"] = json!(request_id);
        }
        host.send(command);
    } else if resume {
        host.entry.state = "working".to_string();
        host.send(json!({ "id": PROMPT_ID, "type": "continue_run" }));
    }
    // Follow-ups the process before this one had not yet handed to the lead.
    let kept: Vec<Queued> = std::fs::read_to_string(running::queue_file(&home, &id))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    for queued in kept {
        host.user_input(None, "follow_up", &queued.text, Some(&queued.id));
        host.take_name(&queued.id);
        host.send(json!({
            "id": "azazel-host:requeue", "type": "follow_up", "text": queued.text, "request_id": queued.id
        }));
    }
    if let Err(e) = host.entry.write(&home) {
        let e = format!("cannot write the entry of the background session: {e}");
        eprintln!("azazel: {e}");
        running::note_failure(&home, &id, &e);
        app.finish(&active).await;
        return EXIT_FAILED;
    }
    host.settle();
    let watched = triggers::watch_app(&app);
    let commands = futures::stream::unfold(commands, |mut commands| async {
        let line = commands.recv().await?;
        Some((line, commands))
    });
    tokio::join!(
        rpc::serve_lines(app, active, commands, lines, waiting, Arc::default()),
        host.serve(listener, frames, watched, terminated),
    );
    let _ = std::fs::remove_file(running::entry_file(&home, &id));
    let _ = std::fs::remove_file(running::queue_file(&home, &id));
    // A named pipe goes with the listener; a socket file may be left when the listener was
    // displaced.
    #[cfg(unix)]
    let _ = std::fs::remove_file(&socket_name);
    drop(alive);
    EXIT_OK
}

/// A message each time the process is asked to end: SIGTERM on Unix, Ctrl+Break or the console
/// closing on Windows.
fn terminations() -> mpsc::UnboundedReceiver<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::spawn(async move {
            while term.recv().await.is_some() {
                let _ = tx.send(());
            }
        });
    }
    #[cfg(windows)]
    if let (Ok(mut brk), Ok(mut close)) = (
        tokio::signal::windows::ctrl_break(),
        tokio::signal::windows::ctrl_close(),
    ) {
        tokio::spawn(async move {
            loop {
                tokio::select! { _ = brk.recv() => {}, _ = close.recv() => {} }
                let _ = tx.send(());
            }
        });
    }
    rx
}

/// Whether a `ui_request` frame asks for an answer.
fn asks(frame: &Value) -> bool {
    frame["kind"] != "notify"
}

impl Host {
    async fn serve(
        &mut self,
        listener: Listener,
        mut frames: mpsc::UnboundedReceiver<Option<String>>,
        watched: Option<(Arc<Scheduler>, mpsc::UnboundedReceiver<triggers::Event>)>,
        mut terminated: mpsc::UnboundedReceiver<()>,
    ) {
        let (reports, mut msgs) = mpsc::unbounded_channel::<Msg>();
        // The triggers of the project (`azazel schedule add --on …`), watched while this
        // session runs.
        let (scheduler, mut happened) = watched.unzip();
        let mut connections = 0u64;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                // What the session wrote is logged before anything a client asks next.
                biased;
                frame = frames.recv() => match frame {
                    Some(Some(line)) => self.on_frame(line),
                    // The session has ended.
                    _ => break,
                },
                Some(msg) = msgs.recv() => match msg {
                    Msg::Line { conn, line } => self.on_line(conn, &line),
                    Msg::Gone { conn } => self.gone(conn),
                },
                accepted = listener.accept() => match accepted {
                    Ok(stream) => {
                        connections += 1;
                        self.connect(connections, stream, reports.clone());
                    }
                    Err(e) => {
                        tracing::warn!("a connection to the background session failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
                Some(event) = async { happened.as_mut()?.recv().await } => {
                    if let Some(scheduler) = &scheduler {
                        self.on_trigger(scheduler, event).await;
                    }
                }
                _ = tick.tick() => self.on_tick(),
                Some(()) = terminated.recv() => self.terminate(),
            }
        }
    }

    /// The process was asked to end (SIGTERM, Ctrl+Break, the console closing): what `stop` with
    /// `now` does, so the session is written and the entry removed.
    fn terminate(&mut self) {
        self.stopping = true;
        self.send(json!({ "type": "abort" }));
        self.refresh();
    }

    /// A trigger happened: its prompt goes to the lead, after what the lead is doing, or to a
    /// background session of its own.
    async fn on_trigger(&mut self, scheduler: &Scheduler, event: triggers::Event) {
        let (schedule, text) = match event {
            triggers::Event::Fire { schedule, text } => (schedule, text),
            triggers::Event::Note(note) => return self.announce(Level::Warn, note),
        };
        match triggers::dispatch(scheduler, &schedule, &text).await {
            Dispatch::Done(line) => self.announce(Level::Info, line),
            Dispatch::Here if self.input.is_none() => {}
            Dispatch::Here => {
                self.user_input(None, "prompt", &text, None);
                self.send(json!({ "id": PROMPT_ID, "type": "prompt", "text": text }));
                self.refresh();
            }
        }
    }

    /// Says something to whoever listens to the session: its clients and its hooks.
    fn announce(&self, level: Level, text: String) {
        let bus = self.app.registry.bus.clone();
        tokio::spawn(async move {
            let mut event = Event::Notification { level, text };
            bus.emit(&mut event).await;
        });
    }

    /// Hands the session a command of the host's own.
    fn send(&self, command: Value) {
        self.send_line(command.to_string());
    }

    fn send_line(&self, line: String) {
        if let Some(input) = &self.input {
            let _ = input.send(line);
        }
    }

    /// Tells the session to end; the host follows when it has.
    fn shutdown(&mut self) {
        self.input = None;
    }

    /// Writes a line to one connection.
    fn to(&self, conn: u64, line: String) {
        if let Some(lines) = self.conns.get(&conn) {
            let _ = lines.send(line);
        }
    }

    /// Writes a line to every client but `except`.
    fn to_clients(&self, line: &str, except: Option<u64>) {
        for conn in self.attached.keys().filter(|conn| Some(**conn) != except) {
            self.to(*conn, line.to_string());
        }
    }

    fn respond(&self, conn: u64, id: Value, outcome: Result<Value, String>) {
        let response = match outcome {
            Ok(data) => Response::ok(id, data),
            Err(error) => Response::err(id, error),
        };
        if let (Some(lines), Ok(line)) = (
            self.conns.get(&conn),
            serde_json::to_string(&Frame::Response(response)),
        ) {
            let _ = lines.send(line);
        }
    }

    fn log(&mut self, line: &str) {
        match writeln!(self.log, "{line}") {
            Ok(()) => {
                self.last_at = Some(self.log_len);
                self.log_len += line.len() as u64 + 1;
            }
            Err(e) => {
                tracing::error!("could not write the log of the background session: {e}");
                // The clients were still sent the frame: a page that resumes from it must find
                // that it is the last one.
                self.last_at = at_of(line).or(self.last_at);
            }
        }
    }

    /// What the client on `from` sent the lead, for the log, for the other clients and for
    /// whoever attaches later.
    fn user_input(&mut self, from: Option<u64>, kind: &str, text: &str, request_id: Option<&str>) {
        let frame = Frame::UserInput {
            kind: kind.to_string(),
            text: text.to_string(),
            agent: None,
            request_id: request_id.map(str::to_string),
        };
        let frame = serde_json::to_value(&frame).map(|frame| self.stamped(frame));
        if !self.live.busy {
            self.input_at.get_or_insert(self.log_len);
        }
        self.live.queue.push_back(Queued {
            id: request_id.map_or_else(|| uuid::Uuid::now_v7().to_string(), str::to_string),
            kind: kind.to_string(),
            text: text.to_string(),
        });
        self.save_queue();
        if let Ok(line) = frame.map(|frame| frame.to_string()) {
            self.log(&line);
            self.to_clients(&line, from);
        }
    }

    /// Gives a frame that is about to be logged its `at`: the byte offset of its line in the
    /// log, which is where a client resumes from after a dropped connection.
    fn stamped(&mut self, mut frame: Value) -> Value {
        frame["at"] = json!(next_at(self.log_len, &mut self.last_stamp));
        frame
    }

    /// Remembers the input named `request_id`; false when it went through before.
    fn take_name(&mut self, request_id: &str) -> bool {
        if self.named.iter().any(|known| known == request_id) {
            return false;
        }
        self.named.push_back(request_id.to_string());
        if self.named.len() > NAMED {
            self.named.pop_front();
        }
        true
    }

    /// The request `request_id` no longer waits: the clients that still show it are told,
    /// `except` the one that answered.
    fn closed(&self, request_id: &str, except: Option<u64>) {
        let frame = Frame::RequestClosed {
            request_id: request_id.to_string(),
        };
        if let Ok(line) = serde_json::to_string(&frame) {
            self.to_clients(&line, except);
        }
    }

    /// Drops the requests whoever asked has stopped waiting for, and says so to the clients.
    fn drop_closed(&mut self) {
        let waiting = self.waiting.clone();
        let (open, closed): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|pending| waiting.is_open(&pending.request_id));
        self.pending = open;
        for pending in closed {
            self.closed(&pending.request_id, None);
        }
    }

    /// Where the session stands, for a client that attaches now.
    fn snapshot(&self) -> Snapshot {
        let tail = self.app.session().map_or_else(Vec::new, |session| {
            let mut rows: Vec<MessageRow> = session.with_branch(|branch| {
                branch
                    .iter()
                    .rev()
                    .filter_map(|entry| match &entry.kind {
                        azazel_core::EntryKind::Message { message } => Some(MessageRow {
                            entry_id: entry.id.clone(),
                            timestamp: entry.timestamp.clone(),
                            message: serde_json::to_value(message).ok()?,
                        }),
                        _ => None,
                    })
                    .take(TAIL)
                    .scan(0usize, |bytes, row| {
                        *bytes += row.message.to_string().len();
                        (*bytes <= TAIL_BYTES).then_some(row)
                    })
                    .collect()
            });
            rows.reverse();
            rows
        });
        Snapshot {
            busy: self.live.busy,
            last_error: self.live.last_error.clone(),
            tail,
            streaming: self.live.streaming.clone(),
            tools: self
                .live
                .tools
                .iter()
                .map(|(tool, since)| RunningTool {
                    elapsed_ms: since.elapsed().as_millis() as u64,
                    ..tool.clone()
                })
                .collect(),
            queue: self.live.queue.iter().cloned().collect(),
            pending: self
                .pending
                .iter()
                .map(|pending| pending.request_id.clone())
                .collect(),
            requests: self
                .pending
                .iter()
                .filter_map(|pending| serde_json::from_str(&pending.line).ok())
                .collect(),
        }
    }

    // ------------------------------------------------------------ the session's frames

    fn on_frame(&mut self, line: String) {
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            return;
        };
        let kind = frame["type"].as_str().unwrap_or_default();
        let of_lead = frame["agent"] == LEAD;
        match kind {
            "response" => match frame["id"].as_str() {
                Some(STATE_ID) => self.on_state(&frame),
                Some(PROMPT_ID) => {
                    if frame["success"] != true {
                        let error =
                            format!("prompt rejected: {}", frame["error"].as_str().unwrap_or_default());
                        self.on_frame(json!({ "type": "failed", "agent": LEAD, "error": error }).to_string());
                    }
                }
                _ => {
                    // The command it answers may have named the session or opened another one.
                    self.stale = true;
                    self.write_mode();
                    self.echoed(&frame);
                    self.to_asker(frame);
                }
            },
            // An answer in the making belongs to the client that asked.
            "btw_delta" => self.to_asker(frame),
            _ => {
                // The line that is logged, sent and kept for a pending request carries its `at`.
                let line = self.stamped(frame.clone()).to_string();
                if of_lead && kind == "agent_start" {
                    self.run_start = Some(self.input_at.take().unwrap_or(self.log_len));
                }
                self.live.on_frame(kind, &frame);
                if matches!(kind, "agent_start" | "turn_start" | "queue") {
                    self.save_queue();
                }
                if of_lead && !self.live.busy {
                    self.run_start = None;
                }
                self.log(&line);
                let request_id = frame["request_id"].as_str().map(str::to_string);
                match (kind, request_id) {
                    ("approval_request", Some(request_id)) => {
                        let text = format!(
                            "{} needs permission to use {}",
                            frame["agent"].as_str().unwrap_or(LEAD),
                            frame["tool"].as_str().unwrap_or("a tool")
                        );
                        self.asked(request_id, line.clone(), &text);
                    }
                    ("ui_request", Some(request_id)) if asks(&frame) => {
                        let text = match serde_json::from_value::<UiRequest>(frame.clone()) {
                            Ok(UiRequest::Ask(asked)) => asked.question,
                            Ok(UiRequest::Form { questions }) => questions
                                .into_iter()
                                .map(|asked| asked.question)
                                .collect::<Vec<_>>()
                                .join(" / "),
                            Ok(UiRequest::Confirm { prompt })
                            | Ok(UiRequest::Select { prompt, .. })
                            | Ok(UiRequest::Input { prompt, .. }) => prompt,
                            Ok(UiRequest::Secrets { purpose, .. }) => format!("credentials: {purpose}"),
                            _ => "a plan is ready for review".to_string(),
                        };
                        self.asked(request_id, line.clone(), &text);
                    }
                    ("agent_start" | "idle" | "failed", _) if of_lead => {
                        if kind != "agent_start" && self.stopping {
                            self.shutdown();
                        }
                        self.refresh();
                    }
                    ("roster", _) => self.stale = true,
                    _ => {}
                }
                self.to_clients(&line, None);
            }
        }
    }

    /// Hands a frame that answers a command to the connection the command came on, under the
    /// id the client gave it.
    fn to_asker(&self, mut frame: Value) {
        let Some(conn) = frame["id"][CONN].as_u64() else {
            return;
        };
        frame["id"] = frame["id"]["id"].take();
        self.to(conn, frame.to_string());
    }

    /// The session answered input a client sent: when it took it, the others are told, and it is
    /// logged and counted as waiting; when it refused it, sending it again must be tried.
    fn echoed(&mut self, response: &Value) {
        let Some(conn) = response["id"][CONN].as_u64() else {
            return;
        };
        let key = response["id"]["id"].to_string();
        let Some(at) = self
            .echoes
            .iter()
            .position(|(from, id, _)| *from == conn && *id == key)
        else {
            return;
        };
        let (_, _, echo) = self.echoes.remove(at);
        if response["success"] != true {
            if let Some(request_id) = echo.request_id {
                self.named.retain(|known| *known != request_id);
            }
        // A prompt the session had run before starts nothing.
        } else if response["data"]["duplicate"] != true {
            self.user_input(Some(conn), echo.kind, &echo.text, echo.request_id.as_deref());
        }
    }

    /// A request to the user went out. With nobody attached, the user is called.
    fn asked(&mut self, request_id: String, line: String, text: &str) {
        self.pending.push(Pending { request_id, line });
        self.refresh();
        if !self.attached.is_empty() {
            return;
        }
        let label = self.entry.name.clone().unwrap_or_else(|| self.entry.id.clone());
        let text = format!("background session {label}: {text}");
        let bus = self.app.registry.bus.clone();
        let announced = text.clone();
        tokio::spawn(async move {
            let mut event = Event::Notification {
                level: Level::Info,
                text: announced,
            };
            bus.emit(&mut event).await;
        });
        // There is no terminal to write to; a notification of the operating system is sent
        // on its own.
        let _ = self.attention.signal(Kind::NeedsYou, &text, None);
    }

    /// Writes the mode to the entry at once when it changed: a restart after a crash must not
    /// come back looser than the last mode a client was told of.
    fn write_mode(&mut self) {
        let mode = self.app.permissions.mode().to_string();
        if self.entry.mode.as_deref() == Some(mode.as_str()) {
            return;
        }
        self.entry.mode = Some(mode);
        if let Err(e) = self.entry.write(&self.app.paths.home) {
            tracing::warn!("could not update the entry of the background session: {e}");
        }
    }

    /// Asks the session where it stands, unless the answer to that is already on its way.
    fn refresh(&mut self) {
        if self.state_asked {
            self.stale = true;
            return;
        }
        self.stale = false;
        self.state_asked = true;
        self.send(json!({ "id": STATE_ID, "type": "get_state" }));
    }

    fn on_state(&mut self, response: &Value) {
        self.state_asked = false;
        let Ok(state) = serde_json::from_value::<State>(response["data"].clone()) else {
            return;
        };
        self.drop_closed();
        let agents = state
            .agents
            .iter()
            .filter(|member| {
                member.id != LEAD
                    && matches!(
                        member.state.as_str(),
                        "queued" | "running" | "waiting for approval"
                    )
            })
            .count() as u32;
        let agents_at_work = agents > 0;
        let mut entry = self.entry.clone();
        entry.state = if !self.pending.is_empty() {
            "waiting for you"
        } else if state.busy || agents_at_work {
            "working"
        } else {
            "idle"
        }
        .to_string();
        // The roster counts the lead; without one the lead's own total is all there is.
        entry.cost_usd = match state.agents.as_slice() {
            [] => state.usage.cost_usd,
            agents => agents
                .iter()
                .filter_map(|member| member.cost_usd)
                .reduce(|a, b| a + b),
        };
        entry.agents = agents;
        entry.last_error = self.live.last_error.clone();
        entry.name = state.name;
        entry.mode = Some(state.mode);
        entry.session_id = state.session_id;
        if !state.session_file.is_empty() {
            entry.session_file = state.session_file.into();
        }
        if entry != self.entry {
            self.entry = entry;
            if let Err(e) = self.entry.write(&self.app.paths.home) {
                tracing::warn!("could not update the entry of the background session: {e}");
            }
        }
        if self.stopping && !state.busy {
            self.shutdown();
        }
        self.settle();
        if self.stale {
            self.refresh();
        }
    }

    /// Notes whether the session has anything to do or anyone to do it for.
    fn settle(&mut self) {
        if self.attached.is_empty() && self.entry.state == "idle" {
            self.quiet_since.get_or_insert_with(Instant::now);
        } else {
            self.quiet_since = None;
        }
    }

    fn on_tick(&mut self) {
        if self.stale {
            self.refresh();
        }
        if self.log_len > LOG_TRIM_AT
            && self.attached.is_empty()
            && !self.live.busy
            && self.live.queue.is_empty()
            && self.pending.is_empty()
        {
            self.trim_log();
        }
        if self.quiet_since.is_some_and(|since| since.elapsed() >= self.idle) {
            self.shutdown();
        }
    }

    // ------------------------------------------------------------ connections

    fn connect(
        &mut self,
        conn: u64,
        stream: interprocess::local_socket::tokio::Stream,
        reports: mpsc::UnboundedSender<Msg>,
    ) {
        let (reader, mut writer) = socket::halves(stream);
        let (lines, mut queued) = mpsc::unbounded_channel::<String>();
        if let Ok(hello) = serde_json::to_string(&rpc::hello()) {
            let _ = lines.send(hello);
        }
        self.conns.insert(conn, lines);
        let pictures = Arc::new(browser::Pictures::default());
        self.pictures.insert(conn, pictures.clone());
        tokio::spawn(async move {
            while let Some(mut line) = queued.recv().await {
                let was_picture = line.starts_with(browser::PICTURE);
                line.push('\n');
                let written = writer.write_all(line.as_bytes()).await.is_ok() && writer.flush().await.is_ok();
                browser::written(&pictures, was_picture);
                if !written {
                    break;
                }
            }
            let _ = writer.shutdown().await;
        });
        tokio::spawn(async move {
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if reports.send(Msg::Line { conn, line }).is_err() {
                    return;
                }
            }
            let _ = reports.send(Msg::Gone { conn });
        });
    }

    fn gone(&mut self, conn: u64) {
        self.conns.remove(&conn);
        self.echoes.retain(|(from, ..)| *from != conn);
        self.pictures.remove(&conn);
        if let Some(pump) = self.pumps.remove(&conn) {
            pump.abort();
        }
        // A client that held the browser and went must not leave the agents waiting.
        if let Some(browser) = &self.browser {
            browser.leave(&browser::holder_of(conn));
        }
        let was_attached = self.attached.remove(&conn).is_some();
        self.automated.remove(&conn);
        self.sync_attended();
        if was_attached && self.attached.is_empty() {
            self.seen = self.log_len;
            self.settle();
        }
    }

    fn on_line(&mut self, conn: u64, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let (id, command) = Request::parse(line);
        let command = match command {
            Ok(Command::Attach {
                pid,
                replay,
                since,
                epoch,
                automated,
            }) => {
                return self.attach(conn, id, pid, replay, since, epoch.as_deref(), automated);
            }
            Ok(Command::Stop { now }) => {
                self.stopping = true;
                if now {
                    self.send(json!({ "type": "abort" }));
                }
                self.respond(conn, id, Ok(Value::Null));
                return self.refresh();
            }
            // A malformed `attach` is told what is wrong with it, not to send it first.
            Err(error) if serde_json::from_str::<Value>(line).is_ok_and(|v| v["type"] == "attach") => {
                return self.respond(conn, id, Err(error));
            }
            _ if !self.attached.contains_key(&conn) => {
                let refused = "send `attach` first: this connection is not a client of the session";
                return self.respond(conn, id, Err(refused.to_string()));
            }
            // The session would say the same; it could not say it to this connection.
            Err(error) => return self.respond(conn, id, Err(error)),
            Ok(mut command) => {
                // The queue names its entries by `request_id`, so a follow-up gets one.
                if let Command::FollowUp {
                    request_id: request_id @ None,
                    ..
                } = &mut command
                {
                    *request_id = Some(uuid::Uuid::now_v7().to_string());
                }
                command
            }
        };
        if browser::is_browser(&command) {
            return self.browser_command(conn, id, command);
        }
        if self.input.is_none() {
            return self.respond(conn, id, Err("the session is ending".to_string()));
        }
        match &command {
            Command::Prompt { text, request_id, .. } => {
                // A named prompt that is sent again starts nothing, so it is not said again.
                let again = request_id.as_ref().is_some_and(|request_id| {
                    !self.take_name(request_id)
                        || self
                            .app
                            .session()
                            .is_some_and(|session| session.request_run(request_id).is_some())
                });
                if !again {
                    self.echoes.push((
                        conn,
                        id.to_string(),
                        Echo {
                            kind: "prompt",
                            text: text.clone(),
                            request_id: request_id.clone(),
                        },
                    ));
                }
            }
            Command::Steer { text, request_id, .. } | Command::FollowUp { text, request_id } => {
                let kind: &'static str = if matches!(command, Command::Steer { .. }) {
                    "steer"
                } else {
                    "follow_up"
                };
                // Input sent again after a dropped connection is taken once.
                let again = request_id
                    .as_ref()
                    .is_some_and(|request_id| !self.take_name(request_id));
                if !again {
                    self.echoes.push((
                        conn,
                        id.to_string(),
                        Echo {
                            kind,
                            text: text.clone(),
                            request_id: request_id.clone(),
                        },
                    ));
                }
            }
            // An answered request no longer waits, on any client.
            Command::ApprovalResponse { request_id, .. } | Command::UiResponse { request_id, .. } => {
                let before = self.pending.len();
                self.pending.retain(|pending| pending.request_id != *request_id);
                if self.pending.len() != before {
                    self.closed(request_id, Some(conn));
                }
                self.stale = true;
            }
            _ => {}
        }
        let renamed = Request {
            id: json!({ CONN: conn, "id": id }),
            command,
        };
        if let Ok(line) = serde_json::to_string(&renamed) {
            self.send_line(line);
        }
    }

    /// A command about the agents' browser: it is served here, not by the session, so that what
    /// it makes the browser send does not become frames of the session.
    fn browser_command(&mut self, conn: u64, id: Value, command: Command) {
        // Only a client that asked for something of the browser is told what it does: the server
        // lets a command of the browser through only to a device that may have it.
        if !self.pumps.contains_key(&conn) {
            self.watch_browser(conn);
        }
        let lines = self.conns.get(&conn).cloned();
        browser::dispatch(
            self.browser.as_ref(),
            browser::holder_of(conn),
            command,
            Box::new(move |outcome| {
                let response = match outcome {
                    Ok(data) => Response::ok(id, data),
                    Err(error) => Response::err(id, error),
                };
                if let (Some(lines), Ok(line)) = (lines, serde_json::to_string(&Frame::Response(response))) {
                    let _ = lines.send(line);
                }
            }),
        );
    }

    /// Starts telling the client on `conn` what the agents' browser does.
    fn watch_browser(&mut self, conn: u64) {
        let (Some(browser), Some(lines), Some(pictures)) = (
            &self.browser,
            self.conns.get(&conn).cloned(),
            self.pictures.get(&conn).cloned(),
        ) else {
            return;
        };
        let pump = browser.pump_to(
            browser::holder_of(conn),
            browser::one_picture_in_flight(pictures, move |line| {
                let _ = lines.send(line);
            }),
        );
        if let Some(old) = self.pumps.insert(conn, pump) {
            old.abort();
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the members of the attach command, one by one"
    )]
    fn attach(
        &mut self,
        conn: u64,
        id: Value,
        pid: Option<u32>,
        replay: Replay,
        since: Option<u64>,
        epoch: Option<&str>,
        automated: bool,
    ) {
        let alone = self.attached.is_empty();
        self.attached.insert(conn, pid);
        if automated {
            self.automated.insert(conn);
        } else {
            self.automated.remove(&conn);
        }
        self.sync_attended();
        self.settle();
        self.drop_closed();
        // The frame a client resumes after must still be in the log, where `since` says, and the
        // numbering it comes from must be this log's: the epoch of a host is its id.
        let resumed = since.filter(|at| epoch.is_none_or(|e| e == self.epoch()) && self.logged_at(*at));
        let gap = since.is_some() && resumed.is_none();
        // A `since` the log does not know is a client that missed something.
        let replay = if gap { Replay::Missed } else { replay };
        let from = match replay {
            _ if resumed.is_some() => resumed.unwrap_or_default(),
            Replay::Missed if alone => self.seen,
            // Somebody was here all along: what this client lacks is the run in progress.
            Replay::Missed => self.run_start.unwrap_or(self.log_len),
            Replay::All => 0,
            Replay::None => self.log_len,
        };
        // A replay is bounded: what is older than the last REPLAY_MAX bytes is a gap.
        let (from, cut) = replay_start(
            &running::log_file(&self.app.paths.home, &self.entry.id),
            from,
            self.log_len,
            REPLAY_MAX,
        );
        let (gap, resumed) = if cut {
            (true, resumed.filter(|at| *at >= from))
        } else {
            (gap, resumed)
        };
        let attached = Attached {
            host: self.entry.id.clone(),
            pid: self.entry.pid,
            session_id: self.entry.session_id.clone(),
            session_file: self.entry.session_file.display().to_string(),
            clients: self.attached.len() as u32,
            snapshot: self.snapshot(),
            cursor: self.log_len,
            gap,
            epoch: Some(self.epoch()),
            last_at: self.last_at,
        };
        self.respond(
            conn,
            id,
            serde_json::to_value(attached).map_err(|e| e.to_string()),
        );
        for line in self.logged(from) {
            // The frame `since` names is the one the client has seen.
            if resumed.is_some_and(|at| at_of(&line) == Some(at)) {
                continue;
            }
            // A request that still waits is sent below; one that was answered is sent here with
            // its closing, so that the history is whole and a client folding frames ends right.
            let request = serde_json::from_str::<Value>(&line).ok().and_then(|frame| {
                let asked =
                    frame["type"] == "approval_request" || (frame["type"] == "ui_request" && asks(&frame));
                asked.then(|| frame["request_id"].as_str().unwrap_or_default().to_string())
            });
            match request {
                Some(request_id) if self.pending.iter().any(|p| p.request_id == request_id) => {}
                Some(request_id) => {
                    self.to(conn, line);
                    if let Ok(closed) = serde_json::to_string(&Frame::RequestClosed { request_id }) {
                        self.to(conn, closed);
                    }
                }
                None => self.to(conn, line),
            }
        }
        for pending in &self.pending {
            // A request the client saw before it dropped is still on its screen.
            if resumed.is_some_and(|at| at_of(&pending.line).is_some_and(|sent| sent <= at)) {
                continue;
            }
            self.to(conn, pending.line.clone());
        }
    }

    /// Names this process's numbering of the log. A restarted host has another one, so a client
    /// that held the old one is told of a gap and drops the message it was folding.
    fn epoch(&self) -> String {
        format!("{}.{}", self.entry.id, self.entry.pid)
    }

    /// Keeps the follow-ups the lead has not taken up in a file beside the log, so that a host
    /// that dies does not lose them.
    fn save_queue(&self) {
        let file = running::queue_file(&self.app.paths.home, &self.entry.id);
        let kept: Vec<&Queued> = self.live.queue.iter().filter(|q| q.kind == "follow_up").collect();
        if kept.is_empty() {
            let _ = std::fs::remove_file(&file);
        } else if let Err(e) = serde_json::to_string(&kept)
            .map_err(std::io::Error::other)
            .and_then(|text| std::fs::write(&file, text))
        {
            tracing::warn!("could not keep the queued follow-ups: {e}");
        }
    }

    /// Tells the loop guard how many attached clients are people.
    fn sync_attended(&self) {
        self.attended.set(self.attached.len() - self.automated.len());
    }

    /// Whether the log holds a frame whose line starts at byte `at`.
    fn logged_at(&self, at: u64) -> bool {
        at < self.log_len
            && self
                .logged(at)
                .next()
                .is_some_and(|line| at_of(&line) == Some(at))
    }

    /// The lines of the log from byte `from` on, read as they are asked for.
    fn logged(&self, from: u64) -> Box<dyn Iterator<Item = String>> {
        let open = || -> std::io::Result<_> {
            let mut file = File::open(running::log_file(&self.app.paths.home, &self.entry.id))?;
            file.seek(SeekFrom::Start(from))?;
            Ok(std::io::BufReader::new(
                file.take(self.log_len.saturating_sub(from)),
            ))
        };
        match open() {
            Ok(reader) => Box::new(reader.lines().map_while(Result::ok)),
            Err(e) => {
                tracing::warn!("could not read the log of the background session: {e}");
                Box::new(std::iter::empty())
            }
        }
    }

    /// Cuts the log down to its newest frames. The frames are numbered again from the start of
    /// the shorter file, so a client that was away across the trim finds no frame at its `since`
    /// and is told `gap`.
    fn trim_log(&mut self) {
        let path = running::log_file(&self.app.paths.home, &self.entry.id);
        let tmp = path.with_extension("log.tmp");
        let cut = (|| -> std::io::Result<(u64, Option<u64>)> {
            let mut old = File::open(&path)?;
            old.seek(SeekFrom::Start(self.log_len.saturating_sub(LOG_KEEP)))?;
            let mut tail = Vec::new();
            old.take(LOG_KEEP).read_to_end(&mut tail)?;
            let kept = renumbered(&tail);
            std::fs::write(&tmp, &kept)?;
            let fresh = File::options().append(true).open(&tmp)?;
            // The old file is let go before the new one takes its name.
            self.log = fresh;
            std::fs::rename(&tmp, &path)?;
            Ok((kept.len() as u64, last_line_start(&path, kept.len() as u64)))
        })();
        match cut {
            Ok((len, last)) => {
                self.log_len = len;
                self.last_at = last;
                self.last_stamp = None;
                self.seen = len;
                self.run_start = None;
                self.input_at = None;
            }
            Err(e) => tracing::warn!("could not trim the log of the background session: {e}"),
        }
    }
}

/// The lines of `tail` after its first, which may be cut, with the `at` of each numbered by where
/// its line starts in the result.
fn renumbered(tail: &[u8]) -> Vec<u8> {
    let start = tail
        .iter()
        .position(|b| *b == b'\n')
        .map_or(tail.len(), |at| at + 1);
    let mut kept = Vec::with_capacity(tail.len() - start);
    for line in tail[start..]
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let at = kept.len() as u64;
        match serde_json::from_slice::<Value>(line) {
            Ok(mut frame) if frame.get("at").is_some() => {
                frame["at"] = json!(at);
                kept.extend_from_slice(frame.to_string().as_bytes());
            }
            _ => kept.extend_from_slice(line),
        }
        kept.push(b'\n');
    }
    kept
}

/// Where a replay from `from` of a log `len` bytes long starts: `from`, or when that is more than
/// `max` bytes back, the first line that starts within the last `max` bytes (`true`: cut).
fn replay_start(path: &std::path::Path, from: u64, len: u64, max: u64) -> (u64, bool) {
    if len.saturating_sub(from) <= max {
        return (from, false);
    }
    let skip = (|| -> std::io::Result<u64> {
        let mut file = File::open(path)?;
        let begin = len - max;
        file.seek(SeekFrom::Start(begin))?;
        let mut bytes = Vec::new();
        file.take(len - begin).read_to_end(&mut bytes)?;
        Ok(begin
            + bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(max, |at| at as u64 + 1))
    })();
    (skip.unwrap_or(len), true)
}

/// The highest number among the `rN` ids of the requests in the log; 0 when there are none.
fn last_request_number(path: &std::path::Path) -> u64 {
    let Ok(text) = std::fs::read_to_string(path) else {
        return 0;
    };
    text.lines()
        .filter(|line| line.contains("_request\""))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|frame| matches!(frame["type"].as_str(), Some("approval_request" | "ui_request")))
        .filter_map(|frame| frame["request_id"].as_str()?.strip_prefix('r')?.parse().ok())
        .max()
        .unwrap_or(0)
}

/// The `at` of the next frame: where its line starts in the log, but always above the last one
/// given out. A line that could not be written leaves the log where it was, and the next frame
/// would otherwise repeat its `at`, which a page takes for a frame it has seen.
fn next_at(log_len: u64, last: &mut Option<u64>) -> u64 {
    let at = last.map_or(log_len, |last| log_len.max(last + 1));
    *last = Some(at);
    at
}

/// Where the last line of the log at `path` starts, given that the log is `len` bytes long.
fn last_line_start(path: &std::path::Path, len: u64) -> Option<u64> {
    let mut file = File::open(path).ok()?;
    let mut chunk = 8192u64;
    loop {
        let from = len.saturating_sub(chunk);
        file.seek(SeekFrom::Start(from)).ok()?;
        let mut bytes = Vec::new();
        (&mut file).take(len - from).read_to_end(&mut bytes).ok()?;
        // The log ends with a newline; the line before the last one ends at the one before it.
        let body = bytes.strip_suffix(b"\n")?;
        match body.iter().rposition(|b| *b == b'\n') {
            Some(at) => return Some(from + at as u64 + 1),
            None if from == 0 => return Some(0),
            None => chunk *= 4,
        }
    }
}

/// The `at` a logged frame carries.
fn at_of(line: &str) -> Option<u64> {
    serde_json::from_str::<Value>(line).ok()?["at"].as_u64()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn queued(live: &Live) -> Vec<(&str, &str)> {
        live.queue
            .iter()
            .map(|queued| (queued.kind.as_str(), queued.text.as_str()))
            .collect()
    }

    #[test]
    fn a_trimmed_log_keeps_whole_lines_numbered_from_its_start() {
        let log = b"{\"at\":0,\"type\":\"a\"}
{\"at\":14,\"type\":\"b\"}
{\"at\":28,\"type\":\"c\"}
";
        // The first line of the cut is whole or not; it is dropped either way.
        let kept = String::from_utf8(renumbered(&log[5..])).unwrap();
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(lines.len(), 2, "{kept}");
        assert_eq!(at_of(lines[0]), Some(0));
        assert_eq!(at_of(lines[1]), Some(lines[0].len() as u64 + 1));
    }

    #[test]
    fn a_replay_longer_than_the_bound_starts_on_a_line_within_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        std::fs::write(
            &path,
            "aaaa
bbbb
cccc
",
        )
        .unwrap();
        assert_eq!(replay_start(&path, 0, 15, 100), (0, false));
        assert_eq!(replay_start(&path, 0, 15, 8), (10, true));
    }

    #[test]
    fn a_frame_after_a_failed_log_write_still_gets_a_higher_at() {
        let mut last = None;
        assert_eq!(next_at(0, &mut last), 0);
        // The line at 0 was written (the log is now 40 bytes); the one at 40 was not.
        assert_eq!(next_at(40, &mut last), 40);
        assert_eq!(next_at(40, &mut last), 41);
        assert_eq!(next_at(40, &mut last), 42);
        // Once writes work again the offsets catch up.
        assert_eq!(next_at(90, &mut last), 90);
    }

    #[test]
    fn the_latest_lead_failure_survives_idle_but_not_a_new_run() {
        let mut live = Live::default();
        live.on_frame("failed", &json!({"agent": "lead", "error": "quota exhausted"}));
        live.on_frame("idle", &json!({"agent": "lead"}));
        assert_eq!(live.last_error.as_deref(), Some("quota exhausted"));
        live.on_frame("agent_start", &json!({"agent": "scout-1"}));
        live.on_frame("failed", &json!({"agent": "scout-1", "error": "other error"}));
        assert_eq!(live.last_error.as_deref(), Some("quota exhausted"));
        live.on_frame("agent_start", &json!({"agent": "lead"}));
        assert!(live.last_error.is_none());
    }

    #[test]
    fn what_is_in_flight_follows_the_frames() {
        let mut live = Live::default();
        let frame = |live: &mut Live, frame: Value| {
            let kind = frame["type"].as_str().unwrap().to_string();
            live.on_frame(&kind, &frame);
        };
        let input = |live: &mut Live, kind: &str, text: &str| {
            live.queue.push_back(Queued {
                id: text.to_string(),
                kind: kind.to_string(),
                text: text.to_string(),
            });
        };

        // A prompt starts a run; a reply is written.
        input(&mut live, "prompt", "one");
        frame(&mut live, json!({ "type": "agent_start", "agent": "lead" }));
        assert!(live.busy && live.queue.is_empty());
        frame(
            &mut live,
            json!({ "type": "turn_start", "agent": "lead", "turn": 1 }),
        );
        frame(&mut live, json!({ "type": "message_start", "agent": "lead" }));
        for delta in ["Look", "ing…"] {
            frame(
                &mut live,
                json!({ "type": "stream", "agent": "lead",
                        "event": { "type": "text_delta", "index": 0, "delta": delta } }),
            );
        }
        frame(
            &mut live,
            json!({ "type": "stream", "agent": "lead",
                    "event": { "type": "thinking_delta", "index": 0, "delta": "hm" } }),
        );
        assert_eq!(
            live.streaming,
            [Streaming {
                agent: "lead".into(),
                text: "Looking…".into(),
                thinking: "hm".into()
            }]
        );

        // The reply ends and its calls run; a sub-agent writes meanwhile.
        frame(
            &mut live,
            json!({ "type": "message_end", "agent": "lead", "message": {} }),
        );
        assert!(live.streaming.is_empty());
        for call in ["c1", "c2"] {
            frame(
                &mut live,
                json!({ "type": "tool_start", "agent": "lead", "call_id": call, "name": "read",
                        "input": { "path": "a" } }),
            );
        }
        frame(&mut live, json!({ "type": "message_start", "agent": "scout-1" }));
        frame(
            &mut live,
            json!({ "type": "tool_end", "agent": "lead", "call_id": "c1",
                    "output": { "content": [], "is_error": false }, "duration_ms": 1 }),
        );
        let running: Vec<&str> = live.tools.iter().map(|(tool, _)| tool.call_id.as_str()).collect();
        assert_eq!(running, ["c2"]);
        assert_eq!(live.streaming.len(), 1);

        // What is sent meanwhile waits: a message that steers until the next request, a
        // prompt until the run after this one.
        input(&mut live, "steer", "mind the tests");
        input(&mut live, "prompt", "two");
        frame(
            &mut live,
            json!({ "type": "turn_start", "agent": "lead", "turn": 2 }),
        );
        assert_eq!(queued(&live), [("prompt", "two")]);
        input(&mut live, "steer", "too late for this run");
        frame(
            &mut live,
            json!({ "type": "idle", "agent": "lead", "stop": "aborted" }),
        );
        assert!(!live.busy && live.tools.is_empty());
        // The sub-agent goes on writing; the next run is the prompt's, not the steer's.
        assert_eq!(live.streaming.len(), 1);
        frame(&mut live, json!({ "type": "agent_start", "agent": "lead" }));
        assert_eq!(queued(&live), [("steer", "too late for this run")]);
    }
}
