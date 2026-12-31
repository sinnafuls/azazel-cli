//! One WebSocket: the session's lines go out as text messages, the client's messages go in as
//! lines, after the policy has seen them.

use std::sync::Arc;
use std::time::Duration;

use azazel_protocol::{Frame, Response};
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::Access;
use crate::auth::Device;
use crate::limits::{Bucket, Connections, since_epoch};
use crate::policy::{self, Grants};
use crate::server::Shared;

/// Frames that may wait for a client that reads slowly; a client that lets this many pile up is
/// cut off and resumes with `since`.
pub(crate) const QUEUE: usize = 4096;
/// How long one message may take to reach the client.
const SEND_LIMIT: Duration = Duration::from_secs(30);

/// When to ping a client and how long to wait for any sign of life after a ping. A browser answers
/// pings by itself; a peer that vanished (a laptop that slept, a dropped tunnel) never does, and
/// without this its socket, its slot among the connections and its session link would stay for ever.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Keepalive {
    pub every: Duration,
    pub wait: Duration,
}

impl Default for Keepalive {
    fn default() -> Keepalive {
        Keepalive {
            every: Duration::from_secs(25),
            wait: Duration::from_secs(20),
        }
    }
}

async fn close<S: AsyncRead + AsyncWrite + Unpin>(socket: &mut WebSocketStream<S>, code: u16, reason: &str) {
    let reason: String = reason.chars().take(100).collect();
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), socket.close(Some(frame))).await;
}

/// The connection to the session `id` for `device`. Only a control device may make opening it
/// start a process, within its limit of starts. The error is a close code and the reason.
pub(crate) async fn reach(shared: &Shared, device: &Device, id: &str) -> Result<crate::Conn, (u16, String)> {
    let opened = if device.access == Access::Control && shared.sessions.dormant(id).await {
        if !shared.may_start(&device.id) {
            return Err((4409, "too many sessions started: wait a minute".into()));
        }
        shared.sessions.open(id).await
    } else if device.access == Access::Control {
        shared.sessions.open(id).await
    } else {
        match shared.sessions.watch(id).await {
            Err(why) if shared.sessions.dormant(id).await => return Err((4403, why)),
            opened => opened,
        }
    };
    opened.map_err(|why| (4404, why))
}

/// A response the client reads like any other.
fn answer(response: Response) -> Message {
    Message::text(serde_json::to_string(&Frame::Response(response)).unwrap_or_default())
}

/// A command the server does not take from this device; the response says so with a `code` the
/// page can rely on.
fn refusal(id: Value, why: impl Into<String>) -> Message {
    answer(Response::refused(id, why))
}

/// A line that is not a command, or a command sent too fast.
fn failure(id: Value, why: impl Into<String>) -> Message {
    answer(Response::err(id, why))
}

/// Whether `line` is a `browser_frame` that should be dropped because `queued` lines already wait
/// for this client: a slow device sees fewer pictures instead of being cut off.
fn stale_frame(line: &str, queued: usize) -> bool {
    queued > 1 && line.starts_with(r#"{"type":"browser_frame""#)
}

/// Whether `line` tells of the agents' browser: its picture or its state (address and title).
fn is_browser_line(line: &str) -> bool {
    // Most lines are neither: look at the text before parsing. The type is read from the parsed
    // line, as a line that was redacted and written again need not start with it.
    if !line.contains("\"browser_") {
        return false;
    }
    serde_json::from_str::<Value>(line)
        .is_ok_and(|frame| matches!(frame["type"].as_str(), Some("browser_frame" | "browser_state")))
}

/// Whether this device may be told what the agents' browser does: a control link, or a view link
/// when `remote.view_browser` is on. A session sends these only to a client that asked, which the
/// policy lets a view link do only then; this keeps the address of a page from a device that may
/// not see it, whatever the session sends.
fn may_watch(device: &Device, grants: Grants) -> bool {
    device.access == Access::Control || grants.view_browser
}

/// A response to one of the `list_commands` in `listings` keeps only the commands a browser may
/// run, so that its menu offers nothing the policy would refuse. Any other line goes out as it is.
fn only_allowed(line: String, listings: &mut Vec<Value>, grants: Grants) -> String {
    if !line.contains("\"response\"") {
        return line;
    }
    let Ok(mut frame) = serde_json::from_str::<Value>(&line) else {
        return line;
    };
    if frame["type"] != "response" {
        return line;
    }
    let Some(at) = listings.iter().position(|id| *id == frame["id"]) else {
        return line;
    };
    listings.remove(at);
    if let Some(rows) = frame.get_mut("data").and_then(Value::as_array_mut) {
        rows.retain(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| policy::command_listed(name, row["source"].as_str(), grants))
        });
    }
    frame.to_string()
}

