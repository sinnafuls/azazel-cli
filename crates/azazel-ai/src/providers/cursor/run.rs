//! One run over HTTP/1: the server's messages arrive on the `RunSSE` response, and each message
//! of the client goes out as its own `BidiAppend` call, numbered in order.

use std::collections::{HashSet, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::messages::{self, Exec, ServerMessage, ToolCall, TurnUsage};
use super::proto::{self, Frames};
use super::request::{Blobs, uuid};
use crate::credentials::Credentials;
use crate::error::AiError;
use crate::stall::{StallLimits, Watchdog};
use crate::stream::{EventStream, StreamEvent};
use crate::types::{AssistantMeta, Block, Message, StopReason, SystemPart, ToolSpec, Usage, WireApi};

const RUN_PATH: &str = "/agent.v1.AgentService/RunSSE";
const APPEND_PATH: &str = "/aiserver.v1.BidiService/BidiAppend";
const CLIENT_VERSION: &str = "cli-2026.09.02-c22c1a3";
const HEARTBEAT: Duration = Duration::from_secs(5);
const APPEND_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the server may stay quiet after a tool call before the reply ends with the calls
/// made so far: it can wait for the result of one call before it makes or lists the next.
const CALLS_QUIET: Duration = Duration::from_secs(1);
/// How much of an error body is kept.
const BODY_MAX: usize = 500;

/// Where requests go and what each of them carries.
#[derive(Clone)]
pub(super) struct Connection {
    client: reqwest::Client,
    base_url: String,
    headers: HeaderMap,
}

impl Connection {
    /// `extra` are the provider's configured headers; one of them replaces a header of the
    /// protocol with the same name.
    pub(super) fn new<'a>(
        client: reqwest::Client,
        base_url: &str,
        token: &str,
        extra: impl IntoIterator<Item = (&'a String, &'a String)>,
    ) -> Result<Self, AiError> {
        let mut headers = HeaderMap::new();
        let fixed = [
            ("x-cursor-client-type", "cli"),
            ("x-cursor-client-version", CLIENT_VERSION),
            ("x-ghost-mode", "true"),
            ("connect-protocol-version", "1"),
        ];
        let mut put = |name: &str, value: &str| -> Result<(), AiError> {
            let invalid = || AiError::InvalidRequest(format!("cursor: the header {name} is not valid"));
            let header = HeaderName::try_from(name).map_err(|_| invalid())?;
            let mut value = HeaderValue::try_from(value).map_err(|_| invalid())?;
            value.set_sensitive(header == reqwest::header::AUTHORIZATION);
            headers.insert(header, value);
            Ok(())
        };
        for (name, value) in fixed {
            put(name, value)?;
        }
        for (name, value) in extra {
            put(name, value)?;
        }
        put("authorization", &format!("Bearer {token}"))?;
        Ok(Connection {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            headers,
        })
    }

    pub(super) fn post(&self, path: &str, content_type: &str, body: Vec<u8>) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{path}", self.base_url))
            .headers(self.headers.clone())
            .header("content-type", content_type)
            .body(body)
    }
}

pub(super) fn network(error: reqwest::Error) -> AiError {
    AiError::Network(error.without_url().to_string())
}

/// What a Connect error code means here.
fn connect_error(code: &str, message: String, status: u16) -> AiError {
    match code {
        "unauthenticated" | "permission_denied" => AiError::Auth(message),
        // Said of a model that is paid for with credit only: the allowance itself is not used up,
        // and the models it covers go on answering.
        "resource_exhausted" if message.to_ascii_lowercase().contains("switch to a grok model") => {
            AiError::NotInPlan(message)
        }
        "resource_exhausted" => AiError::Quota {
            resets_at: None,
            message,
        },
        "invalid_argument" | "not_found" => AiError::InvalidRequest(message),
        "unavailable" => AiError::Overloaded,
        "internal" => AiError::Server {
            status: 500,
            body: message,
        },
        _ => AiError::Server {
            status,
            body: message,
        },
    }
}

