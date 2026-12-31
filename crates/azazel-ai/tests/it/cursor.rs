//! The `cursor` provider against a server that speaks its protocol over HTTP/1, and the sign-in
//! that waits for the browser. The protobuf here is written apart from the provider's own, so the
//! two check each other.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;

use azazel_ai::oauth::{LoginUi, OAuthFlow, OAuthSettings, login_with};
use azazel_ai::providers::cursor::CursorProvider;
use azazel_ai::providers::http::http_client;
use azazel_ai::{
    AiError, Block, Credential, Credentials, Message, ModelInfo, Provider, ProviderConfig, Request, Role,
    StallLimits, StopReason, StreamEvent, SystemPart, ToolSpec, WireApi,
};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn int(field: u32, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    varint(&mut out, u64::from(field) << 3);
    varint(&mut out, value);
    out
}

fn len(field: u32, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(&mut out, u64::from(field) << 3 | 2);
    varint(&mut out, value.len() as u64);
    out.extend_from_slice(value);
    out
}

fn join(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

fn read_varint(bytes: &mut &[u8]) -> u64 {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let byte = bytes[0];
        *bytes = &bytes[1..];
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            break;
        }
    }
    value
}

/// The fields of a message; a varint comes as the bytes of its decimal form.
fn fields(mut bytes: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let key = read_varint(&mut bytes);
        let value = match key & 7 {
            0 => read_varint(&mut bytes).to_string().into_bytes(),
            2 => {
                let length = read_varint(&mut bytes) as usize;
                let value = bytes[..length].to_vec();
                bytes = &bytes[length..];
                value
            }
            wire => panic!("unexpected wire type {wire}"),
        };
        out.push(((key >> 3) as u32, value));
    }
    out
}

fn all(bytes: &[u8], field: u32) -> Vec<Vec<u8>> {
    fields(bytes)
        .into_iter()
        .filter(|(n, _)| *n == field)
        .map(|(_, v)| v)
        .collect()
}

/// The field at the end of `path`, each step into an embedded message.
fn at(bytes: &[u8], path: &[u32]) -> Option<Vec<u8>> {
    path.iter()
        .try_fold(bytes.to_vec(), |bytes, field| all(&bytes, *field).pop())
}

fn text_at(bytes: &[u8], path: &[u32]) -> String {
    String::from_utf8(at(bytes, path).unwrap()).unwrap()
}

fn envelope(flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![flags];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn update(field: u32, value: &[u8]) -> Vec<u8> {
    envelope(0, &len(1, &len(field, value)))
}

fn text_delta(text: &str) -> Vec<u8> {
    update(1, &len(1, text.as_bytes()))
}

fn turn_ended() -> Vec<u8> {
    update(14, &join(&[int(1, 100), int(2, 7), int(3, 60), int(4, 10)]))
}

fn end_of_stream() -> Vec<u8> {
    envelope(2, b"{}")
}

fn request_context() -> Vec<u8> {
    let exec = join(&[int(1, 1), len(15, b"e1"), len(10, b"")]);
    envelope(0, &len(2, &exec))
}

/// The server says how many calls the step has.
fn calls_listed(calls: u64) -> Vec<u8> {
    update(27, &int(1, calls))
}

/// A checkpoint that reports how many tokens the conversation takes up.
fn context_used(tokens: u64) -> Vec<u8> {
    envelope(0, &len(3, &len(5, &int(1, tokens))))
}

/// A call of `read` with `{"path": "a.txt"}`.
fn tool_call(id: &str) -> Vec<u8> {
    let entry = join(&[len(1, b"path"), len(2, &len(3, b"a.txt"))]);
    let args = join(&[
        len(1, b"read"),
        len(2, &entry),
        len(3, id.as_bytes()),
        len(5, b"read"),
    ]);
    let exec = join(&[int(1, 2), len(15, b"e2"), len(11, &args)]);
    envelope(0, &len(2, &exec))
}

enum Step {
    Send(Vec<u8>),
    /// Waits for a client message that has this field, and keeps it.
    Await(u32),
}

#[derive(Default)]
struct Seen {
    /// The `AgentClientMessage`s awaited, in order.
    messages: Vec<Vec<u8>>,
    seqnos: Vec<u64>,
    /// The request head of the run.
    head: String,
}

struct Server {
    address: String,
    seen: Arc<Mutex<Seen>>,
}

/// A server that plays `script` on the run's event stream and answers the model list with
/// `models`.
async fn server(script: Vec<Step>, models: Vec<u8>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (appended, incoming) = mpsc::unbounded_channel::<Vec<u8>>();
    let run = Arc::new(Mutex::new(Some((script, incoming))));
    let shared = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let (seen, run, appended, models) =
                (shared.clone(), run.clone(), appended.clone(), models.clone());
            tokio::spawn(async move {
                let (head, body) = request_of(&mut socket).await;
                if head.starts_with("POST /aiserver.v1.BidiService/BidiAppend ") {
                    let seqno = at(&body, &[3]).map_or(0, |n| String::from_utf8(n).unwrap().parse().unwrap());
                    seen.lock().unwrap().seqnos.push(seqno);
                    // Reported before the answer, so the channel keeps the client's order.
                    let _ = appended.send(at(&body, &[4]).unwrap());
                    answer(&mut socket, "application/proto", &[]).await;
                } else if head.starts_with("POST /agent.v1.AgentService/GetUsableModels ") {
                    seen.lock().unwrap().head = head;
                    answer(&mut socket, "application/proto", &models).await;
                } else if head.starts_with("POST /aiserver.v1.DashboardService/") {
                    // Nothing is known about the plan.
                    answer(&mut socket, "application/json", b"{}").await;
                } else {
                    assert!(head.starts_with("POST /agent.v1.AgentService/RunSSE "), "{head}");
                    seen.lock().unwrap().head = head;
                    let (script, incoming) = run.lock().unwrap().take().unwrap();
                    play(socket, script, incoming, seen).await;
                }
            });
        }
    });
    Server { address, seen }
}

