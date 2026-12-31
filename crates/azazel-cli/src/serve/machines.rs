//! The machines paired with this server: the registry (`<home>/serve/machines.json`, tokens kept
//! as hashes), the WebSocket side, and one local socket per machine through which the session
//! processes send their tool calls. A session never sees a machine's token.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use azazel_protocol::machine::{
    Allow, FromHub, MACHINE_WIRE, PtyEvent, PtyOp, ToConnector, ToHub, ToServer, WireOutput, WireTool,
};
use azazel_remote::{
    Folder, FolderKind, Folders, MachineCode, MachineInfo, MachineLink, MachinePaired, StartError,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::detach::socket::{self, Accept};

const CODE_LIFETIME: Duration = Duration::from_secs(600);
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    id: String,
    name: String,
    os: String,
    token_hash: String,
    #[serde(default)]
    allow: Option<Allow>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    tools: Vec<WireTool>,
    last_seen: String,
}

struct Online {
    epoch: u64,
    tx: mpsc::Sender<String>,
    ready: bool,
    pending: HashMap<String, mpsc::UnboundedSender<FromHub>>,
    requests: HashMap<String, oneshot::Sender<Value>>,
    ptys: HashMap<String, Arc<PcTerm>>,
}

#[derive(Default)]
struct Inner {
    records: Vec<Record>,
    online: HashMap<String, Online>,
    codes: Vec<(String, Instant)>,
    next_epoch: u64,
    /// Machines revoked in memory whose removal could not be written: revoking again retries.
    unsaved: HashSet<String>,
}

pub struct Machines {
    home: PathBuf,
    file: PathBuf,
    wait: Duration,
    inner: Mutex<Inner>,
    sockets: Mutex<HashMap<String, CancellationToken>>,
    /// Per background session the server started on a machine: the secret it was given.
    secrets: Mutex<HashMap<String, String>>,
}

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now() -> String {
    jiff::Timestamp::now().to_string()
}

/// Where the sessions of machine `id` reach the server.
pub(crate) fn socket_name(home: &std::path::Path, id: &str) -> std::io::Result<String> {
    crate::connect::hub_socket(home, id)
}

/// Terminals the server holds open on one machine at once.
const MAX_PTYS: usize = 4;
/// What a terminal on a machine keeps to replay to a browser that comes back.
const SCROLLBACK: usize = 256 * 1024;

/// The id of the project `root` (a shared folder of a machine): the machine id and the folder in
/// base64url, which is all the page's project id may hold.
pub fn project_id(machine: &str, root: &str) -> String {
    format!("pc{machine}{}", URL_SAFE_NO_PAD.encode(root))
}

/// The machine and folder a [`project_id`] names.
pub fn parse_project(id: &str) -> Option<(String, String)> {
    let rest = id.strip_prefix("pc")?;
    let (machine, folder) = rest.split_at_checked(12)?;
    let bytes = URL_SAFE_NO_PAD.decode(folder).ok()?;
    Some((
        machine.to_string(),
        String::from_utf8(bytes).ok().filter(|f| !f.is_empty())?,
    ))
}

/// One terminal on a machine, as the browser's terminal socket drives it.
pub struct PcTerm {
    hub: std::sync::Weak<Machines>,
    machine: String,
    pty: String,
    /// The last [`SCROLLBACK`] bytes, and the size; output is sent while this is held, so that a
    /// receiver made under it misses nothing and repeats nothing.
    state: Mutex<(Vec<u8>, (u16, u16))>,
    output: tokio::sync::broadcast::Sender<Vec<u8>>,
    running: std::sync::atomic::AtomicBool,
    opened: Mutex<Option<oneshot::Sender<Result<(), String>>>>,
}

impl PcTerm {
    fn event(&self, event: PtyEvent) {
        match event {
            PtyEvent::Opened => {
                if let Some(tx) = lock(&self.opened).take() {
                    let _ = tx.send(Ok(()));
                }
            }
            PtyEvent::Output { data } => {
                let Ok(bytes) = B64.decode(data) else { return };
                let mut state = lock(&self.state);
                state.0.extend_from_slice(&bytes);
                if state.0.len() > SCROLLBACK {
                    let cut = state.0.len() - SCROLLBACK;
                    state.0.drain(..cut);
                }
                let _ = self.output.send(bytes);
            }
            PtyEvent::Exit => self.end(),
            PtyEvent::Error { message } => match lock(&self.opened).take() {
                Some(tx) => {
                    let _ = tx.send(Err(message));
                }
                None => self.end(),
            },
        }
    }