fn error_text(error: &Value) -> String {
    let mut text = error["message"].as_str().unwrap_or_default().to_string();
    for detail in error["details"].as_array().into_iter().flatten() {
        if let Some(more) = detail["debug"]["details"]["detail"].as_str() {
            text = format!("{text}: {more}");
        }
    }
    text.chars().take(BODY_MAX).collect()
}

/// The response when it succeeded; otherwise the error its status and body stand for.
pub(super) async fn check(response: reqwest::Response) -> Result<reqwest::Response, AiError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let status = status.as_u16();
    let body = response.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body).unwrap_or_default();
    let short: String = body.chars().take(BODY_MAX).collect();
    Err(match (status, parsed["code"].as_str()) {
        (401 | 403, _) => AiError::Auth(format!("cursor answered HTTP {status}: {short}")),
        (413, _) => AiError::PayloadTooLarge,
        (_, Some(code)) => connect_error(code, error_text(&parsed), status),
        (429, None) => AiError::RateLimit { retry_after: None },
        (_, None) => AiError::Server { status, body: short },
    })
}

/// The error an end-of-stream frame carries, when it carries one.
fn end_stream_error(payload: &[u8]) -> Option<AiError> {
    let Ok(end) = serde_json::from_slice::<Value>(payload) else {
        return Some(AiError::Network(
            "cursor ended the stream with something that is not JSON".to_string(),
        ));
    };
    let error = end.get("error")?;
    let code = error["code"].as_str().unwrap_or("unknown");
    Some(connect_error(code, format!("{code}: {}", error_text(error)), 500))
}

/// Sends the client's messages one after another, and a heartbeat while there is nothing else,
/// until the sending side is dropped.
async fn append(
    connection: Connection,
    request: String,
    mut messages: mpsc::UnboundedReceiver<Vec<u8>>,
    failed: mpsc::Sender<AiError>,
) {
    let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
    let mut seqno = 0;
    loop {
        let message = tokio::select! {
            biased;
            message = messages.recv() => match message {
                Some(message) => message,
                None => return,
            },
            _ = beat.tick() => messages::heartbeat(),
        };
        let body = messages::append_request(&request, seqno, &message);
        seqno += 1;
        let sent = connection
            .post(APPEND_PATH, "application/proto", body)
            .header("x-request-id", &request)
            .timeout(APPEND_TIMEOUT)
            .send()
            .await;
        let answer = match sent {
            Ok(response) => check(response).await,
            Err(e) => Err(network(e)),
        };
        if let Err(error) = answer {
            // Nobody listens once the reply is complete, and then it does not matter.
            let _ = failed.try_send(error);
            return;
        }
    }
}

/// The reply as it is put together.
struct Turn {
    model: String,
    response_id: String,
    content: Vec<Block>,
    /// Whether the last block is still taking text.
    open: bool,
    calls: HashSet<String>,
    /// Output tokens counted as they arrived, for a reply that reports no total.
    tokens: u64,
    /// Tokens the conversation takes up, as last reported.
    context: u64,
    /// The usage, once the end of the turn has reported it.
    usage: Option<Usage>,
    started: Instant,
    queue: VecDeque<StreamEvent>,
}

impl Turn {
    fn close(&mut self) {
        if std::mem::take(&mut self.open)
            && let Some(block) = self.content.last()
        {
            let index = self.content.len() - 1;
            self.queue.push_back(StreamEvent::BlockEnd {
                index,
                block: block.clone(),
            });
        }
    }

    fn text(&mut self, delta: String) {
        if delta.is_empty() {
            return;
        }
        if !(self.open && matches!(self.content.last(), Some(Block::Text { .. }))) {
            self.close();
            self.content.push(Block::text(""));
            self.open = true;
        }
        let index = self.content.len() - 1;
        if let Some(Block::Text { text }) = self.content.last_mut() {
            text.push_str(&delta);
        }
        self.queue.push_back(StreamEvent::TextDelta { index, delta });
    }