async fn request_of(socket: &mut TcpStream) -> (String, Vec<u8>) {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let end = data.windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(end) = end {
            let head = String::from_utf8_lossy(&data[..end]).into_owned();
            let length: usize = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, value)| value.trim().parse().unwrap());
            if data.len() >= end + 4 + length {
                return (head, data[end + 4..].to_vec());
            }
        }
        let read = socket.read(&mut chunk).await.unwrap();
        assert!(read > 0, "the request ended early");
        data.extend_from_slice(&chunk[..read]);
    }
}

async fn answer(socket: &mut TcpStream, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
}

async fn play(
    mut socket: TcpStream,
    script: Vec<Step>,
    mut incoming: mpsc::UnboundedReceiver<Vec<u8>>,
    seen: Arc<Mutex<Seen>>,
) {
    let head = "HTTP/1.1 200 OK\r\ncontent-type: application/connect+proto\r\nconnection: close\r\n\r\n";
    socket.write_all(head.as_bytes()).await.unwrap();
    for step in script {
        match step {
            Step::Send(bytes) => socket.write_all(&bytes).await.unwrap(),
            Step::Await(field) => loop {
                let message = incoming.recv().await.unwrap();
                if at(&message, &[field]).is_some() {
                    seen.lock().unwrap().messages.push(message);
                    break;
                }
            },
        }
    }
}

fn provider(address: &str, dir: &std::path::Path) -> CursorProvider {
    let config = ProviderConfig {
        api_key_env: vec!["CURSOR_ACCESS_TOKEN".to_string()],
        ..ProviderConfig::new("cursor", WireApi::CursorAgent, address)
    };
    let env = |name: &str| (name == "CURSOR_ACCESS_TOKEN").then(|| "token-1".to_string());
    let credentials = Credentials::with_env(dir.join("auth.json"), Arc::new(env));
    CursorProvider::new(
        config,
        http_client(),
        Arc::new(credentials),
        Vec::new(),
        StallLimits::default(),
    )
}

fn read_tool() -> ToolSpec {
    ToolSpec {
        name: "read".to_string(),
        description: "Read a file".to_string(),
        schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        defer: false,
    }
}

async fn run(server: &Server, request: &Request) -> Vec<StreamEvent> {
    let dir = tempfile::tempdir().unwrap();
    let model = ModelInfo::unknown("cursor", "grok-test");
    let stream = provider(&server.address, dir.path())
        .stream(&model, request, CancellationToken::new())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(60), stream.collect())
        .await
        .unwrap()
}

fn done(events: &[StreamEvent]) -> &Message {
    match events.last() {
        Some(StreamEvent::Done { message }) => message,
        other => panic!("not done: {other:?}"),
    }
}