    fn end(&self) {
        self.running.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    fn running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn send(&self, op: PtyOp) -> bool {
        self.hub.upgrade().is_some_and(|hub| {
            hub.try_send(
                &self.machine,
                &ToConnector::Pty {
                    v: MACHINE_WIRE,
                    pty: self.pty.clone(),
                    op,
                },
            )
        })
    }

    /// Tells the machine to close the terminal, waiting for room in its queue.
    fn close_on_machine(&self) {
        if let Some(hub) = self.hub.upgrade() {
            let (machine, pty) = (self.machine.clone(), self.pty.clone());
            tokio::spawn(async move {
                let close = ToConnector::Pty {
                    v: MACHINE_WIRE,
                    pty,
                    op: PtyOp::Close,
                };
                hub.send(&machine, &close).await;
            });
        }
    }

    fn forget(&self) {
        self.end();
        if let Some(hub) = self.hub.upgrade()
            && let Some(online) = lock(&hub.inner).online.get_mut(&self.machine)
        {
            online.ptys.remove(&self.pty);
        }
    }
}

impl azazel_remote::TermHandle for PcTerm {
    fn attach(&self) -> (Vec<u8>, (u16, u16), tokio::sync::broadcast::Receiver<Vec<u8>>) {
        let state = lock(&self.state);
        (state.0.clone(), state.1, self.output.subscribe())
    }
    fn input(&self, bytes: &[u8]) -> bool {
        // A full queue drops this input; only a terminal that has ended makes this false.
        if self.running() {
            self.send(PtyOp::Input {
                data: B64.encode(bytes),
            });
        }
        self.running()
    }
    fn resize(&self, rows: u16, columns: u16) {
        lock(&self.state).1 = (rows, columns);
        self.send(PtyOp::Resize { rows, cols: columns });
    }
    fn running(&self) -> bool {
        PcTerm::running(self)
    }
    fn close(&self) {
        self.close_on_machine();
        self.forget();
    }
    fn on_machine(&self) -> bool {
        true
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Machines {
    pub fn open(home: PathBuf, wait: Duration) -> Arc<Machines> {
        let file = home.join("serve").join("machines.json");
        let records: Vec<Record> = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let machines = Arc::new(Machines {
            home,
            file,
            wait,
            inner: Mutex::new(Inner {
                records: records.clone(),
                ..Inner::default()
            }),
            sockets: Mutex::default(),
            secrets: Mutex::default(),
        });
        for record in &records {
            machines.listen(&record.id);
        }
        machines
    }

    fn save(&self, inner: &mut Inner) -> Result<(), String> {
        let written = serde_json::to_vec_pretty(&inner.records)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                azazel_tools::util::write_atomic_private(&self.file, &text).map_err(|e| e.to_string())
            });
        match &written {
            // The whole list is written, so every removal before this is in it.
            Ok(()) => inner.unsaved.clear(),
            Err(e) => tracing::warn!("cannot save the machines: {e}"),
        }
        written
    }

    pub fn list(&self) -> Vec<MachineInfo> {
        let inner = lock(&self.inner);
        inner
            .records
            .iter()
            .map(|r| MachineInfo {
                id: r.id.clone(),
                name: r.name.clone(),
                os: r.os.clone(),
                online: inner.online.get(&r.id).is_some_and(|o| o.ready),
                last_seen: Some(r.last_seen.clone()),
                allow: r.allow.map_or("full", allow_name).to_string(),
                folders: r.folders.clone(),
            })
            .collect()
    }

    pub fn code(&self) -> MachineCode {
        let mut inner = lock(&self.inner);
        inner.codes.retain(|(_, at)| at.elapsed() < CODE_LIFETIME);
        let code: String = (0..8)
            .map(|_| CODE_ALPHABET[rand::random::<u32>() as usize % CODE_ALPHABET.len()] as char)
            .collect();
        inner.codes.push((code.clone(), Instant::now()));
        let expires = jiff::Timestamp::now()
            .checked_add(jiff::SignedDuration::from_secs(CODE_LIFETIME.as_secs() as i64))
            .map(|t| t.to_string())
            .unwrap_or_default();
        MachineCode { code, expires }
    }