    fn thinking(&mut self, delta: String) {
        if delta.is_empty() {
            return;
        }
        if !(self.open && matches!(self.content.last(), Some(Block::Thinking { .. }))) {
            self.close();
            self.content.push(Block::Thinking {
                text: String::new(),
                signature: None,
                redacted: false,
            });
            self.open = true;
        }
        let index = self.content.len() - 1;
        if let Some(Block::Thinking { text, .. }) = self.content.last_mut() {
            text.push_str(&delta);
        }
        self.queue.push_back(StreamEvent::ThinkingDelta { index, delta });
    }

    fn call(&mut self, mut call: ToolCall) {
        if call.id.is_empty() {
            call.id = uuid();
        }
        if !self.calls.insert(call.id.clone()) {
            return;
        }
        self.close();
        let index = self.content.len();
        let block = Block::ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            input: call.input.clone(),
            signature: None,
        };
        self.content.push(block.clone());
        self.queue.extend([
            StreamEvent::ToolCallStart {
                index,
                id: call.id,
                name: call.name,
            },
            StreamEvent::ToolCallDelta {
                index,
                delta: call.input.to_string(),
            },
            StreamEvent::BlockEnd { index, block },
        ]);
    }

    fn end_usage(&mut self, end: TurnUsage) {
        self.usage = Some(Usage {
            input: end
                .input
                .saturating_sub(end.cache_read)
                .saturating_sub(end.cache_write),
            output: if end.output > 0 { end.output } else { self.tokens },
            cache_read: end.cache_read,
            cache_write: end.cache_write,
            reasoning: end.reasoning,
            ..Usage::default()
        });
    }

    /// The reported usage, or an estimate for a reply that ended before there was one.
    fn usage(&self) -> Usage {
        self.usage.unwrap_or_else(|| Usage {
            input: self.context.saturating_sub(self.tokens),
            output: self.tokens,
            ..Usage::default()
        })
    }

    fn meta(&self, stop: StopReason) -> AssistantMeta {
        AssistantMeta {
            provider: super::ID.to_string(),
            model: self.model.clone(),
            api: WireApi::CursorAgent,
            usage: self.usage(),
            stop,
            response_id: Some(self.response_id.clone()),
            duration_ms: self.started.elapsed().as_millis() as u64,
            sources: Vec::new(),
            phases: Vec::new(),
        }
    }

    fn done(&mut self) {
        self.close();
        let stop = if self.calls.is_empty() {
            StopReason::Stop
        } else {
            StopReason::ToolUse
        };
        let meta = self.meta(stop);
        let message = Message::assistant(std::mem::take(&mut self.content), meta);
        self.queue.push_back(StreamEvent::Done { message });
    }

    fn fail(&mut self, error: AiError) {
        let partial = (!self.content.is_empty())
            .then(|| Message::assistant(self.content.clone(), self.meta(StopReason::Error)));
        self.queue.push_back(StreamEvent::Error { error, partial });
    }
}

/// What one run is made of.
pub(super) struct Start {
    pub connection: Connection,
    pub model: String,
    pub run_request: Vec<u8>,
    pub blobs: Blobs,
    pub system: Vec<SystemPart>,
    pub tools: Vec<ToolSpec>,
    pub stall: StallLimits,
    pub credentials: Arc<Credentials>,
    /// The stored account the request goes out on.
    pub account: Option<String>,
}

struct Run {
    body: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    frames: Frames,
    out: mpsc::UnboundedSender<Vec<u8>>,
    failed: mpsc::Receiver<AiError>,
    writer: JoinHandle<()>,
    cancel: CancellationToken,
    watchdog: Watchdog,
    blobs: Blobs,
    system: Vec<SystemPart>,
    tools: Vec<ToolSpec>,
    credentials: Arc<Credentials>,
    account: Option<String>,
    turn: Turn,
    /// Calls of this step the server runs itself.
    served: u64,
    /// How many calls the step has, once the server has said so.
    listed: Option<u64>,
    /// When to stop waiting for more calls; set while a call is waiting for its result.
    quiet: Option<tokio::time::Instant>,
    finished: bool,
}