#[tokio::test]
async fn a_text_reply_ends_the_turn_with_its_usage() {
    let server = server(
        vec![
            Step::Await(1),
            Step::Send(text_delta("Hel")),
            Step::Send(text_delta("lo")),
            Step::Send(turn_ended()),
            Step::Send(end_of_stream()),
        ],
        Vec::new(),
    )
    .await;
    let request = Request {
        messages: vec![Message::user("hi")],
        ..Request::default()
    };
    let events = run(&server, &request).await;

    let message = done(&events);
    assert_eq!(message.text(), "Hello");
    let meta = message.meta.as_ref().unwrap();
    assert_eq!(meta.stop, StopReason::Stop);
    assert_eq!(
        (
            meta.usage.input,
            meta.usage.output,
            meta.usage.cache_read,
            meta.usage.cache_write
        ),
        (30, 7, 60, 10)
    );
    let seen = server.seen.lock().unwrap();
    assert!(
        seen.head.contains("authorization: Bearer token-1"),
        "{}",
        seen.head
    );
    // run_request.action.user_message_action.user_message.text
    assert_eq!(text_at(&seen.messages[0], &[1, 2, 1, 1, 1]), "hi");
}

#[tokio::test]
async fn a_tool_call_is_handed_to_the_caller_and_the_tools_are_offered() {
    let server = server(
        vec![
            Step::Await(1),
            Step::Send(request_context()),
            Step::Await(2),
            Step::Send(context_used(500)),
            Step::Send(tool_call("call-1")),
            Step::Send(calls_listed(1)),
            // The server keeps waiting for the result.
            Step::Await(99),
        ],
        Vec::new(),
    )
    .await;
    let request = Request {
        messages: vec![Message::user("read a.txt")],
        tools: vec![read_tool()],
        ..Request::default()
    };
    let events = run(&server, &request).await;

    let input = json!({"path": "a.txt"});
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::ToolCallStart { index: 0, id, name } if id == "call-1" && name == "read"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::ToolCallDelta { delta, .. } if serde_json::from_str::<Value>(delta).unwrap() == input
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::BlockEnd { block: Block::ToolCall { input: got, .. }, .. } if *got == input
    )));
    let meta = done(&events).meta.as_ref().unwrap();
    assert_eq!(meta.stop, StopReason::ToolUse);
    assert_eq!(meta.usage.input, 500);

    let seen = server.seen.lock().unwrap();
    // exec_client_message.request_context_result.success.request_context.tools
    let tool = at(&seen.messages[1], &[2, 10, 1, 1, 7]).unwrap();
    assert_eq!(text_at(&tool, &[1]), "read");
    assert_eq!(text_at(&tool, &[4]), "azazel");
    // The schema is a `Value` holding a struct.
    assert!(at(&tool, &[3, 5, 1]).is_some());
    // The run request and the context: the call itself is not answered.
    assert_eq!(seen.seqnos, [0, 1]);
}

fn call_ids(message: &Message) -> Vec<&str> {
    let ids = message.content.iter().filter_map(|block| match block {
        Block::ToolCall { id, .. } => Some(id.as_str()),
        _ => None,
    });
    ids.collect()
}

#[tokio::test]
async fn all_calls_of_a_step_are_in_the_reply_and_nothing_after_them() {
    let server = server(
        vec![
            Step::Await(1),
            Step::Send(tool_call("call-1")),
            Step::Send(calls_listed(2)),
            Step::Send(tool_call("call-2")),
            Step::Send(text_delta("the tool gave no result")),
            Step::Await(99),
        ],
        Vec::new(),
    )
    .await;
    let request = Request {
        messages: vec![Message::user("read a.txt twice")],
        tools: vec![read_tool()],
        ..Request::default()
    };
    let events = run(&server, &request).await;
    assert_eq!(call_ids(done(&events)), ["call-1", "call-2"]);
    assert_eq!(done(&events).text(), "");
}

#[tokio::test]
async fn a_call_the_server_waits_on_without_listing_it_ends_the_reply() {
    let server = server(
        vec![Step::Await(1), Step::Send(tool_call("call-1")), Step::Await(99)],
        Vec::new(),
    )
    .await;
    let request = Request {
        messages: vec![Message::user("read a.txt")],
        tools: vec![read_tool()],
        ..Request::default()
    };
    let events = run(&server, &request).await;
    assert_eq!(call_ids(done(&events)), ["call-1"]);
}