    pub fn pair(self: &Arc<Self>, code: &str, name: &str, os: &str) -> Result<MachinePaired, StartError> {
        let wanted = code.trim().to_ascii_uppercase();
        let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let id: String = (0..12)
            .map(|_| CODE_ALPHABET[rand::random::<u32>() as usize % CODE_ALPHABET.len()] as char)
            .collect::<String>()
            .to_ascii_lowercase();
        let name = if name.trim().is_empty() { "pc" } else { name.trim() }.to_string();
        {
            let mut inner = lock(&self.inner);
            inner.codes.retain(|(_, at)| at.elapsed() < CODE_LIFETIME);
            let Some(at) = inner.codes.iter().position(|(c, _)| *c == wanted) else {
                return Err(StartError::Invalid("that code does not work".to_string()));
            };
            let used = inner.codes.remove(at);
            inner.records.push(Record {
                id: id.clone(),
                name: name.clone(),
                os: os.to_string(),
                token_hash: hash(&token),
                allow: None,
                folders: Vec::new(),
                tools: Vec::new(),
                last_seen: now(),
            });
            if let Err(e) = self.save(&mut inner) {
                inner.records.pop();
                inner.codes.push(used);
                return Err(StartError::Failed(format!("the pairing could not be saved: {e}")));
            }
        }
        self.listen(&id);
        Ok(MachinePaired { id, token, name })
    }

    pub fn revoke(&self, id: &str) -> Result<(), StartError> {
        let mut inner = lock(&self.inner);
        match inner.records.iter().position(|r| r.id == id) {
            Some(at) => {
                inner.records.remove(at);
            }
            None if inner.unsaved.contains(id) => {}
            None => return Err(StartError::Invalid("no such machine".to_string())),
        }
        if let Some(online) = inner.online.remove(id) {
            if let Ok(line) = serde_json::to_string(&ToConnector::Revoked { v: MACHINE_WIRE }) {
                let _ = online.tx.try_send(line);
            }
            lose(online, "this machine was revoked");
        }
        if let Some(token) = lock(&self.sockets).remove(id) {
            token.cancel();
        }
        if let Err(e) = self.save(&mut inner) {
            inner.unsaved.insert(id.to_string());
            return Err(StartError::Failed(format!(
                "the machine is cut off, but that could not be saved, so it would be back after a restart: \
                 {e}. Revoke it again."
            )));
        }
        Ok(())
    }

    /// Takes the WebSocket of the machine that owns `token`.
    pub fn attach(self: &Arc<Self>, token: &str) -> Result<MachineLink, StartError> {
        let wanted = hash(token);
        let (to_tx, to_rx) = mpsc::channel::<String>(256);
        let (from_tx, mut from_rx) = mpsc::channel::<String>(256);
        let (id, epoch) = {
            let mut inner = lock(&self.inner);
            let Some(record) = inner.records.iter().find(|r| r.token_hash == wanted) else {
                return Err(StartError::Invalid("unknown machine".to_string()));
            };
            let id = record.id.clone();
            inner.next_epoch += 1;
            let epoch = inner.next_epoch;
            let old = inner.online.insert(
                id.clone(),
                Online {
                    epoch,
                    tx: to_tx,
                    ready: false,
                    pending: HashMap::new(),
                    requests: HashMap::new(),
                    ptys: HashMap::new(),
                },
            );
            if let Some(old) = old {
                lose(old, "this machine connected again");
            }
            (id, epoch)
        };
        let this = self.clone();
        tokio::spawn(async move {
            while let Some(line) = from_rx.recv().await {
                if let Ok(message) = serde_json::from_str::<ToServer>(&line) {
                    this.on_message(&id, epoch, message).await;
                }
            }
            this.disconnected(&id, epoch);
        });
        Ok(MachineLink {
            from_machine: from_tx,
            to_machine: to_rx,
        })
    }