/// Starts the run and returns its events.
pub(super) async fn start(start: Start, cancel: CancellationToken) -> Result<EventStream, AiError> {
    let started = Instant::now();
    let watchdog = Watchdog::start(start.stall);
    let request = uuid();
    let (out, messages) = mpsc::unbounded_channel();
    let (report, mut failed) = mpsc::channel(1);
    // The receiver is held right here, so this cannot fail.
    let _ = out.send(start.run_request);
    let writer = tokio::spawn(append(
        start.connection.clone(),
        request.clone(),
        messages,
        report,
    ));
    // The server may not answer before it has the run request, so the two go out side by side.
    let open = start
        .connection
        .post(
            RUN_PATH,
            "application/connect+proto",
            proto::frame(&messages::request_id(&request)),
        )
        .header("x-cursor-streaming", "true")
        .header("x-request-id", &request)
        .header(
            "x-cursor-agent-allowed-tools",
            "mcp_tool_call,get_mcp_tools_tool_call",
        )
        .send();
    let opened = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AiError::Aborted),
        response = open => match response {
            Ok(response) => check(response).await,
            Err(e) => Err(network(e)),
        },
        Some(error) = failed.recv() => Err(error),
        stalled = watchdog.expired() => Err(stalled),
    };
    let response = match opened {
        Ok(response) => response,
        Err(error) => {
            writer.abort();
            // As `Run::fail`: a key from `api_key_command` that was turned down is asked for anew.
            if matches!(error, AiError::Auth(_)) {
                start.credentials.invalidate(super::ID);
            }
            return Err(error);
        }
    };
    let run = Run {
        body: Box::pin(response.bytes_stream()),
        frames: Frames::default(),
        out,
        failed,
        writer,
        cancel,
        watchdog,
        blobs: start.blobs,
        system: start.system,
        tools: start.tools,
        credentials: start.credentials,
        account: start.account,
        turn: Turn {
            model: start.model,
            response_id: request,
            content: Vec::new(),
            open: false,
            calls: HashSet::new(),
            tokens: 0,
            context: 0,
            usage: None,
            started,
            queue: VecDeque::from([StreamEvent::Start]),
        },
        served: 0,
        listed: None,
        quiet: None,
        finished: false,
    };
    Ok(Box::pin(futures::stream::unfold(run, Run::next)))
}

