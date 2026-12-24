//! The tool sets of the sessions a server runs on this PC, and the rules every call is held to.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use azazel_agent::tool::{ToolCtx, ToolOutput, UpdateSink};
use azazel_agent::{AgentInfo, Services, ToolSource};
use azazel_ai::Block;
use azazel_core::Paths;
use azazel_core::PermissionState;
use azazel_core::config::{Config, ConnectAllow, LoadedConfig};
use azazel_core::ext::{ExtCtx, Registry};
use azazel_core::paths::canonical;
use azazel_core::process::Shell;
use azazel_protocol::machine::{
    Allow, MACHINE_WIRE, PtyEvent, PtyOp, ROUTED_TOOLS, ToConnector, ToServer, WireBlock, WireOutput,
    WireTool,
};
use azazel_tools::CoreToolsExt;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

pub fn allow_of(allow: ConnectAllow) -> Allow {
    match allow {
        ConnectAllow::Read => Allow::Read,
        ConnectAllow::Edit => Allow::Edit,
        ConnectAllow::Full => Allow::Full,
    }
}

/// The configured folders, `~` expanded and resolved through links; those that do not exist are
/// dropped.
pub fn folders_of(configured: &[String]) -> Vec<PathBuf> {
    configured
        .iter()
        .map(|f| azazel_tools::util::resolve_path(Path::new("/"), f))
        .filter(|f| f.is_dir())
        .map(|f| canonical(&f))
        .collect()
}

pub struct State {
    home: Paths,
    shell: Shell,
    shell_timeout: Duration,
    read_guard: azazel_core::config::ReadGuard,
    patch: azazel_core::config::PatchMode,
    /// The PC's `tools.redact_output`: results lose their secrets here, before they cross the wire.
    redact_output: bool,
    folders: Vec<PathBuf>,
    allow: Allow,
    /// The PC's own rules for what is protected and what holds secrets, as for a local session.
    permissions: Arc<PermissionState>,
    sessions: Mutex<HashMap<String, Arc<Registry>>>,
    /// The terminals the server opened here, by the id it gave them.
    ptys: Mutex<HashMap<String, Arc<azazel_tools::Terminal>>>,
    terminals: azazel_tools::Terminals,
    /// Where terminal events go: a bounded queue of the connection, so a slow link cannot make a
    /// flood of output pile up here. Set by each connection.
    pty_sink: Mutex<Option<tokio::sync::mpsc::Sender<ToServer>>>,
    calls: Mutex<HashMap<String, CancellationToken>>,
}

/// Terminals the server may hold open on this PC at once.
const MAX_PTYS: usize = 4;

/// The most output a terminal holds back for a slow link; older output is dropped past it.
const PTY_BACKLOG: usize = 256 * 1024;

/// Carries a terminal's output to the connection's bounded queue. While the queue is full the
/// output is coalesced into one buffer of at most [`PTY_BACKLOG`] bytes, the oldest dropped first.
async fn pump(
    pty: String,
    replay: Vec<u8>,
    mut rx: tokio::sync::broadcast::Receiver<Vec<u8>>,
    sink: tokio::sync::mpsc::Sender<ToServer>,
    exited: impl std::future::Future<Output = ()>,
) {
    use tokio::sync::broadcast::error::RecvError;
    let event = |event| ToServer::Pty {
        v: MACHINE_WIRE,
        pty: pty.clone(),
        event,
    };
    if sink.send(event(PtyEvent::Opened)).await.is_err() {
        return;
    }
    let mut pending = replay;
    let mut done = false;
    tokio::pin!(exited);
    loop {
        if pending.len() > PTY_BACKLOG {
            pending.drain(..pending.len() - PTY_BACKLOG);
        }
        if !pending.is_empty() {
            let output = event(PtyEvent::Output {
                data: B64.encode(&pending),
            });
            match sink.try_send(output) {
                Ok(()) => pending.clear(),
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => return,
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
            }
        }
        if done && pending.is_empty() {
            break;
        }
        let wait = if pending.is_empty() { 3600 } else { 50 };
        tokio::select! {
            chunk = rx.recv(), if !done => match chunk {
                Ok(bytes) => pending.extend_from_slice(&bytes),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => done = true,
            },
            () = &mut exited, if !done => {
                while let Ok(bytes) = rx.try_recv() {
                    pending.extend_from_slice(&bytes);
                }
                done = true;
            }
            () = tokio::time::sleep(Duration::from_millis(wait)) => {}
        }
    }
    let _ = sink.send(event(PtyEvent::Exit)).await;
}

/// The throwaway registry `hello` builds to list the tools; no session id can look like it.
const HELLO: &str = "(hello)";

fn lead(session: &str, agent: &str) -> AgentInfo {
    AgentInfo {
        id: agent.to_string(),
        def: if agent == "lead" { "lead" } else { "agent" }.to_string(),
        parent: None,
        depth: 0,
        session_id: session.to_string(),
    }
}

impl State {
    pub fn new(paths: &Paths, config: &Config, folders: Vec<PathBuf>, allow: Allow) -> State {
        let root = folders.first().cloned().unwrap_or_else(|| paths.cwd.clone());
        let scoped = Paths::discover(&root, Some(&paths.home.display().to_string()));
        // The PC's own mode (bypass included) must not switch off what withholds secrets here.
        let mut safe = config.clone();
        safe.permissions.mode = Config::default().permissions.mode;
        let loaded = LoadedConfig {
            config: safe,
            layers: Vec::new(),
            models_files: Vec::new(),
            ignored: Vec::new(),
            warnings: Vec::new(),
        };
        // shortcut: a rule the config holds that does not parse leaves the built-in lists only;
        // upgrade when the connector reports config problems.
        let permissions = PermissionState::new(&scoped, &loaded)
            .or_else(|_| {
                PermissionState::new(
                    &scoped,
                    &LoadedConfig {
                        config: Config::default(),
                        ..loaded
                    },
                )
            })
            .map(Arc::new)
            .unwrap_or_else(|e| unreachable!("default permissions failed: {e}"));
        State {
            permissions,
            home: paths.clone(),
            shell: Shell::resolve(&config.tools.shell),
            shell_timeout: Duration::from_secs(config.tools.shell_timeout_secs),
            read_guard: config.tools.read_guard,
            patch: config.tools.patch,
            redact_output: config.tools.redact_output,
            folders,
            allow,
            sessions: Mutex::default(),
            ptys: Mutex::default(),
            pty_sink: Mutex::default(),
            terminals: azazel_tools::Terminals::new(paths.home.join("connect-terminals")).for_browser(),
            calls: Mutex::default(),
        }
    }

