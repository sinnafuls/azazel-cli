//! `GET /api/term/{session}`: a shell in the session's folder for a browser's terminal, over a
//! WebSocket of its own. Output and input are binary messages; control (`ready`, `reset`, `exit`,
//! `resize`, `close`) is JSON text. It is not carried on the session's socket, whose lines are
//! commands for the agent and pass the policy one by one.
//!
//! A shell belongs to one device, one session (or project) and one shell id (`?shell=`; none is the
//! first shell, as before) and outlives the socket, so that a reconnect
//! attaches to it and is replayed the screen. It ends when the device signs out, expires or is
//! revoked, when the session ends, when the server stops, when the browser closes it, or when no
//! browser has been attached for [`DETACHED`].

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::broadcast::error::RecvError;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::TermHandle;
use crate::auth::Device;
use crate::limits::{Bucket, Connections, since_epoch};
use crate::server::Shared;

/// Shells one device may hold open, and all devices together.
pub(crate) const PER_DEVICE: usize = 3;
pub(crate) const IN_ALL: usize = 8;
/// How long a shell lives with no browser attached.
const DETACHED: Duration = Duration::from_secs(600);
const SEND_LIMIT: Duration = Duration::from_secs(30);
/// The longest input message taken: the page cuts a paste into pieces.
const INPUT_LIMIT: usize = 64 * 1024;
/// The longest control message (`resize`, `close`) taken.
const CONTROL_LIMIT: usize = 1024;

/// Whose folder a shell is in: a session's or a project's (the two id spaces are separate).
#[derive(Clone, PartialEq, Eq, Hash)]
enum Scope {
    Session(String),
    Project(String),
}

/// (device, scope, shell id).
type Key = (String, Scope, String);

/// What the page asked for when it opened the socket.
pub(crate) struct Open {
    pub size: (u16, u16),
    /// The shell's id among the device's shells of this session; empty for the first.
    pub shell: String,
    pub project: bool,
}

/// Whether `shell` is an id the page may name: a few letters, digits, `-` or `_`.
pub(crate) fn valid_shell(shell: &str) -> bool {
    (1..=8).contains(&shell.len())
        && shell
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) struct Entry {
    handle: Arc<dyn TermHandle>,
    /// How many sockets are attached, and since when none is; one lock, so that the two agree.
    state: Mutex<(usize, Option<Instant>)>,
}

impl Entry {
    fn state(&self) -> std::sync::MutexGuard<'_, (usize, Option<Instant>)> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The open shells by (device, session, shell).
#[derive(Default)]
pub(crate) struct Terms(
    Mutex<HashMap<Key, Arc<Entry>>>,
    Mutex<HashMap<String, (std::time::SystemTime, u32)>>,
    /// Shells being started: counted against the caps and held from the check of the caps to the
    /// entry's insertion, so that concurrent opens cannot pass the caps together or start two
    /// shells for one key, while a slow start (a PC) blocks nobody else.
    Mutex<HashSet<Key>>,
);

/// What a socket that wants a shell is told to do.
enum Claim<'a> {
    Have(Arc<Entry>),
    /// Another socket is starting this very shell: look again shortly.
    Busy,
    /// Room was reserved; start the shell, then insert it before dropping this.
    Reserved(Reservation<'a>),
}

struct Reservation<'a>(&'a Terms, Key);

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.0.2.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}

impl Terms {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Arc<Entry>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Notes that `device` opened a shell, for the devices page.
    fn note_opened(&self, device: &str, at: std::time::SystemTime) {
        let mut opened = self.1.lock().unwrap_or_else(|e| e.into_inner());
        let row = opened.entry(device.to_string()).or_insert((at, 0));
        *row = (at, row.1 + 1);
    }

    /// When `device` last opened a shell and how many it has opened.
    pub(crate) fn opened_by(&self, device: &str) -> Option<(std::time::SystemTime, u32)> {
        self.1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(device)
            .copied()
    }

