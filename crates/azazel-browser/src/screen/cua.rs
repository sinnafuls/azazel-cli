//! Cua Driver, the program from another publisher that `screen` will act on elements with: which
//! build of it azazel takes, how it is installed and checked, and the connection to it.
//!
//! One driver runs per [`Cua`], as a child that speaks MCP over its stdin and stdout. It is in a
//! job (Windows) or session of its own, which is ended with the handle. On Windows the system
//! closes that handle when azazel is killed, so no driver is left behind.

mod calls;
pub mod install;
pub mod pin;
mod policy;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::pin::Pin as Pinned;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use process_wrap::tokio::ChildWrapper;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CancelledNotificationParam, ClientRequest, ServerResult,
};
use rmcp::service::{PeerRequestOptions, RunningService};
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, ReadBuf};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

pub use calls::{Effect, Element, Failure, Next, Note, Reply, Rung, Tool, WindowRead, WindowState};
use install::Install;
use pin::VERSION;

/// What the driver is started with. `--legacy-mcp`: its tools one by one, not the two that stand
/// for all of them. `--no-overlay`: it draws no cursor.
const ARGS: [&str; 4] = ["mcp", "--direct", "--legacy-mcp", "--no-overlay"];
/// The variables it gets from ours. Nothing else passes: no keys, no tokens, no `PATH`. Where
/// Windows is, it is told from what Windows says.
const PASSED: [&str; 5] = [
    "ProgramData",
    "ALLUSERSPROFILE",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
];
/// Where it looks for a place to write: all of these point into its own directory. No tool we
/// call starts a program, so nothing else inherits them.
const HOMES: [&str; 8] = [
    "HOME",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
    "TEMP",
    "TMP",
    "CUA_DRIVER_RS_HOME",
    "CUA_DRIVER_TELEMETRY_HOME",
];
/// Telemetry and the update check, off.
const OFF: [(&str, &str); 3] = [
    ("DO_NOT_TRACK", "1"),
    ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "0"),
    ("CUA_DRIVER_RS_UPDATE_CHECK", "0"),
];
/// The longest line read from the driver: a picture of a large screen fits many times.
const MAX_ANSWER: usize = 32 * 1024 * 1024;
/// What is read of one line of its stderr to redact it, before it is cut to [`MAX_LOG_LINE`].
const MAX_LOG_READ: u64 = 8 * 1024;
/// The longest line of its stderr that is logged.
const MAX_LOG_LINE: usize = 500;
/// This many failures within [`FAILURE_WINDOW`] and no further driver is started until it passes.
const MAX_FAILURES: usize = 3;
const FAILURE_WINDOW: Duration = Duration::from_secs(600);
/// After this long without a call the driver forgets the session, and with it every element.
// Short of the driver's own 300 s: our clock starts when the answer arrives, its when it took
// the call.
const SESSION_IDLE: Duration = Duration::from_secs(240);

#[derive(Debug, Clone, Copy)]
struct Limits {
    start: Duration,
    call: Duration,
    /// How long a cancelled call, and a driver whose stdin closed, get to finish.
    grace: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            start: Duration::from_secs(20),
            call: Duration::from_secs(60),
            grace: Duration::from_secs(2),
        }
    }
}

/// What [`Cua::ensure`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetch {
    /// The driver is installed.
    Ready,
    /// There is none for this platform.
    NoPlatform,
    /// It could not be downloaded; why, and what to do about it.
    Failed(String),
}

/// What has to hold when a request is written.
pub type Check<'a> = &'a mut (dyn FnMut() -> Result<(), String> + Send);

/// The client of the driver. Making one starts nothing; the first call does.
pub struct Cua {
    install: Install,
    /// The driver's home: its policy file, and whatever it writes.
    state_dir: PathBuf,
    /// Whether input may be delivered in the foreground.
    foreground: bool,
    /// The session name sent with every call that takes one.
    session: String,
    limits: Limits,
    state: tokio::sync::Mutex<State>,
    /// Cancelled by [`Cua::shutdown`]: the call under way ends and no other starts.
    closing: CancellationToken,
    /// See [`Cua::epoch`], and when the driver last answered.
    epoch: std::sync::Mutex<(u64, Instant)>,
    /// The session in which a download failed, and why.
    fetch_failed: tokio::sync::Mutex<Option<(String, String)>>,
}