#[tokio::test]
async fn a_request_that_ends_in_a_tool_result_resumes_with_it_in_the_history() {
    let server = server(
        vec![
            Step::Await(1),
            Step::Send(text_delta("done")),
            Step::Send(turn_ended()),
        ],
        Vec::new(),
    )
    .await;
    let call = Block::ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        input: json!({"path": "a.txt"}),
        signature: None,
    };
    let result = Block::ToolResult {
        call_id: "call-1".to_string(),
        content: vec![Block::text("file contents")],
        is_error: false,
    };
    let request = Request {
        messages: vec![
            Message::user("read a.txt"),
            Message {
                role: Role::Assistant,
                content: vec![call],
                meta: None,
            },
            Message {
                role: Role::Tool,
                content: vec![result],
                meta: None,
            },
        ],
        tools: vec![read_tool()],
        tail: vec![SystemPart {
            text: "Date: today".to_string(),
            name: String::new(),
            cache_boundary: false,
        }],
        ..Request::default()
    };
    // The records of the history are asked for by their hash, as the server does it.
    let records = {
        let events = run(&server, &request).await;
        assert_eq!(done(&events).text(), "done");
        let seen = server.seen.lock().unwrap();
        let run_request = at(&seen.messages[0], &[1]).unwrap();
        // ConversationAction.resume_action, and no user_message_action.
        assert!(at(&run_request, &[2, 2]).is_some());
        assert!(at(&run_request, &[2, 1]).is_none());
        all(&at(&run_request, &[1]).unwrap(), 1)
    };
    let expected = [
        // The note goes with what the user said, not after the result as a request of its own.
        json!({"role": "user", "content": [
            {"type": "text", "text": "read a.txt"},
            {"type": "text", "text": "<system-note>\nDate: today\n</system-note>"},
        ]}),
        json!({"role": "assistant", "content": [{
            "type": "tool-call", "toolCallId": "call-1", "toolName": "CallDynamicTool",
            "args": {"namespace": "azazel", "toolName": "read", "arguments": {"path": "a.txt"}},
        }]}),
        json!({"role": "tool", "id": "call-1", "content": [{
            "type": "tool-result", "toolName": "CallDynamicTool", "toolCallId": "call-1", "result": "file contents",
        }]}),
    ];
    let hashes: Vec<Vec<u8>> = expected
        .iter()
        .map(|record| <sha2::Sha256 as sha2::Digest>::digest(record.to_string().as_bytes()).to_vec())
        .collect();
    assert_eq!(records, hashes);
}