    /// The queue this connection carries terminal events through.
    pub fn set_pty_sink(&self, sink: tokio::sync::mpsc::Sender<ToServer>) {
        *self.pty_sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
    }

    fn registry(&self, session: &str, cwd: &Path) -> Result<Arc<Registry>, String> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = sessions.get(session) {
            return Ok(found.clone());
        }
        let services = Arc::new(Services::new());
        services.insert(self.permissions.clone());
        services.insert(Arc::new(azazel_tools::util::Hidden(canonical(&self.home.home))));
        if self.redact_output {
            services.insert(Arc::new(azazel_core::OutputRedactor::new(
                azazel_tui::text::redact,
            )));
        }
        let registry = Arc::new(Registry::new(ExtCtx {
            services,
            cwd: cwd.to_path_buf(),
            session_id: session.to_string(),
        }));
        registry.publish();
        let artifacts = self.home.home.join("connect-artifacts").join(
            session
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(40)
                .collect::<String>(),
        );
        registry
            .load(&CoreToolsExt {
                shell: self.shell.clone(),
                shell_timeout: self.shell_timeout,
                artifacts_dir: artifacts,
                read_guard: self.read_guard,
                patch: self.patch,
                routed: Vec::new(),
                todo_reminder: true,
            })
            .map_err(|e| e.to_string())?;
        sessions.insert(session.to_string(), registry.clone());
        Ok(registry)
    }

    /// What this PC offers, with the specs of the tools as they are here.
    pub async fn hello(&self, name: &str) -> ToServer {
        let tools = match self.registry(HELLO, &self.folders[0]) {
            Ok(registry) => registry
                .tools
                .tools(&lead(HELLO, "lead"))
                .into_iter()
                .filter(|t| ROUTED_TOOLS.contains(&t.name()) && self.allow.grants(t.name()))
                .map(|t| WireTool {
                    name: t.name().to_string(),
                    description: t.description().to_string(),
                    schema: t.schema(),
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(HELLO);
        ToServer::Hello {
            v: MACHINE_WIRE,
            version: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            name: name.to_string(),
            folders: self.folders.iter().map(|f| f.display().to_string()).collect(),
            allow: self.allow,
            tools,
        }
    }

    pub fn stop_all(&self) {
        for (_, terminal) in self.ptys.lock().unwrap_or_else(PoisonError::into_inner).drain() {
            terminal.stop();
        }
        for token in self.calls.lock().unwrap_or_else(PoisonError::into_inner).values() {
            token.cancel();
        }
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub fn handle(self: &Arc<Self>, message: ToConnector, out: &UnboundedSender<ToServer>) {
        match message {
            ToConnector::Call {
                call,
                session,
                agent,
                tool,
                input,
                cwd,
                ..
            } => {
                let (state, out) = (self.clone(), out.clone());
                let token = CancellationToken::new();
                self.calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(call.clone(), token.clone());
                tokio::spawn(async move {
                    let output = state
                        .run(&call, &session, &agent, &tool, input, &cwd, token, &out)
                        .await;
                    state
                        .calls
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&call);
                    let _ = out.send(ToServer::Done {
                        v: MACHINE_WIRE,
                        call,
                        output,
                    });
                });
            }
            ToConnector::Cancel { call, .. } => {
                if let Some(token) = self
                    .calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&call)
                {
                    token.cancel();
                }
            }
            ToConnector::EndSession { session, .. } => {
                self.sessions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&session);
            }
            ToConnector::Folders { request, .. } => {
                let result = serde_json::json!({ "folders": self.folders.iter().map(|f| f.display().to_string()).collect::<Vec<_>>() });
                let _ = out.send(ToServer::FoldersResult {
                    v: MACHINE_WIRE,
                    request,
                    result,
                });
            }
            ToConnector::Git { request, .. } => {
                let result = serde_json::json!({ "error": "git is not available on connected machines yet" });
                let _ = out.send(ToServer::GitResult {
                    v: MACHINE_WIRE,
                    request,
                    result,
                });
            }
            ToConnector::Fs {
                request,
                op,
                root,
                path,
                ..
            } => {
                let (state, out) = (self.clone(), out.clone());
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || state.fs(&op, &root, &path))
                        .await
                        .unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }));
                    let _ = out.send(ToServer::FsResult {
                        v: MACHINE_WIRE,
                        request,
                        result,
                    });
                });
            }
            ToConnector::Pty { pty, op, .. } => self.pty(&pty, op, out),
            _ => {}
        }
    }

    fn fs(&self, op: &str, root: &str, path: &str) -> Value {
        let done = match op {
            "dirs" => self.dirs(path),
            "list" | "file" => self.project_file(op == "file", root, path),
            other => Err(format!("unknown file operation `{other}`")),
        };
        match done {
            Ok(ok) => serde_json::json!({ "ok": ok }),
            Err(error) => {
                eprintln!("azazel: refused {op} {path}: {error}");
                serde_json::json!({ "error": error })
            }
        }
    }

    /// The subfolders of `path` (the shared folders themselves when it is empty), as the page's
    /// folder picker has them. Protected names and secrets are left out.
    fn dirs(&self, path: &str) -> Result<Value, String> {
        let row = |path: &Path, name: String, kind: &str| {
            serde_json::json!({
                "path": path.display().to_string(), "name": name, "kind": kind,
                "trusted": true, "startable": true
            })
        };
        if path.trim().is_empty() {
            let folders: Vec<Value> = self
                .folders
                .iter()
                .map(|f| row(f, f.display().to_string(), "root"))
                .collect();
            return Ok(
                serde_json::json!({ "at": null, "parent": null, "folders": folders, "anywhere": false }),
            );
        }
        let at = self
            .inside_open(Path::new(path))
            .ok_or_else(|| format!("{path} is outside the folders this PC shares"))?;
        if !at.is_dir() || self.permissions.is_secret(&at) {
            return Err(format!("{path} is not a folder this PC shares"));
        }
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        for entry in std::fs::read_dir(&at).map_err(|e| e.to_string())?.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if azazel_core::permissions::pc_protected(&name) {
                continue;
            }
            // A link out of the shared folders is not shown, nor is the home or a link into it.
            let Some(real) = self.inside(&entry.path()) else {
                continue;
            };
            if real.starts_with(canonical(&self.home.home)) {
                continue;
            }
            if real.is_dir()
                && !self.permissions.is_secret(&entry.path())
                && !self.permissions.is_secret(&real)
            {
                found.push((name, real));
            }
        }
        found.sort_by_key(|(name, _)| name.to_lowercase());
        found.truncate(1000);
        let parent = at
            .parent()
            .filter(|p| self.folders.iter().any(|f| p.starts_with(f)))
            .map(|p| p.display().to_string());
        Ok(serde_json::json!({
            "at": at.display().to_string(),
            "parent": parent,
            "folders": found.iter().map(|(name, real)| row(real, name.clone(), "dir")).collect::<Vec<_>>(),
            "anywhere": false,
        }))
    }

    /// One directory (`file` false) or one text file of the project folder `root`, as the page's
    /// file panel has it.
    fn project_file(&self, file: bool, root: &str, path: &str) -> Result<Value, String> {
        let root = self
            .inside_open(Path::new(root))
            .ok_or_else(|| format!("{root} is outside the folders this PC shares"))?;
        // The PC's own home holds its token; it is no file of the share even when the share contains it.
        let home = canonical(&self.home.home);
        let secret = |p: &Path| self.permissions.is_secret(p) || canonical(p).starts_with(&home);
        if file {
            crate::rpc::files::project_read(&root, path, &secret)
        } else {
            crate::rpc::files::project_list(&root, path, &secret)
        }
    }

    /// A terminal for the server; only at `allow = "full"`, like the shell tool.
    fn pty(self: &Arc<Self>, pty: &str, op: PtyOp, out: &UnboundedSender<ToServer>) {
        let held = self
            .ptys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(pty)
            .cloned();
        match op {
            PtyOp::Open { cwd, rows, cols } => {
                if let Err(message) = self.open_pty(pty, &cwd, (rows, cols)) {
                    eprintln!("azazel: refused a terminal: {message}");
                    let _ = out.send(ToServer::Pty {
                        v: MACHINE_WIRE,
                        pty: pty.to_string(),
                        event: PtyEvent::Error { message },
                    });
                }
            }
            PtyOp::Input { data } => {
                if let (Some(terminal), Ok(bytes)) = (held, B64.decode(data)) {
                    terminal.input(&bytes);
                }
            }
            PtyOp::Resize { rows, cols } => {
                if let Some(terminal) = held {
                    terminal.resize(rows.clamp(1, 500), cols.clamp(1, 500));
                }
            }
            PtyOp::Close => {
                if let Some(terminal) = held {
                    terminal.stop();
                }
            }
        }
    }

    fn open_pty(self: &Arc<Self>, pty: &str, cwd: &str, (rows, cols): (u16, u16)) -> Result<(), String> {
        if self.allow != Allow::Full {
            return Err(format!(
                "this PC does not allow terminals (allow = \"{}\")",
                allow_name(self.allow)
            ));
        }
        let cwd = self
            .inside_open(Path::new(cwd))
            .filter(|c| c.is_dir())
            .ok_or_else(|| format!("{cwd} is not a folder this PC shares"))?;
        let mut ptys = self.ptys.lock().unwrap_or_else(PoisonError::into_inner);
        ptys.retain(|_, t| t.running());
        if ptys.len() >= MAX_PTYS {
            return Err(format!("{MAX_PTYS} terminals are open on this PC already"));
        }
        if ptys.contains_key(pty) {
            return Err("that terminal is open already".to_string());
        }
        let terminal = self.terminals.start(
            &self.shell,
            &self.shell.interactive_command(),
            &cwd,
            &[],
            // Not the server's own sign-in; `start` drops the machine secret itself.
            &crate::detach::SERVER_SECRETS,
            "server",
            azazel_core::config::ProcessPriority::default(),
        )?;
        terminal.resize(rows.clamp(1, 500), cols.clamp(1, 500));
        ptys.insert(pty.to_string(), terminal.clone());
        drop(ptys);
        println!("terminal {pty} opened in {}", cwd.display());
        let sink = self
            .pty_sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(sink) = sink else {
            terminal.stop();
            return Err("not connected".to_string());
        };
        let (replay, _, rx) = terminal.attach();
        let (state, id) = (self.clone(), pty.to_string());
        tokio::spawn(async move {
            let exit = terminal.clone();
            pump(
                id.clone(),
                replay,
                rx,
                sink,
                async move { exit.wait_exit().await },
            )
            .await;
            state
                .ptys
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            terminal.stop();
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        call: &str,
        session: &str,
        agent: &str,
        tool: &str,
        input: Value,
        cwd: &str,
        cancel: CancellationToken,
        out: &UnboundedSender<ToServer>,
    ) -> WireOutput {
        if !self.allow.grants(tool) {
            let why = format!(
                "this PC does not allow `{tool}` (allow = \"{}\")",
                allow_name(self.allow)
            );
            eprintln!("azazel: refused {tool}: {why}");
            return WireOutput::error(why);
        }
        let Some(cwd) = self.inside(Path::new(cwd)) else {
            eprintln!("azazel: refused {tool}: {cwd} is outside the shared folders");
            return WireOutput::error(format!("{cwd} is outside the folders this PC shares"));
        };
        if cwd.starts_with(canonical(&self.home.home)) {
            return WireOutput::error(format!("{} is outside the folders this PC shares", cwd.display()));
        }
        if let Err(why) = self.confine(tool, &input, &cwd) {
            eprintln!("azazel: refused {tool}: {why}");
            return WireOutput::error(why);
        }
        // The tool gets the absolute paths that were judged, not the strings they came from.
        let mut input = input;
        if tool == "ast_grep"
            && let Some(list) = input.get_mut("paths").and_then(Value::as_array_mut)
        {
            for p in list.iter_mut() {
                if let Some(text) = p.as_str() {
                    let full = canonical(&azazel_tools::util::resolve_path(&cwd, text));
                    *p = Value::String(full.display().to_string());
                }
            }
        }
        let registry = match self.registry(session, &cwd) {
            Ok(r) => r,
            Err(why) => return WireOutput::error(why),
        };
        let info = lead(session, agent);
        let Some(found) = registry.tools.tools(&info).into_iter().find(|t| t.name() == tool) else {
            return WireOutput::error(format!("this PC has no `{tool}` tool"));
        };
        let sender = out.clone();
        let call_id = call.to_string();
        let ctx = ToolCtx {
            agent_id: info.id.clone(),
            session_id: session.to_string(),
            agent: info,
            call_id: call.to_string(),
            cwd,
            cancel,
            update: UpdateSink::new(move |text| {
                let _ = sender.send(ToServer::Update {
                    v: MACHINE_WIRE,
                    call: call_id.clone(),
                    update: text,
                });
            }),
            services: registry.services.clone(),
        };
        println!("{session}: {tool}");
        let mut output = found.call(input, &ctx).await;
        // One WebSocket message holds the whole result, and the server refuses large ones.
        // Well above the server's own limit, so the server's `limit_output` usually makes the cut
        // and saves the copy it gets; above this size it only gets what this cut leaves, which
        // keeps a frame under the 12 MB the server accepts.
        let wire_max = (azazel_agent::Limits::default().max_result_bytes * 4).min(4_000_000);
        azazel_core::toolcall::cut_output(
            &mut output,
            wire_max,
            registry.services.get::<azazel_core::OutputRedactor>().as_deref(),
        );
        wire(output)
    }

    /// `path` resolved through links, when it is inside a shared folder.
    /// Like [`inside`](Self::inside), but also refuses a folder that is protected (`.git`, …) below
    /// its share, or that is in this PC's own home, where its pairing secret lives.
    fn inside_open(&self, path: &Path) -> Option<PathBuf> {
        let path = self.inside(path)?;
        if path.starts_with(canonical(&self.home.home)) {
            return None;
        }
        let share = self.folders.iter().find(|f| path.starts_with(f))?;
        let below = path.strip_prefix(share).ok()?.display().to_string();
        (!azazel_core::permissions::pc_protected(&below)).then_some(path)
    }

    fn inside(&self, path: &Path) -> Option<PathBuf> {
        let path = canonical(path);
        self.folders.iter().any(|f| path.starts_with(f)).then_some(path)
    }

    /// Every path a file tool is given must be inside a shared folder. The shell is not held to
    /// this: it starts in a shared folder and can go anywhere, which is what `allow = "full"` says.
    fn confine(&self, tool: &str, input: &Value, cwd: &Path) -> Result<(), String> {
        let mut paths: Vec<String> = Vec::new();
        match tool {
            "read" | "write" | "edit" | "glob" | "grep" => {
                if let Some(p) = input.get("path").and_then(Value::as_str) {
                    paths.push(p.to_string());
                }
            }
            "ast_grep" => {
                if let Some(list) = input.get("paths").and_then(Value::as_array) {
                    paths.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
                }
            }
            "patch" => {
                let text = input
                    .get("patch_text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                // The patch tool's own reader of names, so no spelling it accepts slips by.
                paths.extend(azazel_tools::patch::named_paths(text));
            }
            "shell" => {
                if let Some(p) = input.get("cwd").and_then(Value::as_str) {
                    paths.push(p.to_string());
                }
            }
            _ => {}
        }
        // ast-grep walks whole directories itself, so a root that contains the home would show it.
        if tool == "ast_grep" {
            let home = canonical(&self.home.home);
            // Without paths it searches the cwd; with paths, only those (`.` resolves to the cwd).
            // `..` and `C:` are resolved by the tool in ways this check cannot follow: refuse them.
            if let Some(p) = paths.iter().find(|p| {
                let path = Path::new(p.as_str());
                path.components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                    || (!path.has_root()
                        && matches!(path.components().next(), Some(std::path::Component::Prefix(_))))
            }) {
                return Err(format!(
                    "{p}: ast_grep paths cannot use `..` or a drive without a folder"
                ));
            }
            let roots: Vec<PathBuf> = if paths.is_empty() {
                vec![canonical(cwd)]
            } else {
                paths
                    .iter()
                    .map(|p| canonical(&azazel_tools::util::resolve_path(cwd, p)))
                    .collect()
            };
            if roots.iter().any(|root| home.starts_with(root)) {
                return Err("ast_grep cannot search a folder that holds this PC's azazel home.                      Give `paths` naming a subfolder that does not, such as [\"src\"]"
                    .to_string());
            }
        }
        let mut written: Vec<PathBuf> = Vec::new();
        for p in paths {
            if p.contains("://") {
                return Err(format!("{p}: only files in the shared folders can be used here"));
            }
            let full = azazel_tools::util::resolve_path(cwd, &p);
            let Some(inside) = self.inside(&full) else {
                return Err(format!("{p} is outside the folders this PC shares"));
            };
            if tool == "shell" {
                continue;
            }
            let forms = [full.clone(), canonical(&full)];
            if forms.iter().any(|f| self.permissions.is_secret(f)) {
                return Err(format!("{p} holds secrets; it is not shared with the server"));
            }
            // Nothing of the home is read or written, at any allow level.
            if inside.starts_with(canonical(&self.home.home)) {
                return Err(format!("{p} is outside the folders this PC shares"));
            }
            let writes = matches!(tool, "write" | "edit" | "patch" | "ast_grep");
            // Also the real place: a cwd inside .git, or a link to it, is not named `.git` in `p`.
            // `canonical` resolves the longest existing ancestor and appends the rest as written.
            let real = inside.strip_prefix(
                self.folders
                    .iter()
                    .find(|f| inside.starts_with(f))
                    .unwrap_or(&inside),
            );
            // The PC's azazel home holds its config and credentials, whatever it is named.
            let in_home = inside.starts_with(canonical(&self.home.home));
            let protected = in_home
                || azazel_core::permissions::pc_protected(&p)
                || real.is_ok_and(|r| azazel_core::permissions::pc_protected(&r.to_string_lossy()));
            if writes && self.allow != Allow::Full && protected {
                return Err(format!(
                    "{p} is protected (.git, .azazel, shell profiles): writing it needs allow = \"full\" on this PC"
                ));
            }
            if writes {
                written.push(inside);
            }
        }
        if self.allow != Allow::Full && plants_bare_repository(&written) {
            return Err(
                "this would make a bare git repository (HEAD, config, objects, refs); that needs allow = \"full\" on this PC"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Whether writing `paths` (one call's) makes or completes a bare repository: git run inside one
/// takes its `config` for its own, and `core.fsmonitor` or a hook there runs a program. Looks at
/// the disk and at the other paths of the call, so `config` and `objects/x` in one patch count.
fn plants_bare_repository(paths: &[PathBuf]) -> bool {
    let is = |p: &Path, names: &[&str]| {
        p.file_name()
            .is_some_and(|n| names.contains(&n.to_string_lossy().to_ascii_lowercase().as_str()))
    };
    let has_dir = |dir: &Path, name: &str| {
        dir.join(name).exists()
            || paths.iter().any(|p| {
                p.strip_prefix(dir)
                    .ok()
                    .and_then(|r| r.components().next())
                    .is_some_and(|c| c.as_os_str().eq_ignore_ascii_case(name))
            })
    };
    paths.iter().any(|p| {
        let named = is(p, &["config", "head"])
            && p.parent()
                .is_some_and(|dir| has_dir(dir, "objects") || has_dir(dir, "refs"));
        // Below `objects` or `refs`, beside a `HEAD` and a `config` that are already there.
        let below = p.ancestors().skip(1).any(|dir| {
            is(dir, &["objects", "refs"])
                && dir
                    .parent()
                    .is_some_and(|repo| repo.join("HEAD").exists() && repo.join("config").exists())
        });
        named || below
    })
}

fn allow_name(allow: Allow) -> &'static str {
    match allow {
        Allow::Read => "read",
        Allow::Edit => "edit",
        Allow::Full => "full",
    }
}

fn wire(output: ToolOutput) -> WireOutput {
    WireOutput {
        content: output
            .content
            .into_iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(WireBlock::Text { text }),
                Block::Image { mime, data } => Some(WireBlock::Image { mime, data }),
                _ => None,
            })
            .collect(),
        is_error: output.is_error,
        details: output.details,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(root: &Path, allow: Allow) -> State {
        let shared = root.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let paths = Paths::discover(root, Some(&root.join("home").display().to_string()));
        State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            allow,
        )
    }

    #[test]
    fn patch_move_targets_are_confined_whatever_their_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path(), Allow::Edit);
        let cwd = canonical(&dir.path().join("shared"));
        for line in [
            "*** Move to: ../x",
            "*** Move to:../../x",
            " *** Move to: /etc/x",
            "\t*** Move to:   ../x  ",
        ] {
            let text = format!("*** Begin Patch\n*** Update File: a.txt\n{line}\n*** End Patch");
            let input = serde_json::json!({ "patch_text": text });
            assert!(state.confine("patch", &input, &cwd).is_err(), "{line}");
        }
        let ok = "*** Begin Patch\n*** Update File: a.txt\n*** Move to: b.txt\n*** End Patch";
        assert!(
            state
                .confine("patch", &serde_json::json!({ "patch_text": ok }), &cwd)
                .is_ok()
        );
    }

    /// A symlink, or on Windows a junction (no privilege needed); a failure to make one fails the test.
    fn link_dir(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(out.status.success(), "mklink /J failed: {out:?}");
        }
    }

    #[test]
    fn a_cwd_or_link_inside_git_is_protected_too() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path(), Allow::Edit);
        let shared = canonical(&dir.path().join("shared"));
        std::fs::create_dir_all(shared.join(".git/hooks")).unwrap();
        let w = |p: &str| serde_json::json!({ "path": p });
        assert!(
            state
                .confine("write", &w("hooks/x"), &shared.join(".git"))
                .is_err()
        );
        assert!(state.confine("write", &w("GIT~1/x"), &shared).is_err());
        link_dir(&shared.join("link"), &shared.join(".git"));
        assert!(state.confine("write", &w("link/hooks/x"), &shared).is_err());
        let ast = serde_json::json!({ "paths": ["link/hooks/x"] });
        assert!(state.confine("ast_grep", &ast, &shared).is_err());
        let moved = "*** Begin Patch
*** Update File: a.txt
*** Move to: link/hooks/x
*** End Patch";
        let moved = serde_json::json!({ "patch_text": moved });
        assert!(state.confine("patch", &moved, &shared).is_err());
        let dotted = format!(
            "{0}/../{1}/.git/x",
            shared.display(),
            shared.file_name().unwrap().to_string_lossy()
        );
        assert!(state.confine("write", &w(&dotted), &shared).is_err());
        assert!(state.confine("write", &w("src/a.rs"), &shared).is_ok());
    }

    #[test]
    fn the_azazel_home_inside_a_shared_folder_is_protected_whatever_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        let home = shared.join("myhome");
        std::fs::create_dir_all(&home).unwrap();
        let paths = Paths::discover(dir.path(), Some(&home.display().to_string()));
        let cwd = canonical(&shared);
        let w = serde_json::json!({ "path": "myhome/config.toml" });
        let edit = State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            Allow::Edit,
        );
        assert!(edit.confine("write", &w, &cwd).is_err());
        assert!(
            edit.confine("write", &serde_json::json!({ "path": "src/a.rs" }), &cwd)
                .is_ok()
        );
    }

    #[test]
    fn a_planted_bare_repository_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path(), Allow::Edit);
        let shared = canonical(&dir.path().join("shared"));
        let patch = |text: &str| {
            serde_json::json!({ "patch_text": format!("*** Begin Patch
{text}
*** End Patch") })
        };
        // Both halves in one call.
        let both = patch(
            "*** Add File: evil/Config
+x
*** Add File: evil/objects/a
+x",
        );
        assert!(state.confine("patch", &both, &shared).is_err());
        // A lone `config` is fine until `objects` exists beside it.
        let lone = serde_json::json!({ "path": "evil/config" });
        assert!(state.confine("write", &lone, &shared).is_ok());
        std::fs::create_dir_all(shared.join("evil/refs")).unwrap();
        assert!(state.confine("write", &lone, &shared).is_err());
        assert!(
            state
                .confine("write", &serde_json::json!({ "path": "evil/HEAD" }), &shared)
                .is_err()
        );
        // `objects` or `refs` next to an existing HEAD and config.
        std::fs::create_dir_all(shared.join("repo")).unwrap();
        std::fs::write(shared.join("repo/HEAD"), "ref: refs/heads/main").unwrap();
        std::fs::write(shared.join("repo/config"), "").unwrap();
        let obj = serde_json::json!({ "path": "repo/objects/pack/x" });
        assert!(state.confine("write", &obj, &shared).is_err());
        let full = self::state(dir.path(), Allow::Full);
        assert!(full.confine("write", &obj, &shared).is_ok());
    }

    #[test]
    fn protected_names_and_secret_files_are_refused_on_the_pc() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path(), Allow::Edit);
        let cwd = canonical(&dir.path().join("shared"));
        let w = |p: &str| serde_json::json!({ "path": p });
        for p in [
            ".git/hooks/x",
            ".azazel/config.toml",
            ".bashrc",
            ".env",
            ".GIT/config",
            ".git./HEAD",
            ".git\\hooks\\x",
            ".git:stream",
            "folderB/.azazel/config.toml",
            "sub/.azazel/x",
        ] {
            assert!(state.confine("write", &w(p), &cwd).is_err(), "{p}");
        }
        assert!(state.confine("write", &w("src/a.rs"), &cwd).is_ok());
        assert!(state.confine("read", &w(".env"), &cwd).is_err());
        let full = self::state(dir.path(), Allow::Full);
        assert!(full.confine("write", &w(".git/hooks/x"), &cwd).is_ok());
    }

    #[tokio::test]
    async fn grep_over_a_folder_withholds_secret_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.permissions.mode = azazel_core::PermissionMode::Bypass;
        let shared = dir.path().join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let paths = Paths::discover(dir.path(), Some(&dir.path().join("home").display().to_string()));
        let state = Arc::new(State::new(
            &paths,
            &config,
            folders_of(&[shared.display().to_string()]),
            Allow::Read,
        ));
        let cwd = canonical(&dir.path().join("shared"));
        std::fs::write(
            cwd.join(".env"),
            "answer=hunter2
",
        )
        .unwrap();
        std::fs::write(
            cwd.join("a.txt"),
            "answer=public
",
        )
        .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let out = state
            .run(
                "c1",
                "s",
                "lead",
                "grep",
                serde_json::json!({ "pattern": "answer" }),
                &cwd.display().to_string(),
                CancellationToken::new(),
                &tx,
            )
            .await;
        let text = format!(
            "{:?}",
            out.content
                .iter()
                .map(|b| match b {
                    WireBlock::Text { text } => text.clone(),
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
        );
        assert!(text.contains("public") && !text.contains("hunter2"), "{text}");
    }

    #[tokio::test]
    async fn a_routed_result_loses_its_secrets_before_the_wire() {
        // Built at run time so the source holds nothing a secret scanner takes for a real key.
        let key = format!("sk-{}{}", "abcdefghijklmnopqrst", "uvwxyz0123456789ABCD");
        let key = key.as_str();
        for (redact, hidden) in [(true, true), (false, false)] {
            let dir = tempfile::tempdir().unwrap();
            let mut config = Config::default();
            config.permissions.mode = azazel_core::PermissionMode::Bypass;
            config.tools.redact_output = redact;
            let shared = dir.path().join("shared");
            std::fs::create_dir_all(&shared).unwrap();
            let paths = Paths::discover(dir.path(), Some(&dir.path().join("home").display().to_string()));
            let state = Arc::new(State::new(
                &paths,
                &config,
                folders_of(&[shared.display().to_string()]),
                Allow::Read,
            ));
            let cwd = canonical(&shared);
            std::fs::write(cwd.join("a.txt"), format!("token {key}\n")).unwrap();
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let out = state
                .run(
                    "c1",
                    "s",
                    "lead",
                    "read",
                    serde_json::json!({ "path": "a.txt" }),
                    &cwd.display().to_string(),
                    CancellationToken::new(),
                    &tx,
                )
                .await;
            let text: String = out
                .content
                .iter()
                .map(|b| match b {
                    WireBlock::Text { text } => text.clone(),
                    _ => String::new(),
                })
                .collect();
            assert_eq!(!text.contains(key), hidden, "redact={redact}: {text}");
            assert!(text.contains("token"), "{text}");
        }
    }

    #[test]
    fn a_session_folder_must_resolve_to_a_plain_folder_of_a_share() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path(), Allow::Edit);
        let shared = canonical(&dir.path().join("shared"));
        std::fs::create_dir_all(shared.join(".git")).unwrap();
        std::fs::create_dir_all(shared.join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("outside")).unwrap();
        link_dir(&shared.join("out"), &dir.path().join("outside"));
        let asks = |p: &Path| state.fs("dirs", "", &p.display().to_string());
        assert!(asks(&shared.join("src")).get("ok").is_some());
        for bad in [
            shared.join(".."),
            shared.join(".git"),
            shared.join("out"),
            shared.join("src").join("..").join(".."),
        ] {
            assert!(asks(&bad).get("error").is_some(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn a_share_that_contains_the_home_never_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        let home = shared.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("connect.json"), "TOKEN-xyz").unwrap();
        std::fs::write(home.join("config.toml"), "TOKEN-xyz").unwrap();
        std::fs::write(shared.join("a.txt"), "plain").unwrap();
        let paths = Paths::discover(dir.path(), Some(&home.display().to_string()));
        let state = Arc::new(State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            Allow::Full,
        ));
        let cwd = canonical(&shared);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut seen, mut all) = (String::new(), String::new());
        for (tool, input, at) in [
            (
                "read",
                serde_json::json!({ "path": "home/connect.json" }),
                cwd.clone(),
            ),
            (
                "read",
                serde_json::json!({ "path": "../home/config.toml" }),
                cwd.join("home"),
            ),
            ("read", serde_json::json!({ "path": "." }), cwd.clone()),
            ("grep", serde_json::json!({ "pattern": "TOKEN" }), cwd.clone()),
            ("glob", serde_json::json!({ "pattern": "**/*" }), cwd.clone()),
        ] {
            let out = state
                .run(
                    "c",
                    "s",
                    "lead",
                    tool,
                    input,
                    &at.display().to_string(),
                    CancellationToken::new(),
                    &tx,
                )
                .await;
            for b in &out.content {
                if let WireBlock::Text { text } = b {
                    all.push_str(text);
                    if !out.is_error {
                        seen.push_str(text);
                    }
                }
            }
        }
        assert!(seen.contains("a.txt"), "{seen}");
        assert!(!all.contains("TOKEN"), "{all}");
        assert!(
            !seen.contains("connect.json") && !seen.contains("config.toml"),
            "{seen}"
        );
        assert!(
            state
                .fs("list", &cwd.display().to_string(), "home")
                .get("error")
                .is_some()
        );
        let listing = state.fs("list", &cwd.display().to_string(), "").to_string();
        assert!(
            !listing.contains("connect.json") && !listing.contains("\"home\""),
            "{listing}"
        );
        assert!(
            state
                .fs("dirs", "", &cwd.join("home").display().to_string())
                .get("error")
                .is_some()
        );
        let dirs = state.fs("dirs", "", &cwd.display().to_string()).to_string();
        assert!(!dirs.contains("home"), "{dirs}");
        // ast-grep walks the folder itself, so it is refused wherever the home would be inside it.
        for paths in [serde_json::json!([]), serde_json::json!(["."])] {
            let input = serde_json::json!({ "paths": paths });
            assert!(state.confine("ast_grep", &input, &cwd).is_err(), "{input}");
        }
        let src = cwd.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let input = serde_json::json!({ "paths": ["."] });
        assert!(state.confine("ast_grep", &input, &src).is_ok());
        // With `paths`, only those are judged: a subfolder without the home is fine.
        let input = serde_json::json!({ "paths": ["src"] });
        assert!(state.confine("ast_grep", &input, &cwd).is_ok());
        // `C:` is a drive-relative path only on Windows; elsewhere it is a plain file name.
        let mut bads = vec![serde_json::json!(["src/../home"])];
        if cfg!(windows) {
            bads.push(serde_json::json!(["C:"]));
        }
        for bad in bads {
            let input = serde_json::json!({ "paths": bad });
            assert!(state.confine("ast_grep", &input, &cwd).is_err(), "{input}");
        }
        link_dir(&cwd.join("link"), &home);
        let input = serde_json::json!({ "paths": ["link/.."] });
        assert!(state.confine("ast_grep", &input, &cwd).is_err());
        let input = serde_json::json!({ "paths": ["src", "home"] });
        assert!(state.confine("ast_grep", &input, &cwd).is_err());
        assert!(open_error_of(&state, &cwd.join("home")).await);
    }

    #[tokio::test]
    async fn a_link_in_the_share_to_the_home_is_refused_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("connect.json"), "TOKEN-xyz").unwrap();
        std::fs::write(shared.join("a.txt"), "plain").unwrap();
        link_dir(&shared.join("h"), &home);
        let paths = Paths::discover(dir.path(), Some(&home.display().to_string()));
        let state = Arc::new(State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            Allow::Full,
        ));
        let cwd = canonical(&shared);
        let at = cwd.display().to_string();
        let read = serde_json::json!({ "path": "h/connect.json" });
        assert!(state.confine("read", &read, &cwd).is_err());
        let grep = serde_json::json!({ "pattern": "TOKEN", "path": "h" });
        assert!(state.confine("grep", &grep, &cwd).is_err());
        assert!(state.fs("file", &at, "h/connect.json").get("error").is_some());
        assert!(state.fs("list", &at, "h").get("error").is_some());
        assert!(
            state
                .fs("dirs", "", &cwd.join("h").display().to_string())
                .get("error")
                .is_some()
        );
        let listing = state.fs("list", &at, "").to_string();
        assert!(
            !listing.contains("connect.json") && !listing.contains("\"h\""),
            "{listing}"
        );
        let dirs = state.fs("dirs", "", &at).to_string();
        assert!(!dirs.contains("\"h\""), "{dirs}");
        let config = serde_json::json!({ "path": "h/connect.json" });
        assert!(state.confine("grep", &config, &cwd).is_err());
    }

    /// macOS volumes fold case: the home reached through another spelling of the share is the home.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_home_is_refused_when_the_share_is_spelled_in_another_case() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("Share");
        let home = shared.join("HOME");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("connect.json"), "TOKEN-xyz").unwrap();
        let paths = Paths::discover(dir.path(), Some(&home.display().to_string()));
        let state = Arc::new(State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            Allow::Full,
        ));
        let cwd = canonical(&shared);
        let read = serde_json::json!({ "path": "home/connect.json" });
        assert!(state.confine("read", &read, &cwd).is_err());
        let lower = dir.path().join("share").display().to_string();
        assert!(
            state
                .fs("file", &lower, "home/connect.json")
                .get("error")
                .is_some()
        );
        assert!(state.fs("list", &lower, "home").get("error").is_some());
    }

    async fn open_error_of(state: &Arc<State>, cwd: &Path) -> bool {
        state
            .open_pty("p1", &cwd.display().to_string(), (24, 80))
            .is_err()
    }

    #[tokio::test]
    async fn listing_tools_does_not_touch_a_session_named_hello() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path(), Allow::Edit);
        let cwd = canonical(&dir.path().join("shared"));
        let kept = state.registry("hello", &cwd).unwrap();
        let _ = state.hello("pc").await;
        let after = state.registry("hello", &cwd).unwrap();
        assert!(Arc::ptr_eq(&kept, &after));
    }
}