#[derive(Default)]
struct State {
    connection: Option<Connection>,
    failures: VecDeque<Instant>,
}

struct Connection {
    service: RunningService<RoleClient, ()>,
    child: Box<dyn ChildWrapper>,
    /// Each tool the driver lists, and whether it takes `session`.
    tools: HashMap<String, bool>,
    /// The policy it was started with, held so that no one rewrites it.
    _policy: File,
}

impl Connection {
    /// Closes its stdin, waits a little, then drops our handle, which ends what is left of it.
    async fn close(mut self, grace: Duration) {
        let _ = timeout(grace, self.service.cancel()).await;
        let _ = timeout(grace, self.child.wait()).await;
    }
}

impl Cua {
    /// `root` is [`azazel_core::Paths::cua_driver_dir`].
    pub fn new(root: PathBuf, foreground: bool) -> Cua {
        Cua {
            state_dir: root.join("state"),
            install: Install::new(root),
            foreground,
            session: format!("azazel-{}", std::process::id()),
            limits: Limits::default(),
            state: tokio::sync::Mutex::default(),
            closing: CancellationToken::new(),
            epoch: std::sync::Mutex::new((0, Instant::now())),
            fetch_failed: tokio::sync::Mutex::default(),
        }
    }

    /// A client whose driver, if not under `root`, is downloaded from `server`.
    #[cfg(test)]
    pub(super) fn missing_for_test(root: &Path, server: &str) -> Cua {
        let digest = install::digest_of(&b"driver"[..]).unwrap_or_default();
        let pin = pin::Pin {
            file: "driver.zip",
            size: 1,
            archive_sha256: "",
            binary: "driver",
            binary_size: 6,
            binary_sha256: digest.leak(),
        };
        let mut cua = Cua::new(root.to_path_buf(), false);
        cua.install = Install::of(root.to_path_buf(), pin, format!("{server}/"));
        cua
    }

    /// A client for a platform that has no driver.
    #[cfg(test)]
    pub(super) fn unsupported_for_test(root: &Path) -> Cua {
        let mut cua = Cua::new(root.to_path_buf(), false);
        cua.install = Install::without_pin(root.to_path_buf());
        cua
    }

    /// Whether there is a driver for this platform.
    pub fn supported(&self) -> bool {
        self.install.pin().is_some()
    }

    /// Whether the driver is installed. Nothing is downloaded or started.
    pub async fn installed(&self) -> Result<bool, Failure> {
        let found = self.install.verified().await.map_err(Failure::NoDriver)?;
        Ok(found.is_some())
    }