    fn remove(&self, key: &Key, entry: &Arc<Entry>) {
        let mut all = self.lock();
        if all.get(key).is_some_and(|found| Arc::ptr_eq(found, entry)) {
            all.remove(key);
        }
        entry.handle.close();
    }

    /// The running shell of `key`, or room reserved for a new one; `Err` says which cap is reached.
    /// A shell on a PC has the PC's own cap and does not count against the server's.
    fn claim(&self, key: &Key) -> Result<Claim<'_>, String> {
        let all = self.lock();
        let mut pending = self.2.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = all.get(key).filter(|entry| entry.handle.running()) {
            return Ok(Claim::Have(entry.clone()));
        }
        if pending.contains(key) {
            return Ok(Claim::Busy);
        }
        let replaces = usize::from(all.contains_key(key));
        let mine =
            all.keys().filter(|k| k.0 == key.0).count() + pending.iter().filter(|k| k.0 == key.0).count();
        if mine - replaces >= PER_DEVICE {
            return Err(format!(
                "this device already has {PER_DEVICE} shells open: close one first"
            ));
        }
        let replaced = usize::from(all.get(key).is_some_and(|e| !e.handle.on_machine()));
        let here = all.values().filter(|e| !e.handle.on_machine()).count() + pending.len();
        if here - replaced >= IN_ALL {
            return Err("the server already has as many shells open as it allows".to_string());
        }
        pending.insert(key.clone());
        Ok(Claim::Reserved(Reservation(self, key.clone())))
    }
}

async fn close<S: AsyncRead + AsyncWrite + Unpin>(socket: &mut WebSocketStream<S>, code: u16, reason: &str) {
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.chars().take(100).collect::<String>().into(),
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), socket.close(Some(frame))).await;
}

/// Whether the sign-in of `device` has ended by now.
async fn signed_out(shared: &Shared, device: &Device) -> bool {
    let now = shared.auth.now();
    shared.expiry_of(device).await.is_none_or(|ends| ends <= now)
}

/// Returns when the sign-in of `device` has ended; the page's requests may move the expiry, so
/// it is asked again each time the time it named has passed.
async fn expired(shared: &Shared, device: &Device) {
    let mut left = device
        .expires
        .duration_since(shared.auth.now())
        .unwrap_or_default();
    loop {
        tokio::time::sleep(left).await;
        let now = shared.auth.now();
        match shared
            .expiry_of(device)
            .await
            .and_then(|ends| ends.duration_since(now).ok())
            .filter(|left| !left.is_zero())
        {
            Some(more) => left = more,
            None => return,
        }
    }
}

fn control(value: Value) -> Message {
    Message::text(value.to_string())
}