#[cfg(test)]
mod pty_tests {
    use super::*;

    #[tokio::test]
    async fn a_pc_that_does_not_allow_full_refuses_a_terminal_itself() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let paths = Paths::discover(dir.path(), Some(&dir.path().join("home").display().to_string()));
        let state = Arc::new(State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            Allow::Edit,
        ));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let open = PtyOp::Open {
            cwd: canonical(&shared).display().to_string(),
            rows: 24,
            cols: 80,
        };
        state.handle(
            ToConnector::Pty {
                v: MACHINE_WIRE,
                pty: "t1".into(),
                op: open,
            },
            &tx,
        );
        let Some(ToServer::Pty {
            event: PtyEvent::Error { message },
            ..
        }) = rx.recv().await
        else {
            panic!("no refusal")
        };
        assert!(message.contains("does not allow terminals"), "{message}");
    }
}

#[cfg(test)]
mod pump_tests {
    use super::*;

    #[tokio::test]
    async fn a_flood_of_output_for_a_stalled_link_stays_bounded() {
        let (tx, rx) = tokio::sync::broadcast::channel::<Vec<u8>>(16);
        let (sink, mut queue) = tokio::sync::mpsc::channel::<ToServer>(2);
        let task = tokio::spawn(pump("t".into(), Vec::new(), rx, sink, std::future::pending()));
        // Nothing reads the queue while a lot more than it can hold is written.
        for _ in 0..200 {
            let _ = tx.send(vec![b'y'; 64 * 1024]);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        drop(tx);
        let mut bytes = 0;
        while let Some(ToServer::Pty { event, .. }) = queue.recv().await {
            if let PtyEvent::Output { data } = event {
                bytes += B64.decode(data).unwrap().len();
            }
            if task.is_finished() && queue.is_empty() {
                break;
            }
        }
        // The queue holds 2 messages, each at most the backlog, plus the backlog itself.
        assert!(bytes <= 3 * PTY_BACKLOG, "{bytes} bytes were kept");
        assert!(bytes < 200 * 64 * 1024 / 2, "{bytes} bytes were kept");
    }

    #[tokio::test]
    async fn a_protected_folder_is_neither_listed_nor_a_project_root() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir_all(shared.join(".git")).unwrap();
        std::fs::write(shared.join(".git/config"), "x").unwrap();
        let paths = Paths::discover(dir.path(), Some(&dir.path().join("home").display().to_string()));
        let state = State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            Allow::Edit,
        );
        let git = canonical(&shared).join(".git").display().to_string();
        assert!(state.fs("dirs", "", &git)["error"].is_string());
        assert!(state.fs("list", &git, "")["error"].is_string());
        assert!(state.fs("file", &git, "config")["error"].is_string());
    }

    fn full_state(dir: &Path) -> (Arc<State>, PathBuf) {
        let shared = dir.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let paths = Paths::discover(dir, Some(&dir.join("home").display().to_string()));
        let state = Arc::new(State::new(
            &paths,
            &Config::default(),
            folders_of(&[shared.display().to_string()]),
            Allow::Full,
        ));
        (state, canonical(&shared))
    }

    async fn open_error(state: &Arc<State>, pty: &str, cwd: &Path) -> Option<String> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (sink, _queue) = tokio::sync::mpsc::channel(8);
        state.set_pty_sink(sink);
        let op = PtyOp::Open {
            cwd: cwd.display().to_string(),
            rows: 24,
            cols: 80,
        };
        state.handle(
            ToConnector::Pty {
                v: MACHINE_WIRE,
                pty: pty.into(),
                op,
            },
            &tx,
        );
        match rx.try_recv() {
            Ok(ToServer::Pty {
                event: PtyEvent::Error { message },
                ..
            }) => Some(message),
            _ => None,
        }
    }

    #[tokio::test]
    async fn files_of_a_root_outside_the_shares_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (state, shared) = full_state(dir.path());
        let outside = canonical(dir.path()).display().to_string();
        std::fs::write(dir.path().join("x.txt"), "x").unwrap();
        assert!(state.fs("list", &outside, "")["error"].is_string());
        assert!(state.fs("file", &outside, "x.txt")["error"].is_string());
        assert!(state.fs("list", &shared.display().to_string(), "..")["error"].is_string());
    }

    #[tokio::test]
    async fn a_terminal_outside_the_shares_is_refused_even_under_full() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = full_state(dir.path());
        let message = open_error(&state, "t1", &canonical(dir.path())).await.unwrap();
        assert!(message.contains("not a folder this PC shares"), "{message}");
    }

    #[tokio::test]
    async fn a_pc_holds_at_most_four_terminals() {
        let dir = tempfile::tempdir().unwrap();
        let (state, shared) = full_state(dir.path());
        for n in 0..MAX_PTYS {
            assert_eq!(open_error(&state, &format!("t{n}"), &shared).await, None);
        }
        let message = open_error(&state, "t9", &shared).await.unwrap();
        assert!(message.contains("open on this PC already"), "{message}");
        state.stop_all();
    }
}