/// The socket of a connected machine: its messages go to the link, the link's go out. Ends when
/// either side does, or when the machine stops answering pings.
pub(crate) async fn machine<S>(
    shared: Arc<Shared>,
    mut socket: WebSocketStream<S>,
    mut link: crate::MachineLink,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let keepalive = shared.keepalive;
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + keepalive.every, keepalive.every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut answer_by: Option<tokio::time::Instant> = None;
    loop {
        let silent = async {
            match answer_by {
                Some(by) => tokio::time::sleep_until(by).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = shared.cancel.cancelled() => return close(&mut socket, 1001, "the server stopped").await,
            _ = silent => return close(&mut socket, 4410, "no answer to a ping").await,
            _ = ping.tick() => {
                match tokio::time::timeout(SEND_LIMIT, socket.send(Message::Ping(Vec::new().into()))).await {
                    Ok(Ok(())) => {
                        answer_by.get_or_insert(tokio::time::Instant::now() + keepalive.wait);
                    }
                    _ => return,
                }
            }
            line = link.to_machine.recv() => {
                let Some(line) = line else {
                    return close(&mut socket, 4401, "this machine was revoked or replaced").await;
                };
                match tokio::time::timeout(SEND_LIMIT, socket.send(Message::text(line))).await {
                    Ok(Ok(())) => {}
                    _ => return,
                }
            }
            message = socket.next() => {
                answer_by = None;
                match message {
                    Some(Ok(Message::Text(text))) => {
                        if link.from_machine.send(text.as_str().to_string()).await.is_err() {
                            return;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

pub(crate) async fn run<S>(
    shared: Arc<Shared>,
    mut socket: WebSocketStream<S>,
    device: Option<Device>,
    id: String,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(device) = device else {
        return close(&mut socket, 4401, "not signed in").await;
    };
    let Some(_place) = Connections::acquire(&shared.connections, &device.id) else {
        return close(&mut socket, 4409, "too many connections").await;
    };
    let mut conn = match reach(&shared, &device, &id).await {
        Ok(conn) => conn,
        Err((code, why)) => return close(&mut socket, code, &why).await,
    };
    let mut bucket = Bucket::new(20.0, 40.0, since_epoch(shared.auth.now()));
    let left = device
        .expires
        .duration_since(shared.auth.now())
        .unwrap_or_default();
    let expiry = tokio::time::sleep(left);
    tokio::pin!(expiry);
    // The ids of `list_commands` sent and not answered yet.
    let mut listings: Vec<Value> = Vec::new();
    let keepalive = shared.keepalive;
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + keepalive.every, keepalive.every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // When the client must have shown a sign of life by: set when a ping goes out, cleared by
    // whatever it sends.
    let mut answer_by: Option<tokio::time::Instant> = None;
    loop {
        let silent = async {
            match answer_by {
                Some(by) => tokio::time::sleep_until(by).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = device.cancel.cancelled() => return close(&mut socket, 4401, "signed out").await,
            _ = &mut expiry => {
                // The page's requests may have moved the expiry since this socket opened.
                let now = shared.auth.now();
                let left = shared
                    .expiry_of(&device)
                    .await
                    .and_then(|ends| ends.duration_since(now).ok())
                    .filter(|left| !left.is_zero());
                match left {
                    Some(left) => expiry.as_mut().reset(tokio::time::Instant::now() + left),
                    None => return close(&mut socket, 4401, "the device has expired").await,
                }
            }
            _ = shared.cancel.cancelled() => return close(&mut socket, 1001, "the server stopped").await,
            _ = silent => return close(&mut socket, 4410, "no answer to a ping").await,
            _ = ping.tick() => {
                match tokio::time::timeout(SEND_LIMIT, socket.send(Message::Ping(Vec::new().into()))).await {
                    Ok(Ok(())) => {
                        answer_by.get_or_insert(tokio::time::Instant::now() + keepalive.wait);
                    }
                    _ => return,
                }
            }
            line = conn.frames.recv() => {
                let Some(line) = line else {
                    return close(&mut socket, 1000, "the session ended").await;
                };
                if conn.frames.len() >= QUEUE {
                    return close(&mut socket, 4408, "too slow: reconnect and attach with `since`").await;
                }
                if is_browser_line(&line) && !may_watch(&device, shared.grants) {
                    continue;
                }
                // A picture of the browser is worth nothing once a newer one waits behind it.
                if stale_frame(&line, conn.frames.len()) {
                    continue;
                }
                let line = match listings.is_empty() {
                    true => line,
                    false => only_allowed(line, &mut listings, shared.grants),
                };
                match tokio::time::timeout(SEND_LIMIT, socket.send(Message::text(line))).await {
                    Ok(Ok(())) => {}
                    _ => return,
                }
            }
            message = socket.next() => {
                let message = match message {
                    None | Some(Ok(Message::Close(_))) => return,
                    Some(Err(tokio_tungstenite::tungstenite::Error::Capacity(_))) => {
                        return close(&mut socket, 1009, "the message is too large").await;
                    }
                    Some(Err(_)) => return,
                    Some(Ok(message)) => message,
                };
                answer_by = None;
                let text = match message {
                    Message::Text(text) => text,
                    Message::Binary(_) => return close(&mut socket, 1003, "send text").await,
                    // Pings are answered by the socket itself.
                    _ => continue,
                };
                let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                    if socket.send(failure(Value::Null, "not JSON: a message is one command as a JSON object")).await.is_err() {
                        return;
                    }
                    continue;
                };
                let id = value.get("id").cloned().unwrap_or(Value::Null);
                // Only the policy's own refusals carry the `refused` code.
                let verdict = if !value.is_object() {
                    Err(failure(id.clone(), "a command is a JSON object"))
                } else if !bucket.take(since_epoch(shared.auth.now())) {
                    Err(failure(id.clone(), "too many commands at once: slow down"))
                } else {
                    policy::check(device.access, &value, shared.grants).map_err(|why| refusal(id.clone(), why))
                };
                let mut value = value;
                match verdict {
                    Ok(()) => {
                        // The session runs a command by name; what it resolves the name to must be
                        // what the policy approved.
                        policy::confine(&mut value, shared.grants);
                        // A listing is matched to its response by id, so one with no id, or with
                        // an id still waiting, is not tracked: it goes out as the session lists it.
                        if value["type"] == "list_commands"
                            && listings.len() < 16
                            && !id.is_null()
                            && !listings.contains(&id)
                        {
                            listings.push(id);
                        }
                        // One line: the session reads its commands line by line.
                        if conn.commands.send(value.to_string()).await.is_err() {
                            return close(&mut socket, 1000, "the session ended").await;
                        }
                    }
                    Err(message) => {
                        if socket.send(message).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_browser_line, stale_frame};

    #[test]
    fn a_picture_of_the_browser_is_dropped_only_when_lines_already_wait() {
        let frame = r#"{"type":"browser_frame","tab":"t","data":"","width":1,"height":1,"seq":1}"#;
        assert!(!stale_frame(frame, 0));
        assert!(!stale_frame(frame, 1));
        assert!(stale_frame(frame, 2));
        // Every other line is kept, however long the queue.
        assert!(!stale_frame(r#"{"type":"browser_state","running":true}"#, 50));
        assert!(!stale_frame(r#"{"type":"stream","agent":"lead"}"#, 50));
    }

    #[test]
    fn the_picture_and_the_state_of_the_browser_are_the_lines_about_it() {
        assert!(is_browser_line(
            r#"{"type":"browser_state","running":true,"url":"https://a.test"}"#
        ));
        assert!(is_browser_line(r#"{"type":"browser_frame","tab":"t"}"#));
        assert!(!is_browser_line(r#"{"type":"stream","text":"browser_state"}"#));
        // Whatever order the fields are in, and with whitespace.
        assert!(is_browser_line(
            r#"{"running":true,"type":"browser_state","url":"https://a.test"}"#
        ));
        assert!(is_browser_line(r#"{ "type": "browser_frame", "tab": "t" }"#));
        assert!(!is_browser_line(
            r#"{"running":true,"type":"stream","text":"\"browser_state\""}"#
        ));
        assert!(!is_browser_line("not json browser_state"));
    }
}