pub(crate) async fn run<S>(
    shared: Arc<Shared>,
    mut socket: WebSocketStream<S>,
    device: Option<Device>,
    id: String,
    open: Open,
    peer: std::net::IpAddr,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Open { size, shell, project } = open;
    let Some(device) = device else {
        return close(&mut socket, 4401, "not signed in").await;
    };
    // Checked after the upgrade as before it: the grants are the boundary.
    if let Err(why) = crate::policy::terminal_allowed(device.access, shared.grants) {
        return close(&mut socket, 4403, &why).await;
    }
    let Some(_place) = Connections::acquire(&shared.connections, &device.id) else {
        return close(&mut socket, 4409, "too many connections").await;
    };
    // The session's own connection tells when it ends; a project has none.
    let (mut conn, cwd) = if project {
        (None, String::new())
    } else {
        let conn = match crate::ws::reach(&shared, &device, &id).await {
            Ok(conn) => conn,
            Err((code, why)) => return close(&mut socket, code, &why).await,
        };
        let cwd = shared
            .sessions
            .list()
            .await
            .into_iter()
            .find(|session| session.id == id)
            .map(|session| session.cwd);
        let Some(cwd) = cwd else {
            return close(&mut socket, 4404, "no such session").await;
        };
        (Some(conn), cwd)
    };
    let key = (
        device.id.clone(),
        if project {
            Scope::Project(id.clone())
        } else {
            Scope::Session(id.clone())
        },
        shell,
    );
    let entry = loop {
        match shared.terms.claim(&key) {
            Err(why) => return close(&mut socket, 4429, &why).await,
            Ok(Claim::Have(entry)) => break entry,
            Ok(Claim::Busy) => tokio::time::sleep(Duration::from_millis(50)).await,
            Ok(Claim::Reserved(_hold)) => {
                let who = format!("device {}", device.id);
                let spawned = if project {
                    shared.sessions.project_terminal(&id, size, &who).await
                } else {
                    shared.sessions.spawn_terminal(&id, &cwd, size, &who).await
                };
                let handle = match spawned {
                    Ok(handle) => handle,
                    Err(why) => return close(&mut socket, 4500, &why).await,
                };
                shared.terms.note_opened(&device.id, shared.auth.now());
                tracing::info!("terminal opened: device {} session {id} from {peer}", device.id);
                // The owner at the server's own terminal sees it, as with pairing.
                let what = if project { "project" } else { "session" };
                eprintln!(
                    "A terminal was opened in {what} {id} by device {} from {peer}.",
                    device.id
                );
                let entry = Arc::new(Entry {
                    handle,
                    state: Mutex::new((0, None)),
                });
                if let Some(old) = shared.terms.lock().insert(key.clone(), entry.clone()) {
                    old.handle.close();
                }
                let (watched, cancel, server, key, owner) = (
                    entry.clone(),
                    device.cancel.clone(),
                    shared.clone(),
                    key.clone(),
                    device.clone(),
                );
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            _ = cancel.cancelled() => break,
                            _ = expired(&server, &owner) => break,
                            _ = server.cancel.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_secs(2)) => {
                                let idle = watched.state().1.is_some_and(|since| since.elapsed() >= DETACHED);
                                if !watched.handle.running() || idle {
                                    break;
                                }
                            }
                        }
                    }
                    server.terms.remove(&key, &watched);
                });
                break entry;
            }
        }
    };
    {
        let mut state = entry.state();
        state.0 += 1;
        state.1 = None;
    }
    tracing::info!("terminal attached: device {} session {id} from {peer}", device.id);
    let ended = attached(&shared, &mut socket, &device, &entry, conn.as_mut()).await;
    {
        let mut state = entry.state();
        state.0 -= 1;
        if state.0 == 0 {
            state.1 = Some(Instant::now());
        }
    }
    tracing::info!(
        "terminal detached: device {} session {id} from {peer}, shell ended: {ended}",
        device.id
    );
    if ended {
        shared.terms.remove(&key, &entry);
    }
}