    /// Downloads the driver when it is missing, telling `progress` first. A download that failed
    /// is not tried again in the same session; one that was cancelled is. An installed driver that
    /// is not the pinned one is an error.
    pub async fn ensure(
        &self,
        session: &str,
        progress: impl FnOnce(String),
        cancel: &CancellationToken,
    ) -> Result<Fetch, Failure> {
        // Held over the download, so that two calls do not both make it.
        let mut failed = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Failure::Stopped),
            failed = self.fetch_failed.lock() => failed,
        };
        if self.installed().await? {
            return Ok(Fetch::Ready);
        }
        let Some(pin) = self.install.pin() else {
            return Ok(Fetch::NoPlatform);
        };
        if let Some((_, why)) = failed.as_ref().filter(|(of, _)| of == session) {
            return Ok(Fetch::Failed(why.clone()));
        }
        progress(format!(
            "downloading Cua Driver {VERSION} ({} MB) from github.com/trycua/cua",
            pin.size.div_ceil(1_000_000)
        ));
        match self.install.install(cancel).await {
            Ok(_) => Ok(Fetch::Ready),
            Err(_) if cancel.is_cancelled() => Err(Failure::Stopped),
            Err(why) => {
                let why = format!("Cua Driver is not installed: {why}. `azazel screen install` tries again");
                *failed = Some((session.to_string(), why.clone()));
                Ok(Fetch::Failed(why))
            }
        }
    }

    /// Reads a window.
    pub async fn window_state(
        &self,
        read: &WindowRead,
        cancel: &CancellationToken,
    ) -> Result<WindowState, Failure> {
        let reply = self.call(Tool::GetWindowState, read.arguments(), cancel).await?;
        Ok(WindowState::read(reply))
    }

    /// Changes whenever the driver may no longer know what it told: it was started again, or it
    /// was idle long enough to forget.
    pub fn epoch(&self) -> u64 {
        let mut epoch = self.epoch.lock().unwrap_or_else(|p| p.into_inner());
        if epoch.1.elapsed() >= SESSION_IDLE {
            *epoch = (epoch.0 + 1, Instant::now());
        }
        epoch.0
    }

    /// Calls `tool` with the arguments `args`, an object, starting the driver if none runs.
    ///
    /// A read whose connection ends is made once more on a new driver. An action never is.
    pub async fn call(&self, tool: Tool, args: Value, cancel: &CancellationToken) -> Result<Reply, Failure> {
        self.call_if(tool, args, cancel, &mut || Ok(())).await
    }

    /// [`Cua::call`], with `check` run when the driver is up and only the request is left to
    /// write; an error of it sends nothing.
    pub async fn call_if(
        &self,
        tool: Tool,
        args: Value,
        cancel: &CancellationToken,
        check: Check<'_>,
    ) -> Result<Reply, Failure> {
        self.may_send(tool, &args)?;
        let stop = async {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = self.closing.cancelled() => {}
            }
        };
        tokio::pin!(stop);
        let mut state = tokio::select! {
            biased;
            () = &mut stop => return Err(Failure::Stopped),
            state = self.state.lock() => state,
        };
        let mut again = tool.reads();
        loop {
            self.epoch();
            match self.attempt(&mut state, tool, &args, check, stop.as_mut()).await {
                Err(Failure::Lost) if again => again = false,
                mut result => {
                    let mut epoch = self.epoch.lock().unwrap_or_else(|p| p.into_inner());
                    epoch.1 = Instant::now();
                    // Taken while no other call can start a driver.
                    if let Ok(reply) = &mut result {
                        reply.epoch = epoch.0;
                    }
                    return result;
                }
            }
        }
    }

    /// Refuses arguments azazel does not send, whoever asks: the driver has more, which reach
    /// the whole desktop, the real pointer and files.
    fn may_send(&self, tool: Tool, args: &Value) -> Result<(), Failure> {
        let Some(args) = args.as_object() else {
            return Err(Failure::Other("the arguments are not an object".to_string()));
        };
        let refused = args.iter().find(|(name, value)| {
            // `session` is replaced by ours or removed.
            let known = *name == "session" || tool.arguments().contains(&name.as_str());
            let foreground = *name == "delivery_mode"
                && *value != "background"
                && !(self.foreground && *value == "foreground");
            !known || foreground
        });
        match refused {
            None => Ok(()),
            Some((name, _)) => Err(Failure::Other(format!(
                "azazel does not send that `{name}` to `{}`",
                tool.name()
            ))),
        }
    }

    /// Ends the driver's session and the driver, for good: no later call starts another.
    pub async fn shutdown(&self) {
        self.closing.cancel();
        let mut state = self.state.lock().await;
        let Some(connection) = state.connection.take() else {
            return;
        };
        if connection.tools.contains_key(Tool::EndSession.name()) {
            let end = CallToolRequestParams::new(Tool::EndSession.name()).with_arguments(
                [("session".to_string(), self.session.clone().into())]
                    .into_iter()
                    .collect(),
            );
            let _ = timeout(self.limits.grace, connection.service.call_tool(end)).await;
        }
        connection.close(self.limits.grace).await;
    }

    async fn attempt(
        &self,
        state: &mut State,
        tool: Tool,
        args: &Value,
        check: Check<'_>,
        mut stop: Pinned<&mut impl Future<Output = ()>>,
    ) -> Result<Reply, Failure> {
        let Value::Object(mut arguments) = args.clone() else {
            return Err(Failure::Other("the arguments are not an object".to_string()));
        };
        // A driver that ended between two calls is replaced before anything is sent.
        if state
            .connection
            .as_ref()
            .is_some_and(|c| c.service.is_transport_closed())
        {
            self.drop_connection(state, true).await;
        }
        let connection = match &mut state.connection {
            Some(connection) => connection,
            empty => {
                let now = Instant::now();
                state.failures.retain(|at| now - *at < FAILURE_WINDOW);
                if state.failures.len() >= MAX_FAILURES {
                    return Err(Failure::NoDriver(format!(
                        "Cua Driver failed {MAX_FAILURES} times and is not started again for now; see the log"
                    )));
                }
                // Checked first, and no failure of the driver: one installed a moment later
                // is used at once.
                let held = tokio::select! {
                    biased;
                    () = &mut stop => return Err(Failure::Stopped),
                    held = self.install.hold() => held,
                };
                let held = held.map_err(Failure::NoDriver)?.ok_or_else(|| {
                    Failure::NoDriver(
                        "Cua Driver is not installed; `azazel screen install` installs it".to_string(),
                    )
                })?;
                let started = tokio::select! {
                    biased;
                    () = &mut stop => return Err(Failure::Stopped),
                    started = timeout(self.limits.start, self.start(held)) => started,
                };
                match started.unwrap_or_else(|_| Err("it did not answer in time".to_string())) {
                    Ok(connection) => {
                        let mut epoch = self.epoch.lock().unwrap_or_else(|p| p.into_inner());
                        *epoch = (epoch.0 + 1, Instant::now());
                        empty.insert(connection)
                    }
                    Err(why) => {
                        state.failures.push_back(Instant::now());
                        return Err(Failure::NoDriver(format!("could not start Cua Driver: {why}")));
                    }
                }
            }
        };
        if connection.tools.get(tool.name()) == Some(&true) {
            arguments.insert("session".to_string(), self.session.clone().into());
        } else {
            arguments.remove("session");
        }
        let params = CallToolRequestParams::new(tool.name()).with_arguments(arguments);
        let request = ClientRequest::CallToolRequest(CallToolRequest::new(params));
        let peer = connection.service.peer().clone();
        check().map_err(Failure::Other)?;
        let sent = peer.send_cancellable_request(request, PeerRequestOptions::no_options());
        let Ok(mut handle) = sent.await else {
            self.drop_connection(state, true).await;
            return Err(Failure::Lost);
        };
        let (answer, gave_up) = tokio::select! {
            biased;
            answer = &mut handle.rx => (Some(answer), None),
            () = &mut stop => (None, Some(Failure::Stopped)),
            () = tokio::time::sleep(self.limits.call) => (
                None,
                Some(Failure::Other(format!(
                    "Cua Driver did not answer within {} s; the action may have happened",
                    self.limits.call.as_secs()
                ))),
            ),
        };
        if let Some(failure) = gave_up {
            let notice = CancelledNotificationParam::new(Some(handle.id.clone()), None);
            // A driver that answers something further may still be at an action, which would
            // land later: after one it always goes. For a read it is kept if it answers.
            let keep = timeout(self.limits.grace, async {
                let _ = peer.notify_cancelled(notice).await;
                tool.reads() && peer.list_tools(None).await.is_ok()
            })
            .await;
            if keep != Ok(true) {
                self.drop_connection(state, failure != Failure::Stopped).await;
            }
            return Err(failure);
        }
        match answer {
            Some(Ok(Ok(ServerResult::CallToolResult(result)))) => calls::reply(tool, result),
            Some(Ok(Ok(_))) => Err(Failure::Other(if tool.reads() {
                "Cua Driver answered with no tool result".to_string()
            } else {
                "Cua Driver answered with no tool result; the action may have happened".to_string()
            })),
            Some(Ok(Err(rmcp::service::ServiceError::McpError(e)))) => {
                Err(Failure::Other(calls::words(&e.message)))
            }
            _ => {
                self.drop_connection(state, true).await;
                Err(Failure::Lost)
            }
        }
    }

    async fn drop_connection(&self, state: &mut State, failed: bool) {
        if failed {
            state.failures.push_back(Instant::now());
        }
        if let Some(connection) = state.connection.take() {
            connection.close(self.limits.grace).await;
        }
    }

    /// Starts the checked binary and reads what it offers. It is held until the program runs:
    /// what was checked is what starts.
    async fn start(&self, held: install::Held) -> Result<Connection, String> {
        std::fs::create_dir_all(&self.state_dir)
            .map_err(|e| format!("cannot create {}: {e}", self.state_dir.display()))?;
        if !std::fs::symlink_metadata(&self.state_dir).is_ok_and(|meta| meta.is_dir()) {
            return Err(format!(
                "{} is a link; `azazel screen remove` deletes it",
                self.state_dir.display()
            ));
        }
        // Named by what it says, so that sessions and versions of azazel never share one that
        // says something else.
        let policy = policy::policy(self.foreground);
        let digest = install::digest_of(policy.as_bytes()).map_err(|e| e.to_string())?;
        let policy_file = self
            .state_dir
            .join(format!("policy-{}.yaml", digest.get(..16).unwrap_or(&digest)));
        let pinned = pin_file(&policy_file, &policy)?;
        // Not its home: Windows looks for libraries in the working directory.
        let system = system_directory()?;
        let mut command = azazel_core::process::helper_command(&held.path, |command| {
            command
                .args(ARGS)
                .current_dir(&system)
                .env_clear()
                .envs(windows_variables(&system))
                .envs(
                    PASSED
                        .iter()
                        .filter_map(|name| Some((*name, std::env::var_os(name)?))),
                )
                .envs(OFF)
                .envs(HOMES.map(|name| (name, &self.state_dir)))
                .env("CUA_DRIVER_POLICY_FILE", &policy_file)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        });
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        // Dropping the child ends it.
        held.alone()?;
        drop(held);
        let (Some(stdin), Some(stdout)) = (child.stdin().take(), child.stdout().take()) else {
            return Err("it has no stdin or stdout".to_string());
        };
        if let Some(stderr) = child.stderr().take() {
            tokio::spawn(log(stderr, |line| tracing::debug!("cua-driver stderr: {line}")));
        }
        let answers = Capped {
            inner: stdout,
            line: 0,
        };
        // One limit, [`MAX_ANSWER`]: rmcp's own would drop a longer line without a word.
        let transport = AsyncRwTransport::new_client(answers, stdin).with_max_line_length(usize::MAX);
        let service = ().serve(transport).await.map_err(|e| format!("the handshake failed: {e}"))?;
        let version = service
            .peer_info()
            .and_then(|info| info.server_info.as_ref().map(|server| server.version.clone()))
            .unwrap_or_default();
        if version != VERSION {
            let said = calls::words(&version);
            return Err(format!("it is not version {VERSION}. {said}"));
        }
        let tools = service
            .list_all_tools()
            .await
            .map_err(|e| format!("it did not list its tools: {e}"))?
            .into_iter()
            .map(|tool| {
                let session = tool
                    .input_schema
                    .get("properties")
                    .is_some_and(|properties| properties.get("session").is_some());
                (tool.name.into_owned(), session)
            })
            .collect();
        Ok(Connection {
            service,
            child,
            tools,
            _policy: pinned,
        })
    }
}