#[tokio::test]
async fn the_models_of_the_account_are_listed() {
    let model = |id: &str, name: &str| len(1, &join(&[len(1, id.as_bytes()), len(4, name.as_bytes())]));
    let response = join(&[
        model("grok-test", "Grok Test"),
        model("", "nameless"),
        model("auto", ""),
    ]);
    let server = server(Vec::new(), response).await;
    let dir = tempfile::tempdir().unwrap();

    let models = provider(&server.address, dir.path()).list_models().await.unwrap();

    let got: Vec<_> = models
        .iter()
        .map(|m| {
            (
                m.provider.as_str(),
                m.id.as_str(),
                m.name.as_deref(),
                m.context_window,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("cursor", "grok-test", Some("Grok Test"), 200_000),
            ("cursor", "auto", None, 200_000),
        ]
    );
    assert!(models.iter().all(|m| m.unavailable.is_none()));
}

/// Which of `grok-test` and `claude-test` are marked as not in the plan, and why.
async fn left_out(info: serde_json::Value, period: serde_json::Value) -> Vec<(String, String)> {
    let model = |id: &str| len(1, &len(1, id.as_bytes()));
    let api = MockServer::start().await;
    let listed = join(&[model("grok-test"), model("claude-test")]);
    for (at, body) in [
        (
            "/agent.v1.AgentService/GetUsableModels",
            ResponseTemplate::new(200).set_body_bytes(listed),
        ),
        (
            "/aiserver.v1.DashboardService/GetPlanInfo",
            ResponseTemplate::new(200).set_body_json(info),
        ),
        (
            "/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
            ResponseTemplate::new(200).set_body_json(period),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path(at))
            .respond_with(body)
            .mount(&api)
            .await;
    }
    let dir = tempfile::tempdir().unwrap();
    let models = provider(&api.uri(), dir.path()).list_models().await.unwrap();
    assert_eq!(models.len(), 2);
    models
        .into_iter()
        .filter_map(|m| Some((m.id, m.unavailable?)))
        .collect()
}

#[tokio::test]
async fn models_the_plan_does_not_include_are_marked() {
    let merged = json!({"isMerged": true, "planInfo": {"planName": "Premium"}});
    let period =
        json!({"autoBucketModels": ["default", "grok-test"], "spendLimitUsage": {"limitType": "user"}});
    assert_eq!(
        left_out(merged.clone(), period.clone()).await,
        [(
            "claude-test".to_string(),
            "not included in your Premium plan".to_string()
        )]
    );
    // Older plans include the others too.
    let older = json!({"planInfo": {"planName": "Pro"}});
    assert!(left_out(older, period).await.is_empty());
    // Credit pays for them.
    let credit = json!({"autoBucketModels": ["grok-test"], "spendLimitUsage": {"individualLimit": 2000}});
    assert!(left_out(merged.clone(), credit).await.is_empty());
    // Without the names of the models it includes, nothing is left out.
    assert!(left_out(merged, json!({})).await.is_empty());
}

#[tokio::test]
async fn a_model_outside_the_plan_is_not_a_used_up_allowance() {
    let refused = |detail: &str| {
        let error = json!({"error": {"code": "resource_exhausted", "message": "Error",
            "details": [{"debug": {"details": {"detail": detail}}}]}});
        envelope(2, error.to_string().as_bytes())
    };
    let request = Request {
        messages: vec![Message::user("hi")],
        ..Request::default()
    };
    for (detail, in_plan) in [
        ("Buy credits or switch to a Grok model to continue.", false),
        ("You have reached your usage limit.", true),
    ] {
        let server = server(vec![Step::Await(1), Step::Send(refused(detail))], Vec::new()).await;
        let events = run(&server, &request).await;
        let Some(StreamEvent::Error { error, .. }) = events.last() else {
            panic!("no error: {events:?}");
        };
        match in_plan {
            true => assert!(matches!(error, AiError::Quota { .. }), "{error:?}"),
            false => assert!(matches!(error, AiError::NotInPlan(_)), "{error:?}"),
        }
    }
}

struct Quiet;

#[async_trait::async_trait]
impl LoginUi for Quiet {
    fn show(&self, _text: &str) {}

    async fn ask(&self, _prompt: &str) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn a_polled_sign_in_waits_until_the_tokens_are_there() {
    let auth = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth/poll"))
        .respond_with(ResponseTemplate::new(404))
        .up_to_n_times(1)
        .mount(&auth)
        .await;
    Mock::given(method("GET"))
        .and(path("/auth/poll"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"accessToken": "access-1", "refreshToken": "refresh-1"})),
        )
        .mount(&auth)
        .await;
    let mut settings = OAuthSettings {
        flow: OAuthFlow::Poll,
        client_id: "client".to_string(),
        authorize_url: "https://example.invalid/sign-in".to_string(),
        token_url: format!("{}/auth/poll?uuid={{uuid}}&verifier={{verifier}}", auth.uri()),
        poll_interval_secs: 1,
        ..OAuthSettings::default()
    };
    settings.credential.access = "accessToken".to_string();
    settings.credential.refresh = "refreshToken".to_string();

    let credential = login_with(
        &http_client(),
        &settings,
        &BTreeMap::new(),
        &Quiet,
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    let Credential::OAuth { access, refresh, .. } = credential else {
        panic!("not an OAuth credential");
    };
    assert_eq!((access.as_str(), refresh.as_str()), ("access-1", "refresh-1"));
    let asked = auth.received_requests().await.unwrap();
    assert_eq!(asked.len(), 2);
    let query: BTreeMap<_, _> = asked[1].url.query_pairs().into_owned().collect();
    assert!(!query["uuid"].is_empty() && !query["verifier"].is_empty());
}

#[tokio::test]
async fn client_messages_are_numbered_from_zero() {
    let server = server(
        vec![
            Step::Await(1),
            Step::Send(request_context()),
            Step::Await(2),
            Step::Send(turn_ended()),
        ],
        Vec::new(),
    )
    .await;
    let request = Request {
        messages: vec![Message::user("hi")],
        ..Request::default()
    };
    done(&run(&server, &request).await);
    assert_eq!(server.seen.lock().unwrap().seqnos, [0, 1]);
}

#[tokio::test]
async fn a_key_that_is_turned_down_at_the_start_of_a_run_is_asked_for_again() {
    let server = MockServer::start().await;
    Mock::given(path("/agent.v1.AgentService/RunSSE"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    let config = ProviderConfig {
        api_key_command: Some(format!("echo run>>{}&& echo key-1", runs.display())),
        ..ProviderConfig::new("cursor", WireApi::CursorAgent, server.uri())
    };
    let credentials = Credentials::with_env(dir.path().join("auth.json"), Arc::new(|_: &str| None));
    let provider = CursorProvider::new(
        config,
        http_client(),
        Arc::new(credentials),
        Vec::new(),
        StallLimits::default(),
    );
    let model = ModelInfo::unknown("cursor", "grok-test");
    for _ in 0..2 {
        let request = Request {
            messages: vec![Message::user("hi")],
            ..Request::default()
        };
        let refused = provider.stream(&model, &request, CancellationToken::new()).await;
        assert!(matches!(refused, Err(AiError::Auth(_))));
    }
    assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 2);
}