/// Serves one attached socket; true when the shell or its session is over.
async fn attached<S: AsyncRead + AsyncWrite + Unpin>(
    shared: &Arc<Shared>,
    socket: &mut WebSocketStream<S>,
    device: &Device,
    entry: &Arc<Entry>,
    mut conn: Option<&mut crate::Conn>,
) -> bool {
    let (replay, (rows, columns), mut output) = entry.handle.attach();
    let ready = control(json!({ "type": "ready", "rows": rows, "cols": columns }));
    if socket.send(ready).await.is_err() {
        return false;
    }
    if !replay.is_empty() && socket.send(Message::binary(replay)).await.is_err() {
        return false;
    }
    let mut bucket = Bucket::new(200.0, 400.0, since_epoch(shared.auth.now()));
    let keepalive = shared.keepalive;
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + keepalive.every, keepalive.every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // A browser answers pings by itself; a peer that vanished never does, and would keep the
    // shell attached for ever.
    let mut answer_by: Option<tokio::time::Instant> = None;
    // The shell's own end is polled: the trait offers no signal for it.
    let mut alive = tokio::time::interval(Duration::from_millis(500));
    alive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let silent = async {
            match answer_by {
                Some(by) => tokio::time::sleep_until(by).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = silent => {
                close(socket, 4410, "no answer to a ping").await;
                return false;
            }
            _ = alive.tick() => {
                if !entry.handle.running() {
                    // An expired sign-in ends the session, and with it the shell; say why.
                    if device.cancel.is_cancelled() || signed_out(shared, device).await {
                        close(socket, 4401, "the device has expired").await;
                        return true;
                    }
                    let _ = socket.send(control(json!({ "type": "exit" }))).await;
                    close(socket, 1000, "the shell ended").await;
                    return true;
                }
            }
            _ = ping.tick() => {
                match tokio::time::timeout(SEND_LIMIT, socket.send(Message::Ping(Vec::new().into()))).await {
                    Ok(Ok(())) => {
                        answer_by.get_or_insert(tokio::time::Instant::now() + keepalive.wait);
                    }
                    _ => return false,
                }
            }
            _ = device.cancel.cancelled() => {
                close(socket, 4401, "signed out").await;
                return true;
            }
            _ = expired(shared, device) => {
                close(socket, 4401, "the device has expired").await;
                return true;
            }
            _ = shared.cancel.cancelled() => {
                close(socket, 1001, "the server stopped").await;
                return true;
            }
            // The session's lines are not for this socket; the end of the session is.
            line = async {
                match conn.as_mut() {
                    Some(conn) => conn.frames.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if line.is_none() {
                    // An expired or cancelled sign-in also ends the session's connection; say why.
                    if device.cancel.is_cancelled() || signed_out(shared, device).await {
                        close(socket, 4401, "the device has expired").await;
                    } else {
                        close(socket, 1000, "the session ended").await;
                    }
                    return true;
                }
            }
            chunk = output.recv() => match chunk {
                Ok(bytes) => {
                    match tokio::time::timeout(SEND_LIMIT, socket.send(Message::binary(bytes))).await {
                        Ok(Ok(())) => {}
                        _ => return false,
                    }
                }
                // A browser that read too slowly is given the screen again instead of the lost output.
                Err(RecvError::Lagged(_)) => {
                    let (replay, (rows, columns), fresh) = entry.handle.attach();
                    output = fresh;
                    let reset = control(json!({ "type": "reset", "rows": rows, "cols": columns }));
                    if socket.send(reset).await.is_err() || socket.send(Message::binary(replay)).await.is_err() {
                        return false;
                    }
                }
                Err(RecvError::Closed) => {
                    let _ = socket.send(control(json!({ "type": "exit" }))).await;
                    close(socket, 1000, "the shell ended").await;
                    return true;
                }
            },
            message = socket.next() => {
                let message = match message {
                    None | Some(Err(_)) => return false,
                    Some(Ok(message)) => message,
                };
                answer_by = None;
                if matches!(message, Message::Binary(_) | Message::Text(_)) && !bucket.take(since_epoch(shared.auth.now())) {
                    close(socket, 4429, "too much input: slow down").await;
                    return false;
                }
                match message {
                    Message::Binary(bytes) => {
                        if bytes.len() > INPUT_LIMIT {
                            close(socket, 1009, "too much input at once").await;
                            return false;
                        }
                        if !entry.handle.input(&bytes) {
                            let _ = socket.send(control(json!({ "type": "exit" }))).await;
                            close(socket, 1000, "the shell ended").await;
                            return true;
                        }
                    }
                    Message::Text(text) => {
                        if text.len() > CONTROL_LIMIT {
                            close(socket, 1009, "the message is too large").await;
                            return false;
                        }
                        let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                        match value["type"].as_str() {
                            Some("resize") => {
                                let side = |name: &str| value[name].as_u64().map(|n| n.clamp(1, 500) as u16);
                                if let (Some(rows), Some(cols)) = (side("rows"), side("cols")) {
                                    entry.handle.resize(rows, cols);
                                }
                            }
                            Some("close") => {
                                let _ = socket.send(control(json!({ "type": "exit" }))).await;
                                close(socket, 1000, "closed").await;
                                return true;
                            }
                            _ => {}
                        }
                    }
                    Message::Close(_) => return false,
                    _ => {}
                }
            }
        }
    }
}