impl Run {
    async fn next(mut self) -> Option<(StreamEvent, Run)> {
        loop {
            if let Some(event) = self.turn.queue.pop_front() {
                return Some((event, self));
            }
            if self.finished {
                return None;
            }
            let quiet = self.quiet;
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => {
                    self.writer.abort();
                    self.fail(AiError::Aborted);
                }
                chunk = self.body.next() => match chunk {
                    Some(Ok(bytes)) => {
                        self.watchdog.heard();
                        self.frames.push(&bytes);
                        self.read_frames();
                    }
                    Some(Err(e)) => self.fail(network(e)),
                    None => self.fail(AiError::Network(
                        "cursor closed the stream before the reply was complete".to_string(),
                    )),
                },
                Some(error) = self.failed.recv() => self.fail(error),
                _ = async {
                    match quiet {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => self.done(),
                stalled = self.watchdog.expired() => self.fail(stalled),
            }
        }
    }

    fn fail(&mut self, error: AiError) {
        self.finished = true;
        if matches!(error, AiError::Auth(_)) {
            self.credentials.invalidate(super::ID);
        }
        self.turn.fail(error);
    }

    fn done(&mut self) {
        self.finished = true;
        if let Some(account) = &self.account {
            self.credentials
                .limits()
                .unblock_for(super::ID, account, &self.turn.model);
        }
        self.turn.done();
    }

    fn read_frames(&mut self) {
        let unreadable = || AiError::Network("cursor sent a message that cannot be read".to_string());
        while !self.finished {
            let (flags, payload) = match self.frames.pop() {
                Ok(Some(frame)) => frame,
                Ok(None) => return,
                Err(_) => return self.fail(unreadable()),
            };
            if flags & proto::END_STREAM != 0 {
                let error = end_stream_error(&payload).unwrap_or_else(|| {
                    AiError::Network("cursor ended the stream before the reply was complete".to_string())
                });
                return self.fail(error);
            }
            match messages::server_message(&payload) {
                Ok(message) => self.handle(message),
                Err(_) => return self.fail(unreadable()),
            }
        }
    }

    /// Queues a message for the appending task. It is gone only when appending failed, which
    /// is reported through `failed`.
    fn send(&self, message: Vec<u8>) {
        let _ = self.out.send(message);
    }

    fn handle(&mut self, message: ServerMessage) {
        // A heartbeat does not mean that more calls are coming.
        if matches!(message, ServerMessage::Heartbeat) {
            return;
        }
        self.answer(message);
        self.end_step();
    }

    /// Ends the reply once every call of the step is in. The calls stay unanswered: told
    /// anything but their results, the model goes on without them or makes them again. The
    /// results are in the history of the next request.
    fn end_step(&mut self) {
        if self.finished {
            return;
        }
        let calls = self.turn.calls.len() as u64;
        if self.listed.is_some_and(|listed| calls + self.served >= listed) {
            if calls > 0 {
                return self.done();
            }
            // The server ran the whole step itself.
            self.listed = None;
            self.served = 0;
        }
        if calls > 0 {
            self.quiet = Some(tokio::time::Instant::now() + CALLS_QUIET);
        }
    }

    fn answer(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Text(delta) => self.turn.text(delta),
            ServerMessage::Thinking(delta) => self.turn.thinking(delta),
            ServerMessage::ThinkingEnd => self.turn.close(),
            ServerMessage::Tokens(tokens) => self.turn.tokens += tokens,
            ServerMessage::TurnEnded(usage) => {
                self.turn.end_usage(usage);
                self.done();
            }
            ServerMessage::ServedCall => self.served += 1,
            ServerMessage::CallsListed(calls) => self.listed = Some(calls),
            ServerMessage::Context(tokens) => self.turn.context = tokens,
            ServerMessage::Exec { id, exec_id, exec } => match exec {
                Exec::RequestContext => {
                    let system: Vec<&str> = self.system.iter().map(|part| part.text.as_str()).collect();
                    self.send(messages::request_context_result(
                        id,
                        &exec_id,
                        &system,
                        &self.tools,
                    ));
                }
                // Not run here: the call goes to the caller.
                Exec::Tool(call) => self.turn.call(call),
                Exec::ToolServers(asked) => {
                    self.send(messages::tool_servers_result(id, &exec_id, &asked, &self.tools));
                }
                Exec::Unknown(kind) => {
                    tracing::debug!("cursor asked for something this client does not do ({kind})");
                    for reply in messages::exec_refusal(id, "not supported by this client") {
                        self.send(reply);
                    }
                }
            },
            ServerMessage::GetBlob { id, blob } => {
                let data = self.blobs.get(&blob).map(Vec::as_slice);
                self.send(messages::get_blob_result(id, data));
            }
            ServerMessage::SetBlob { id, blob, data } => {
                self.blobs.insert(blob, data);
                self.send(messages::set_blob_result(id));
            }
            ServerMessage::Query { id, kind } => {
                if let Some(answer) = messages::query_answer(id, kind) {
                    self.send(answer);
                }
            }
            ServerMessage::Heartbeat | ServerMessage::Other => {}
        }
    }
}