    async fn on_message(&self, id: &str, epoch: u64, message: ToServer) {
        let mut welcome = None;
        {
            let mut inner = lock(&self.inner);
            if inner.online.get(id).is_none_or(|o| o.epoch != epoch) {
                return;
            }
            match message {
                ToServer::Hello {
                    os,
                    allow,
                    folders,
                    tools,
                    ..
                } => {
                    if let Some(record) = inner.records.iter_mut().find(|r| r.id == id) {
                        record.os = os;
                        record.allow = Some(allow);
                        record.folders = folders;
                        record.tools = tools;
                        record.last_seen = now();
                    }
                    if let Some(online) = inner.online.get_mut(id) {
                        online.ready = true;
                        welcome = Some(online.tx.clone());
                    }
                    // Only what the machine says of itself: it says it again when it connects.
                    let _ = self.save(&mut inner);
                }
                ToServer::Update { call, update, .. } => {
                    if let Some(to) = inner.online.get(id).and_then(|o| o.pending.get(&call)) {
                        let _ = to.send(FromHub::Update { call, update });
                    }
                }
                ToServer::Done { call, output, .. } => {
                    if let Some(to) = inner.online.get_mut(id).and_then(|o| o.pending.remove(&call)) {
                        let _ = to.send(FromHub::Done { call, output });
                    }
                }
                ToServer::Pty { pty, event, .. } => {
                    if let Some(term) = inner.online.get(id).and_then(|o| o.ptys.get(&pty)) {
                        term.event(event);
                    }
                }
                ToServer::FoldersResult { request, result, .. }
                | ToServer::FsResult { request, result, .. } => {
                    if let Some(to) = inner.online.get_mut(id).and_then(|o| o.requests.remove(&request)) {
                        let _ = to.send(result);
                    }
                }
                ToServer::GitResult { .. } | ToServer::Pong { .. } => {}
            }
        }
        if let Some(tx) = welcome
            && let Ok(line) = serde_json::to_string(&ToConnector::Welcome {
                v: MACHINE_WIRE,
                machine_id: id.to_string(),
            })
        {
            let _ = tx.send(line).await;
        }
    }

    fn disconnected(&self, id: &str, epoch: u64) {
        let mut inner = lock(&self.inner);
        if inner.online.get(id).is_some_and(|o| o.epoch == epoch)
            && let Some(online) = inner.online.remove(id)
        {
            lose(
                online,
                "the connection to this machine was lost while this ran; it may or may not have finished",
            );
            if let Some(record) = inner.records.iter_mut().find(|r| r.id == id) {
                record.last_seen = now();
            }
            let _ = self.save(&mut inner);
        }
    }

    fn name_of(&self, id: &str) -> String {
        lock(&self.inner)
            .records
            .iter()
            .find(|r| r.id == id)
            .map_or_else(|| id.to_string(), |r| r.name.clone())
    }