/// Ends the driver with the session.
pub struct Lifecycle(pub std::sync::Arc<Cua>);

#[async_trait::async_trait]
impl azazel_core::EventHandler for Lifecycle {
    async fn handle(&self, _: &mut azazel_core::Event, _: &azazel_core::ExtCtx) -> azazel_core::Outcome {
        self.0.shutdown().await;
        azazel_core::Outcome::Continue
    }
}

/// Sends the driver's stderr to the log, a shortened and redacted line at a time.
async fn log(pipe: impl AsyncRead + Unpin, mut to: impl FnMut(String)) {
    let mut pipe = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        match (&mut pipe).take(MAX_LOG_READ).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let whole = line.ends_with(b"\n");
        // Redacted before it is cut, so that a secret over the cut is still known for one.
        let redacted = azazel_tui::text::redact(String::from_utf8_lossy(&line).trim_end()).into_owned();
        to(redacted.chars().take(MAX_LOG_LINE).collect());
        line.clear();
        if whole {
            continue;
        }
        // The rest of a line that was cut is dropped without being held.
        loop {
            let Ok(buffered) = pipe.fill_buf().await else {
                return;
            };
            if buffered.is_empty() {
                return;
            }
            let end = buffered.iter().position(|&b| b == b'\n');
            let used = end.map_or(buffered.len(), |end| end + 1);
            pipe.consume(used);
            if end.is_some() {
                break;
            }
        }
    }
}