    /// Waits up to `serve.machine_wait_secs` for the machine to be connected.
    async fn ready(&self, id: &str, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        loop {
            if lock(&self.inner).online.get(id).is_some_and(|o| o.ready) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// How long starting a session waits for its machine (`serve.machine_wait_secs`).
    pub fn wait(&self) -> Duration {
        self.wait
    }

    async fn send(&self, id: &str, message: &ToConnector) -> bool {
        let tx = lock(&self.inner).online.get(id).map(|o| o.tx.clone());
        let (Some(tx), Ok(line)) = (tx, serde_json::to_string(message)) else {
            return false;
        };
        tx.send(line).await.is_ok()
    }

    pub async fn folders(&self, id: &str, under: Option<&str>) -> Result<Folders, StartError> {
        let roots = lock(&self.inner)
            .records
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.folders.clone())
            .ok_or_else(|| StartError::Invalid("no such machine".to_string()))?;
        if let Some(under) = under {
            let listed = self.fs(id, "dirs", "", under, Duration::ZERO).await?;
            return serde_json::from_value(listed)
                .map_err(|e| StartError::Failed(format!("unexpected answer from the machine: {e}")));
        }
        Ok(Folders {
            at: None,
            parent: None,
            folders: roots
                .into_iter()
                .map(|path| Folder {
                    name: path.clone(),
                    path,
                    kind: FolderKind::Root,
                    trusted: true,
                    startable: true,
                })
                .collect(),
            anywhere: false,
        })
    }

    /// Asks the machine to look into its shared folders (`dirs`, `list`, `file`); the connector
    /// confines every path and hides secrets. The error is the machine's own words.
    /// Waits up to `wait` for an offline machine to connect: a page that asks for files passes
    /// zero and wants an answer now; starting a session passes [`wait`](Self::wait).
    pub async fn fs(
        &self,
        id: &str,
        op: &str,
        root: &str,
        path: &str,
        wait: Duration,
    ) -> Result<Value, StartError> {
        let name = self.name_of(id);
        if !self.ready(id, wait).await {
            return Err(StartError::Unavailable(format!("{name} is offline")));
        }
        let request = format!("f{:016x}", rand::random::<u64>());
        let (tx, rx) = oneshot::channel();
        match lock(&self.inner).online.get_mut(id) {
            Some(online) => online.requests.insert(request.clone(), tx),
            None => return Err(StartError::Unavailable(format!("{name} is offline"))),
        };
        let asked = ToConnector::Fs {
            v: MACHINE_WIRE,
            request: request.clone(),
            op: op.to_string(),
            root: root.to_string(),
            path: path.to_string(),
        };
        let answer = if self.send(id, &asked).await {
            tokio::time::timeout(Duration::from_secs(20), rx)
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            None
        };
        let Some(answer) = answer else {
            if let Some(online) = lock(&self.inner).online.get_mut(id) {
                online.requests.remove(&request);
            }
            return Err(StartError::Unavailable(format!("{name} did not answer")));
        };
        match answer["error"].as_str() {
            Some(error) => Err(StartError::Invalid(error.to_string())),
            None => Ok(answer["ok"].clone()),
        }
    }

    /// A terminal on the machine, in `cwd`, which the machine confines. Needs `allow = "full"`.
    pub async fn open_pty(
        self: &Arc<Self>,
        id: &str,
        cwd: &str,
        size: (u16, u16),
    ) -> Result<Arc<PcTerm>, String> {
        let name = self.name_of(id);
        let allowed = lock(&self.inner)
            .records
            .iter()
            .find(|r| r.id == id)
            .is_some_and(|r| r.allow == Some(Allow::Full));
        if !allowed {
            return Err(format!(
                "{name} does not allow terminals (it needs allow = \"full\")"
            ));
        }
        if !self.ready(id, self.wait).await {
            return Err(format!("{name} is offline"));
        }
        let pty = format!("t{:016x}", rand::random::<u64>());
        let (tx, rx) = oneshot::channel();
        let term = Arc::new(PcTerm {
            hub: Arc::downgrade(self),
            machine: id.to_string(),
            pty: pty.clone(),
            state: Mutex::new((Vec::new(), size)),
            output: tokio::sync::broadcast::channel(256).0,
            running: std::sync::atomic::AtomicBool::new(true),
            opened: Mutex::new(Some(tx)),
        });
        {
            let mut inner = lock(&self.inner);
            let Some(online) = inner.online.get_mut(id) else {
                return Err(format!("{name} is offline"));
            };
            online.ptys.retain(|_, t| t.running());
            if online.ptys.len() >= MAX_PTYS {
                return Err(format!("{name} has {MAX_PTYS} terminals open already"));
            }
            online.ptys.insert(pty.clone(), term.clone());
        }
        let open = ToConnector::Pty {
            v: MACHINE_WIRE,
            pty,
            op: PtyOp::Open {
                cwd: cwd.to_string(),
                rows: size.0,
                cols: size.1,
            },
        };
        let opened = if self.send(id, &open).await {
            match tokio::time::timeout(Duration::from_secs(15), rx).await {
                Ok(Ok(done)) => done,
                _ => Err(format!("{name} did not open the terminal")),
            }
        } else {
            Err(format!("{name} is offline"))
        };
        if let Err(why) = opened {
            // A late `Opened` must not leave a terminal running on the PC.
            term.close_on_machine();
            term.forget();
            return Err(why);
        }
        Ok(term)
    }

    /// Sends without waiting; false when the machine is gone or its queue is full.
    fn try_send(&self, id: &str, message: &ToConnector) -> bool {
        let tx = lock(&self.inner).online.get(id).map(|o| o.tx.clone());
        let (Some(tx), Ok(line)) = (tx, serde_json::to_string(message)) else {
            return false;
        };
        tx.try_send(line).is_ok()
    }

    /// The machine a new session may start on, with the folders it shares.
    pub fn check_start(&self, id: &str, cwd: &str) -> Result<(), StartError> {
        let inner = lock(&self.inner);
        let Some(record) = inner.records.iter().find(|r| r.id == id) else {
            return Err(StartError::Invalid("no such machine".to_string()));
        };
        let inside = record.folders.iter().any(|f| {
            let (f, c) = (f.trim_end_matches(['/', '\\']), cwd.trim_end_matches(['/', '\\']));
            c == f || c.starts_with(&format!("{f}/")) || c.starts_with(&format!("{f}\\"))
        });
        if !inside {
            return Err(StartError::Refused(format!(
                "{cwd} is not in a folder {} shares",
                record.name
            )));
        }
        Ok(())
    }

    fn listen(self: &Arc<Self>, id: &str) {
        let Ok(name) = socket_name(&self.home, id) else {
            return;
        };
        let listener = match socket::listen(&name) {
            Ok(listener) => listener,
            Err(e) => {
                tracing::warn!("cannot listen for the sessions of machine {id}: {e}");
                return;
            }
        };
        let cancel = CancellationToken::new();
        if let Some(old) = lock(&self.sockets).insert(id.to_string(), cancel.clone()) {
            old.cancel();
        }
        let (this, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    accepted = listener.accept() => match accepted {
                        Ok(stream) => {
                            let (this, id) = (this.clone(), id.clone());
                            tokio::spawn(async move { this.session_connection(&id, stream).await });
                        }
                        Err(_) => return,
                    }
                }
            }
        });
    }

    async fn session_connection(
        self: Arc<Self>,
        id: &str,
        stream: interprocess::local_socket::tokio::Stream,
    ) {
        let (mut reader, mut writer) = socket::halves(stream);
        let (reply, mut replies) = mpsc::unbounded_channel::<FromHub>();
        tokio::spawn(async move {
            while let Some(message) = replies.recv().await {
                let Ok(mut line) = serde_json::to_string(&message) else {
                    continue;
                };
                line.push('\n');
                if writer.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        // The session's call ids and the hub's own: providers reuse ids (`call_1`), so two sessions
        // on one machine would otherwise share a cancel token and a pending entry.
        let calls: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Ok(message) = serde_json::from_str::<ToHub>(&line) else {
                continue;
            };
            match message {
                ToHub::Info { .. } => {
                    let (record, online) = {
                        let inner = lock(&self.inner);
                        (
                            inner.records.iter().find(|r| r.id == id).cloned(),
                            inner.online.get(id).is_some_and(|o| o.ready),
                        )
                    };
                    if let Some(r) = record {
                        let _ = reply.send(FromHub::Info {
                            name: r.name,
                            os: r.os,
                            online,
                            allow: r.allow,
                            tools: r.tools,
                        });
                    }
                }
                ToHub::Cancel { host, call, secret } => {
                    if !self.bound(&host, id, &secret) {
                        continue;
                    }
                    let Some(call) = lock(&calls).get(&call).cloned() else {
                        continue;
                    };
                    self.send(
                        id,
                        &ToConnector::Cancel {
                            v: MACHINE_WIRE,
                            call,
                        },
                    )
                    .await;
                }
                ToHub::End {
                    host,
                    session,
                    secret,
                    ..
                } => {
                    if !self.bound(&host, id, &secret) {
                        continue;
                    }
                    self.release(&host, &secret);
                    self.send(
                        id,
                        &ToConnector::EndSession {
                            v: MACHINE_WIRE,
                            session,
                        },
                    )
                    .await;
                }
                ToHub::Call {
                    host,
                    call,
                    session,
                    agent,
                    tool,
                    input,
                    cwd,
                    machine: _,
                    secret,
                } => {
                    if !self.bound(&host, id, &secret) {
                        let _ = reply.send(FromHub::Done {
                            call,
                            output: WireOutput::error("this session is not started on that machine"),
                        });
                        continue;
                    }
                    let unique = format!("{host}/{call}/{}", rand::random::<u32>());
                    lock(&calls).insert(call, unique.clone());
                    let call = unique;
                    let (this, reply, id) = (self.clone(), reply.clone(), id.to_string());
                    tokio::spawn(async move {
                        this.run_call(&id, reply, call, session, agent, tool, input, cwd)
                            .await;
                    });
                }
            }
        }
        // The session went away: what it still had running is stopped.
        let left: Vec<String> = std::mem::take(&mut *lock(&calls)).into_values().collect();
        for call in left {
            // Only what has not finished: a finished call's id means nothing to the machine.
            if !lock(&self.inner)
                .online
                .get(id)
                .is_some_and(|o| o.pending.contains_key(&call))
            {
                continue;
            }
            self.send(
                id,
                &ToConnector::Cancel {
                    v: MACHINE_WIRE,
                    call,
                },
            )
            .await;
        }
    }

    /// A new random secret for the session `host`, kept in memory only.
    pub fn secret_for(&self, host: &str) -> String {
        let secret = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        lock(&self.secrets).insert(host.to_string(), secret.clone());
        secret
    }

    /// Whether the background session `host` was started on machine `id` and `secret` is the one
    /// it was given: the socket is open to every process of this user, so a name is not proof.
    fn bound(&self, host: &str, id: &str, secret: &str) -> bool {
        self.secret_ok(host, secret) && self.started_on(host, id)
    }

    /// Forgets the secret of a session that ended; refused (false) when `secret` is not its own.
    fn release(&self, host: &str, secret: &str) -> bool {
        let ok = self.secret_ok(host, secret);
        if ok {
            lock(&self.secrets).remove(host);
        }
        ok
    }

    fn secret_ok(&self, host: &str, secret: &str) -> bool {
        !secret.is_empty() && lock(&self.secrets).get(host).is_some_and(|s| s == secret)
    }

    fn started_on(&self, host: &str, id: &str) -> bool {
        crate::running::read_entry(&self.home, host)
            .is_some_and(|e| e.args.windows(2).any(|w| w[0] == "--machine" && w[1] == id))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_call(
        &self,
        id: &str,
        reply: mpsc::UnboundedSender<FromHub>,
        call: String,
        session: String,
        agent: String,
        tool: String,
        input: Value,
        cwd: String,
    ) {
        let name = self.name_of(id);
        let fail = |text: String| {
            let _ = reply.send(FromHub::Done {
                call: call.clone(),
                output: WireOutput::error(text),
            });
        };
        if !self.ready(id, self.wait).await {
            return fail(format!(
                "{name} is offline and did not reconnect within {} seconds",
                self.wait.as_secs()
            ));
        }
        {
            let mut inner = lock(&self.inner);
            let Some(online) = inner.online.get_mut(id) else {
                drop(inner);
                return fail(format!("{name} is offline"));
            };
            online.pending.insert(call.clone(), reply.clone());
        }
        let sent = self
            .send(
                id,
                &ToConnector::Call {
                    v: MACHINE_WIRE,
                    call: call.clone(),
                    session,
                    agent,
                    tool,
                    input,
                    cwd,
                },
            )
            .await;
        if !sent {
            if let Some(online) = lock(&self.inner).online.get_mut(id) {
                online.pending.remove(&call);
            }
            fail(format!(
                "{name} dropped the connection before this ran; it did not run"
            ));
        }
    }
}

fn lose(online: Online, why: &str) {
    for term in online.ptys.values() {
        term.end();
    }
    for (call, to) in online.pending {
        let _ = to.send(FromHub::Done {
            call,
            output: WireOutput::error(why),
        });
    }
}

fn allow_name(allow: Allow) -> &'static str {
    match allow {
        Allow::Read => "read",
        Allow::Edit => "edit",
        Allow::Full => "full",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_known_only_by_the_secret_it_was_started_with() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Machines::open(dir.path().to_path_buf(), Duration::from_secs(1));
        let secret = hub.secret_for("host1");
        assert!(hub.secret_ok("host1", &secret));
        assert!(!hub.secret_ok("host1", ""));
        assert!(!hub.secret_ok("host1", "guess"));
        assert!(!hub.secret_ok("host2", &secret));
        assert!(!hub.release("host1", "wrong"));
        assert!(hub.secret_ok("host1", &secret));
        assert!(hub.release("host1", &secret));
        assert!(!hub.secret_ok("host1", &secret));
    }

    #[tokio::test]
    async fn a_burst_of_input_keeps_the_terminal_and_a_close_reaches_the_pc() {
        use azazel_remote::TermHandle;
        let dir = tempfile::tempdir().unwrap();
        let hub = Machines::open(dir.path().to_path_buf(), Duration::from_secs(2));
        let code = hub.code().code;
        let paired = hub.pair(&code, "pc", "linux").unwrap();
        let mut link = hub.attach(&paired.token).unwrap();
        let hello = ToServer::Hello {
            v: MACHINE_WIRE,
            version: "x".into(),
            os: "linux".into(),
            name: "pc".into(),
            folders: vec!["/shared".into()],
            allow: Allow::Full,
            tools: Vec::new(),
        };
        link.from_machine
            .send(serde_json::to_string(&hello).unwrap())
            .await
            .unwrap();
        let opening = {
            let (hub, id) = (hub.clone(), paired.id.clone());
            tokio::spawn(async move { hub.open_pty(&id, "/shared", (24, 80)).await })
        };
        let pty = loop {
            let line = link.to_machine.recv().await.unwrap();
            if let Ok(ToConnector::Pty {
                pty,
                op: PtyOp::Open { .. },
                ..
            }) = serde_json::from_str(&line)
            {
                break pty;
            }
        };
        let opened = ToServer::Pty {
            v: MACHINE_WIRE,
            pty: pty.clone(),
            event: PtyEvent::Opened,
        };
        link.from_machine
            .send(serde_json::to_string(&opened).unwrap())
            .await
            .unwrap();
        let term = opening.await.unwrap().unwrap();
        // Nobody reads the machine's queue: far more input than it holds must not end the terminal.
        for _ in 0..2000 {
            assert!(term.input(b"x"));
        }
        assert!(term.running());
        term.close();
        let mut seen = false;
        while let Some(line) = link.to_machine.recv().await {
            if let Ok(ToConnector::Pty { op: PtyOp::Close, .. }) = serde_json::from_str(&line) {
                seen = true;
                break;
            }
        }
        assert!(seen, "the PC never got the close");
    }

    #[tokio::test]
    async fn files_of_an_offline_pc_fail_at_once_as_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Machines::open(dir.path().to_path_buf(), Duration::from_secs(60));
        let started = Instant::now();
        let err = hub
            .fs("pcnone", "list", "/shared", "", Duration::ZERO)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, StartError::Unavailable(why) if why.contains("offline")),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_start_waits_for_an_offline_pc_to_connect() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Machines::open(dir.path().to_path_buf(), Duration::from_secs(10));
        let code = hub.code().code;
        let paired = hub.pair(&code, "pc", "linux").unwrap();
        let asking = {
            let (hub, id) = (hub.clone(), paired.id.clone());
            tokio::spawn(async move { hub.fs(&id, "dirs", "", "/shared", hub.wait()).await })
        };
        let mut link = hub.attach(&paired.token).unwrap();
        let hello = ToServer::Hello {
            v: MACHINE_WIRE,
            version: "x".into(),
            os: "linux".into(),
            name: "pc".into(),
            folders: vec!["/shared".into()],
            allow: Allow::Full,
            tools: Vec::new(),
        };
        link.from_machine
            .send(serde_json::to_string(&hello).unwrap())
            .await
            .unwrap();
        let request = loop {
            let line = link.to_machine.recv().await.unwrap();
            if let Ok(ToConnector::Fs { request, .. }) = serde_json::from_str(&line) {
                break request;
            }
        };
        let answer = ToServer::FsResult {
            v: MACHINE_WIRE,
            request,
            result: serde_json::json!({ "ok": { "at": "/shared" } }),
        };
        link.from_machine
            .send(serde_json::to_string(&answer).unwrap())
            .await
            .unwrap();
        let got = asking.await.unwrap().unwrap();
        assert_eq!(got["at"], "/shared");
    }

    #[tokio::test]
    async fn a_revoke_that_cannot_be_saved_says_so_and_can_be_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Machines::open(dir.path().to_path_buf(), Duration::from_secs(1));
        let hub = open();
        let code = hub.code().code;
        let paired = hub.pair(&code, "pc", "linux").unwrap();
        let file = dir.path().join("serve").join("machines.json");
        let saved = std::fs::read(&file).unwrap();
        // A folder where the file belongs: nothing can be written there.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();

        let next = hub.code().code;
        assert!(matches!(
            hub.pair(&next, "two", "linux"),
            Err(StartError::Failed(_))
        ));
        assert_eq!(hub.list().len(), 1);
        for _ in 0..2 {
            assert!(matches!(hub.revoke(&paired.id), Err(StartError::Failed(_))));
        }
        assert!(hub.attach(&paired.token).is_err(), "cut off all the same");

        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, saved).unwrap();
        hub.revoke(&paired.id).unwrap();
        assert!(open().attach(&paired.token).is_err());
        assert!(matches!(hub.revoke(&paired.id), Err(StartError::Invalid(_))));
    }

    #[test]
    fn a_long_folder_survives_the_project_id() {
        let root = format!("/shared/{}", "d/".repeat(195));
        assert!(root.len() >= 390);
        let id = project_id("abcdefghijkl", &root);
        assert!(id.len() <= 1024);
        assert!(
            id.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_eq!(parse_project(&id), Some(("abcdefghijkl".to_string(), root)));
    }
}