/// The Windows system directory, asked of Windows.
#[cfg(windows)]
fn system_directory() -> Result<PathBuf, String> {
    winsafe::GetSystemDirectory()
        .map(PathBuf::from)
        .map_err(|e| format!("cannot find the Windows system directory: {e}"))
}

#[cfg(not(windows))]
fn system_directory() -> Result<PathBuf, String> {
    Ok(PathBuf::from("/"))
}

/// Where Windows is, from its system directory rather than from our environment.
fn windows_variables(system: &Path) -> Vec<(&'static str, std::ffi::OsString)> {
    let Some(windows) = system.parent().filter(|_| cfg!(windows)) else {
        return Vec::new();
    };
    let mut variables = vec![("SystemRoot", windows.into()), ("windir", windows.into())];
    if let Some(drive) = windows.components().next() {
        variables.push(("SystemDrive", drive.as_os_str().into()));
    }
    variables
}

/// Writes `text` to `path` unless it is there, and holds the file so that it cannot be changed
/// or replaced (Windows) while the driver may read it.
fn pin_file(path: &Path, text: &str) -> Result<File, String> {
    // Another session can have written and be holding it; what it says is what counts.
    let written = write(path, text);
    let mut held = String::new();
    let file = install::hold_open(path).and_then(|mut file| {
        std::io::Read::read_to_string(&mut file, &mut held)?;
        Ok(file)
    });
    match file {
        Ok(file) if held == text => Ok(file),
        _ => Err(format!(
            "cannot write {}{}",
            path.display(),
            written.err().map_or_else(String::new, |e| format!(": {e}"))
        )),
    }
}

/// Replaces the file when it says something else, so that no reader sees half of it.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(path))?;
    std::io::Write::write_all(&mut file, text.as_bytes())?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Fails a stream in which a line grows past [`MAX_ANSWER`], before it is held in memory.
///
/// Control characters other than the newline become spaces: the driver can put one from a
/// window's text into a string unescaped, which JSON does not allow.
struct Capped<R> {
    inner: R,
    line: usize,
}

impl<R: AsyncRead + Unpin> AsyncRead for Capped<R> {
    fn poll_read(
        mut self: Pinned<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.line > MAX_ANSWER {
            return Poll::Ready(Err(std::io::Error::other("the answer is too large")));
        }
        let before = buf.filled().len();
        std::task::ready!(Pinned::new(&mut self.inner).poll_read(cx, buf))?;
        let read = &mut buf.filled_mut()[before..];
        // No part of a longer UTF-8 sequence is below 0x80.
        for byte in read.iter_mut().filter(|byte| **byte < 0x20 && **byte != b'\n') {
            *byte = b' ';
        }
        self.line = match read.iter().rposition(|&b| b == b'\n') {
            Some(at) => read.len() - at - 1,
            None => self.line + read.len(),
        };
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
pub(super) mod tests;
