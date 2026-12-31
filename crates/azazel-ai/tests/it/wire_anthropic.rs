use std::collections::BTreeMap;

use azazel_ai::wire::{anthropic, decode_sse};
use azazel_ai::{
    AiError, AssistantMeta, Auth, Block, INVALID_JSON_KEY, Message, ModelInfo, ProviderConfig, Request, Role,
    StopReason, StreamEvent, SystemPart, ThinkingLevel, Tier, ToolSpec, Usage, Window, WireApi,
};
use serde_json::{Value, json};

/// Takes the manual `budget_tokens` thinking form (not a Claude id).
const MANUAL_MODEL: &str = "mock-model";
/// Takes adaptive thinking with every effort level.
const ADAPTIVE_MODEL: &str = "claude-mock-5-1";

fn provider() -> ProviderConfig {
    ProviderConfig {
        requires_key: true,
        ..ProviderConfig::new("mock", WireApi::AnthropicMessages, "https://mock.invalid")
    }
}

fn model(id: &str) -> ModelInfo {
    ModelInfo {
        max_output: 64_000,
        vision: true,
        reasoning: true,
        ..ModelInfo::unknown("mock", id)
    }
}

fn request(messages: Vec<Message>) -> Request {
    Request {
        messages,
        ..Request::default()
    }
}

fn build(req: &Request) -> Value {
    anthropic::build_body(&provider(), &model(MANUAL_MODEL), req)
}

fn build_with_level(model_id: &str, level: ThinkingLevel, max_output: Option<u32>) -> Value {
    let mut req = request(vec![Message::user("hi")]);
    req.thinking = level;
    req.max_output = max_output;
    anthropic::build_body(&provider(), &model(model_id), &req)
}

fn assistant(content: Vec<Block>) -> Message {
    let meta = AssistantMeta {
        provider: "mock".to_string(),
        model: MANUAL_MODEL.to_string(),
        api: WireApi::AnthropicMessages,
        usage: Usage::default(),
        stop: StopReason::ToolUse,
        response_id: None,
        duration_ms: 0,
        sources: Vec::new(),
        phases: Vec::new(),
    };
    Message::assistant(content, meta)
}

fn call(id: &str, name: &str, input: Value) -> Block {
    Block::ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        input,
        signature: None,
    }
}

fn thinking(text: &str, signature: Option<&str>, redacted: bool) -> Block {
    Block::Thinking {
        text: text.to_string(),
        signature: signature.map(str::to_string),
        redacted,
    }
}

fn cache_marker() -> Value {
    json!({"type": "ephemeral"})
}

fn count_cache_markers(value: &Value) -> usize {
    match value {
        Value::Object(map) => {
            usize::from(map.contains_key("cache_control"))
                + map.values().map(count_cache_markers).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(count_cache_markers).sum(),
        _ => 0,
    }
}

#[test]
fn a_one_off_request_carries_no_cache_marker_and_an_ordinary_one_keeps_them() {
    let part = |text: &str, boundary: bool| SystemPart {
        text: text.to_string(),
        name: String::new(),
        cache_boundary: boundary,
    };
    let mut req = request(vec![
        Message::user("first"),
        assistant(vec![Block::text("ok")]),
        Message::user("second"),
    ]);
    req.system = vec![part("identity", true)];
    req.tools = vec![ToolSpec {
        name: "read".into(),
        description: "Read".into(),
        schema: json!({"type": "object"}),
        defer: false,
    }];
    // System, tools and the last user message are marked.
    assert!(count_cache_markers(&build(&req)) >= 2);

    req.one_off = true;
    assert_eq!(count_cache_markers(&build(&req)), 0);
}

fn decode(bytes: &[u8]) -> Vec<StreamEvent> {
    let mut decoder = anthropic::decoder(&provider(), &model(MANUAL_MODEL));
    decode_sse(bytes, decoder.as_mut())
}

/// Serialises stream payloads the way the API frames them: the event name repeats `type`.
fn sse(records: &[Value]) -> Vec<u8> {
    let mut out = String::new();
    for record in records {
        let event = record["type"].as_str().unwrap();
        out.push_str(&format!("event: {event}\ndata: {record}\n\n"));
    }
    out.into_bytes()
}

fn message_start() -> Value {
    json!({
        "type": "message_start",
        "message": {
            "id": "msg_inline", "type": "message", "role": "assistant", "model": "mock-model",
            "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 5, "output_tokens": 1}
        }
    })
}

fn message_delta(stop_reason: &str) -> Value {
    json!({
        "type": "message_delta",
        "delta": {"stop_reason": stop_reason, "stop_sequence": null},
        "usage": {"output_tokens": 9}
    })
}

fn message_stop() -> Value {
    json!({"type": "message_stop"})
}

fn block_start(index: u64, block: Value) -> Value {
    json!({"type": "content_block_start", "index": index, "content_block": block})
}

fn block_delta(index: u64, delta: Value) -> Value {
    json!({"type": "content_block_delta", "index": index, "delta": delta})
}

fn block_stop(index: u64) -> Value {
    json!({"type": "content_block_stop", "index": index})
}

fn text_block(index: u64, text: &str) -> [Value; 3] {
    [
        block_start(index, json!({"type": "text", "text": ""})),
        block_delta(index, json!({"type": "text_delta", "text": text})),
        block_stop(index),
    ]
}

fn done(events: &[StreamEvent]) -> &Message {
    match events.last() {
        Some(StreamEvent::Done { message }) => message,
        other => panic!("expected a final Done event, got {other:?}"),
    }
}

fn failure(events: &[StreamEvent]) -> (&AiError, Option<&Message>) {
    match events.last() {
        Some(StreamEvent::Error { error, partial }) => (error, partial.as_ref()),
        other => panic!("expected a final Error event, got {other:?}"),
    }
}

fn block_end_indexes(events: &[StreamEvent]) -> Vec<usize> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::BlockEnd { index, .. } => Some(*index),
            _ => None,
        })
        .collect()
}

fn usage(input: u64, output: u64, cache_read: u64, cache_write: u64, reasoning: u64) -> Usage {
    Usage {
        input,
        output,
        cache_read,
        cache_write,
        reasoning,
        cost_usd: None,
        cache_ttl_secs: None,
    }
}

// ---- decoder: fixtures ----

#[test]
fn tool_call_fixture_joins_argument_fragments() {
    let events = decode(include_bytes!("../fixtures/anthropic-messages/tool_call.sse"));
    insta::assert_snapshot!(
        "anthropic_tool_call",
        serde_json::to_string_pretty(&events).unwrap()
    );

    assert_eq!(events.first(), Some(&StreamEvent::Start));
    let started = events.iter().find_map(|event| match event {
        StreamEvent::ToolCallStart { index, id, name } => Some((*index, id.as_str(), name.as_str())),
        _ => None,
    });
    assert_eq!(started, Some((1, "toolu_01T1x1fJ34qAmk2tNTrN7Up6", "read")));
    let fragments: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolCallDelta { index: 1, delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    // The API opens every tool call with an empty fragment, which carries nothing to show.
    assert_eq!(
        fragments,
        ["{\"path\":", " \"src/ma", "in.rs\"", ", \"limit\": 40}"]
    );

    let message = done(&events);
    assert_eq!(message.text(), "I'll read the entry point first.");
    let expected_input = json!({"path": "src/main.rs", "limit": 40});
    assert_eq!(
        message.tool_calls().collect::<Vec<_>>(),
        [("toolu_01T1x1fJ34qAmk2tNTrN7Up6", "read", &expected_input)]
    );
    assert!(events.contains(&StreamEvent::BlockEnd {
        index: 1,
        block: message.content[1].clone(),
    }));
    let meta = message.meta.as_ref().unwrap();
    assert_eq!(meta.stop, StopReason::ToolUse);
    assert_eq!(meta.usage, usage(472, 58, 0, 0, 0));
}

#[test]
fn thinking_tool_fixture_keeps_signature_and_block_order() {
    let events = decode(include_bytes!("../fixtures/anthropic-messages/thinking_tool.sse"));
    insta::assert_snapshot!(
        "anthropic_thinking_tool",
        serde_json::to_string_pretty(&events).unwrap()
    );

    assert_eq!(events.first(), Some(&StreamEvent::Start));
    let thought =
        "The user wants every unfinished marker.\nA search over src/ is the cheapest way to find them.";
    let streamed: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ThinkingDelta { index: 0, delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(streamed, thought);
    assert_eq!(block_end_indexes(&events), [0, 1, 2]);

    let message = done(&events);
    let signature = "EqQBCgIYAhIM1gbcDa9GJwZA2b3hGgxBdjrkzLoky3dl1pkiMOYds0Mock==";
    assert_eq!(
        message.content,
        [
            thinking(thought, Some(signature), false),
            Block::text("Searching the sources for markers."),
            call(
                "toolu_01NcR4yWm8Zp2KsVb6HtJq3L",
                "grep",
                json!({"pattern": "FIXME", "path": "src"})
            ),
        ]
    );
    let meta = message.meta.as_ref().unwrap();
    assert_eq!(meta.stop, StopReason::ToolUse);
    assert_eq!(meta.usage, usage(41, 143, 1536, 0, 61));
    assert_eq!(meta.response_id.as_deref(), Some("msg_01Qd7Vn5KsGx3RtB9YwAe2Hu"));
}

#[test]
fn a_paused_reply_goes_back_as_it_is_with_nothing_after_it() {
    let search = json!({"type": "server_tool_use", "id": "s1", "name": "web_search", "input": {}});
    let mut records = vec![message_start()];
    records.extend(text_block(0, "Looking."));
    records.extend([
        block_start(1, search),
        block_stop(1),
        message_delta("pause_turn"),
        message_stop(),
    ]);
    let events = decode(&sse(&records));
    let paused = done(&events).clone();
    assert_eq!(paused.meta.as_ref().unwrap().stop, StopReason::Pause);

    let mut req = request(vec![Message::user("news?"), paused.clone()]);
    req.tail = vec![SystemPart {
        text: "note".into(),
        name: String::new(),
        cache_boundary: false,
    }];
    let body = build(&req);
    let messages = body["messages"].as_array().unwrap();
    // The server call that has not run yet stays, and the note does not follow the reply.
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["content"][1]["type"], "server_tool_use");
    assert!(messages[0]["content"].to_string().contains("note"));

    // Anywhere else a server call without its result is still left out.
    let later = build(&request(vec![
        Message::user("news?"),
        paused,
        Message::user("and?"),
    ]));
    assert!(!later["messages"].to_string().contains("server_tool_use"));
}

#[test]
fn a_reply_cut_off_keeps_its_streaming_text_but_no_half_thinking_or_call() {
    let records = [
        message_start(),
        block_start(0, json!({"type": "thinking", "thinking": ""})),
        block_delta(0, json!({"type": "thinking_delta", "thinking": "hm"})),
        block_start(1, json!({"type": "text", "text": ""})),
        block_delta(1, json!({"type": "text_delta", "text": "half a sent"})),
        block_start(
            2,
            json!({"type": "tool_use", "id": "t1", "name": "write", "input": {}}),
        ),
        block_delta(2, json!({"type": "input_json_delta", "partial_json": "{\"pa"})),
    ];
    let events = decode(&sse(&records));
    let (_, partial) = failure(&events);
    assert_eq!(partial.unwrap().content, [Block::text("half a sent")]);
}

#[test]
fn midstream_error_fixture_ends_with_overloaded_and_completed_blocks() {
    let events = decode(include_bytes!(
        "../fixtures/anthropic-messages/midstream_error.sse"
    ));
    insta::assert_snapshot!(
        "anthropic_midstream_error",
        serde_json::to_string_pretty(&events).unwrap()
    );

    assert_eq!(events.first(), Some(&StreamEvent::Start));
    assert_eq!(events.iter().filter(|event| event.is_terminal()).count(), 1);
    let (error, partial) = failure(&events);
    assert_eq!(*error, AiError::Overloaded);

    // The tool call was still streaming its arguments, so only the finished text block survives.
    let started = events
        .iter()
        .any(|event| matches!(event, StreamEvent::ToolCallStart { index: 1, name, .. } if name == "shell"));
    assert!(started);
    assert_eq!(block_end_indexes(&events), [0]);
    let partial = partial.unwrap();
    assert_eq!(partial.role, Role::Assistant);
    assert_eq!(partial.content, [Block::text("Let me run the tests.")]);
    let meta = partial.meta.as_ref().unwrap();
    assert_eq!(meta.stop, StopReason::Error);
    assert_eq!(meta.usage.input, 88);
}

// ---- decoder: protocol details ----

#[test]
fn a_server_tool_call_without_its_result_is_not_sent_back() {
    let call = |id: &str| Block::Opaque {
        provider: "mock".to_string(),
        item: json!({"type": "server_tool_use", "id": id, "name": "tool_search_tool_bm25", "input": {"query": "browser"}}),
    };
    let result = Block::Opaque {
        provider: "mock".to_string(),
        item: json!({"type": "tool_search_tool_result", "tool_use_id": "srvtoolu_2", "content": {"type": "tool_search_tool_search_result", "tool_references": []}}),
    };
    let reply = assistant(vec![
        call("srvtoolu_1"),
        call("srvtoolu_2"),
        result,
        Block::ToolCall {
            id: "toolu_1".to_string(),
            name: "read".to_string(),
            input: json!({}),
            signature: None,
        },
    ]);
    let req = request(vec![
        Message::user("go"),
        reply,
        Message::tool(vec![Block::tool_result("toolu_1", "ok", false)]),
    ]);
    let body = build(&req);
    let sent: Vec<String> = body["messages"][1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            format!(
                "{} {}",
                b["type"].as_str().unwrap(),
                b["id"].as_str().or(b["tool_use_id"].as_str()).unwrap_or_default()
            )
        })
        .collect();
    // The call that was never answered is left out; the answered pair stays.
    assert_eq!(
        sent,
        [
            "server_tool_use srvtoolu_2",
            "tool_search_tool_result srvtoolu_2",
            "tool_use toolu_1"
        ]
    );
}

#[test]
fn a_tool_search_keeps_its_call_and_its_result_for_the_next_request() {
    let result = json!({
        "type": "tool_search_tool_result",
        "tool_use_id": "srvtoolu_1",
        "content": {
            "type": "tool_search_tool_search_result",
            "tool_references": [{"type": "tool_reference", "tool_name": "browser"}]
        }
    });
    let mut records = vec![
        message_start(),
        block_start(
            0,
            json!({"type": "server_tool_use", "id": "srvtoolu_1", "name": "tool_search_tool_bm25"}),
        ),
        block_delta(
            0,
            json!({"type": "input_json_delta", "partial_json": "{\"query\":\"browser\"}"}),
        ),
        block_stop(0),
        block_start(1, result.clone()),
        block_stop(1),
    ];
    records.push(block_start(
        2,
        json!({"type": "tool_use", "id": "toolu_1", "name": "browser", "input": {}}),
    ));
    records.push(block_stop(2));
    records.extend([message_delta("tool_use"), message_stop()]);
    let message = done(&decode(&sse(&records))).clone();
    let kinds: Vec<String> = message
        .content
        .iter()
        .map(|b| match b {
            Block::Opaque { item, .. } => item["type"].as_str().unwrap_or_default().to_string(),
            Block::ToolCall { name, .. } => format!("call {name}"),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        ["server_tool_use", "tool_search_tool_result", "call browser"]
    );

    // Replayed, the pair goes back unchanged and in order.
    let mut req = request(vec![
        Message::user("open the page"),
        message,
        Message::tool(vec![Block::tool_result("toolu_1", "ok", false)]),
    ]);
    req.tools = vec![ToolSpec {
        name: "browser".to_string(),
        description: "Browse".to_string(),
        schema: json!({"type": "object"}),
        defer: true,
    }];
    let body = build(&req);
    let sent: Vec<&str> = body["messages"][1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(sent, ["server_tool_use", "tool_search_tool_result", "tool_use"]);
    assert_eq!(body["messages"][1]["content"][1], result);
}

#[test]
fn server_blocks_stay_opaque_and_api_indexes_become_dense() {
    let search_result = json!({
        "type": "web_search_tool_result",
        "tool_use_id": "srvtoolu_1",
        "content": [{"type": "web_search_result", "title": "Mock", "url": "https://mock.invalid/a"}]
    });
    let mut records = vec![
        message_start(),
        block_start(0, json!({"type": "redacted_thinking", "data": "ENCRYPTED"})),
        block_stop(0),
        block_start(
            1,
            json!({"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {}}),
        ),
        block_delta(
            1,
            json!({"type": "input_json_delta", "partial_json": "{\"query\":"}),
        ),
        block_delta(
            1,
            json!({"type": "input_json_delta", "partial_json": " \"rust\"}"}),
        ),
        block_stop(1),
        block_start(2, search_result.clone()),
        block_stop(2),
    ];
    // The API index jumps from 2 to 7; ours continues at 3.
    records.extend(text_block(7, "Found it."));
    records.extend([message_delta("end_turn"), message_stop()]);
    let events = decode(&sse(&records));

    assert_eq!(block_end_indexes(&events), [0, 1, 2, 3]);
    assert!(events.contains(&StreamEvent::TextDelta {
        index: 3,
        delta: "Found it.".to_string(),
    }));
    let message = done(&events);
    assert_eq!(
        message.content,
        [
            thinking("", Some("ENCRYPTED"), true),
            Block::Opaque {
                provider: "mock".to_string(),
                item: json!({
                    "type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search",
                    "input": {"query": "rust"}
                }),
            },
            Block::Opaque {
                provider: "mock".to_string(),
                item: search_result,
            },
            Block::text("Found it."),
        ]
    );
    // A server-side tool call is not ours to run.
    assert_eq!(message.meta.as_ref().unwrap().stop, StopReason::Stop);
}

#[test]
fn empty_tool_arguments_become_an_object_and_invalid_ones_are_kept_raw() {
    let tool = |id: &str| json!({"type": "tool_use", "id": id, "name": "todo", "input": {}});
    let records = [
        message_start(),
        block_start(0, tool("call_empty")),
        block_delta(0, json!({"type": "input_json_delta", "partial_json": ""})),
        block_stop(0),
        block_start(1, tool("call_cut")),
        block_delta(
            1,
            json!({"type": "input_json_delta", "partial_json": "{\"items\": [1, "}),
        ),
        block_stop(1),
        message_delta("max_tokens"),
        message_stop(),
    ];
    let events = decode(&sse(&records));

    let message = done(&events);
    let empty = json!({});
    let cut = json!({ INVALID_JSON_KEY: "{\"items\": [1, " });
    assert_eq!(
        message.tool_calls().collect::<Vec<_>>(),
        [("call_empty", "todo", &empty), ("call_cut", "todo", &cut)]
    );
    // A message that contains tool calls reports ToolUse even when the output was cut.
    assert_eq!(message.meta.as_ref().unwrap().stop, StopReason::ToolUse);
}

#[test]
fn stream_that_ends_early_is_a_network_error() {
    let cut = "stream ended before the response was complete";

    // Cut inside the first block: the text that had streamed is the partial message.
    let events = decode(&sse(&[
        message_start(),
        block_start(0, json!({"type": "text", "text": ""})),
        block_delta(0, json!({"type": "text_delta", "text": "par"})),
    ]));
    assert_eq!(events.first(), Some(&StreamEvent::Start));
    let (error, partial) = failure(&events);
    assert_eq!(*error, AiError::Network(cut.to_string()));
    assert_eq!(partial.unwrap().content, [Block::text("par")]);

    // Cut after a finished block but before the stop reason.
    let mut records = vec![message_start()];
    records.extend(text_block(0, "whole block"));
    let events = decode(&sse(&records));
    let (error, partial) = failure(&events);
    assert_eq!(*error, AiError::Network(cut.to_string()));
    assert_eq!(partial.unwrap().content, [Block::text("whole block")]);

    // An empty body still opens with Start.
    let events = decode(b"");
    assert_eq!(events.len(), 2);
    assert_eq!(events.first(), Some(&StreamEvent::Start));
    assert_eq!(failure(&events), (&AiError::Network(cut.to_string()), None));
}

#[test]
fn stream_missing_only_message_stop_is_complete() {
    let mut records = vec![message_start()];
    records.extend(text_block(0, "all of it"));
    records.push(message_delta("end_turn"));
    let events = decode(&sse(&records));

    let message = done(&events);
    assert_eq!(message.text(), "all of it");
    assert_eq!(message.meta.as_ref().unwrap().stop, StopReason::Stop);
}

#[test]
fn in_band_errors_are_classified_by_error_type() {
    let too_long = "prompt is too long: 215000 tokens > 200000 maximum";
    let cases = [
        ("overloaded_error", "Overloaded", AiError::Overloaded),
        (
            "rate_limit_error",
            "Rate limited",
            AiError::RateLimit { retry_after: None },
        ),
        (
            "authentication_error",
            "invalid x-api-key",
            AiError::Auth("invalid x-api-key".to_string()),
        ),
        (
            "permission_error",
            "not allowed",
            AiError::Auth("not allowed".to_string()),
        ),
        ("invalid_request_error", too_long, AiError::ContextOverflow),
        (
            "api_error",
            "Internal server error",
            AiError::Server {
                status: 500,
                body: "Internal server error".to_string(),
            },
        ),
    ];
    for (kind, message, expected) in cases {
        let record = json!({"type": "error", "error": {"type": kind, "message": message}});
        // The error arrives before `message_start`: Start still comes first.
        let events = decode(&sse(&[record]));
        assert_eq!(
            events,
            [
                StreamEvent::Start,
                StreamEvent::Error {
                    error: expected,
                    partial: None,
                },
            ],
            "{kind}"
        );
    }
}

// ---- build_body ----

#[test]
fn explicit_output_limit_is_sent_and_temperature_depends_on_api_version() {
    let mut req = request(vec![Message::user("hi")]);
    req.max_output = Some(1234);
    req.temperature = Some(0.7);

    // The default API version rejects sampling parameters.
    let body = build(&req);
    assert_eq!(body["max_tokens"], 1234);
    assert!(body.get("temperature").is_none());

    // A provider pinned to the previous version still accepts it, as the exact decimal.
    let mut pinned = provider();
    pinned
        .headers
        .insert("Anthropic-Version".to_string(), "2023-06-01".to_string());
    let body = anthropic::build_body(&pinned, &model(MANUAL_MODEL), &req);
    assert_eq!(body["temperature"], json!(0.7));

    // ...but never together with thinking.
    req.thinking = ThinkingLevel::Low;
    let body = anthropic::build_body(&pinned, &model(MANUAL_MODEL), &req);
    assert!(body.get("temperature").is_none());
    assert_eq!(body["thinking"]["type"], "enabled");
}

#[test]
fn system_parts_become_text_blocks_with_a_marker_on_the_last_boundary() {
    let part = |text: &str, cache_boundary: bool| SystemPart {
        text: text.to_string(),
        name: String::new(),
        cache_boundary,
    };
    let mut req = request(vec![Message::user("hi")]);
    req.system = vec![
        part("identity", false),
        part("   ", false),
        part("rules", true),
        part("skills", true),
        part("environment", false),
    ];
    assert_eq!(
        build(&req)["system"],
        json!([
            {"type": "text", "text": "identity"},
            {"type": "text", "text": "rules"},
            {"type": "text", "text": "skills", "cache_control": cache_marker()},
            {"type": "text", "text": "environment"}
        ])
    );

    // An empty boundary part moves the marker to the block before it.
    req.system = vec![
        part("identity", false),
        part("", true),
        part("environment", false),
    ];
    assert_eq!(
        build(&req)["system"],
        json!([
            {"type": "text", "text": "identity", "cache_control": cache_marker()},
            {"type": "text", "text": "environment"}
        ])
    );

    // Without a boundary nothing in the system prompt is marked.
    req.system = vec![part("identity", false)];
    assert_eq!(
        build(&req)["system"],
        json!([{"type": "text", "text": "identity"}])
    );
}

#[test]
fn tools_map_to_input_schema_and_only_the_last_is_cached() {
    let schema = json!({
        "type": "object",
        "properties": {"path": {"type": "string"}},
        "required": ["path"]
    });
    let mut req = request(vec![Message::user("hi")]);
    req.tools = vec![
        ToolSpec {
            name: "edit".to_string(),
            description: "Edit a file".to_string(),
            schema: schema.clone(),
            defer: false,
        },
        ToolSpec {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            schema: Value::Null,
            defer: false,
        },
    ];
    assert_eq!(
        build(&req)["tools"],
        json!([
            {"name": "edit", "description": "Edit a file", "input_schema": schema},
            {
                "name": "read",
                "description": "Read a file",
                "input_schema": {"type": "object", "properties": {}},
                "cache_control": cache_marker()
            }
        ])
    );
}

#[test]
fn tool_calls_and_results_replay_and_tool_turn_merges_with_user_turn() {
    let png = Block::Image {
        mime: "image/png".to_string(),
        data: "QUJD".to_string(),
    };
    let req = request(vec![
        Message::user("list files"),
        assistant(vec![
            Block::text("Looking."),
            call("call_1", "glob", json!({"pattern": "*.rs"})),
            call("call_2", "read", Value::Null),
        ]),
        Message::tool(vec![
            Block::tool_result("call_1", "a.rs", false),
            Block::ToolResult {
                call_id: "call_2".to_string(),
                content: vec![Block::text("boom"), png],
                is_error: true,
            },
        ]),
        // A steer sent during the tool batch: on the wire it shares the user turn with the results.
        Message::user("also check b.rs"),
    ]);
    assert_eq!(
        build(&req)["messages"],
        json!([
            {
                "role": "user",
                "content": [{"type": "text", "text": "list files", "cache_control": cache_marker()}]
            },
            {
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "Looking."},
                    {"type": "tool_use", "id": "call_1", "name": "glob", "input": {"pattern": "*.rs"}},
                    {"type": "tool_use", "id": "call_2", "name": "read", "input": {}}
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "call_1",
                        "content": [{"type": "text", "text": "a.rs"}]
                    },
                    {
                        "type": "tool_result",
                        "tool_use_id": "call_2",
                        "content": [
                            {"type": "text", "text": "boom"},
                            {
                                "type": "image",
                                "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}
                            }
                        ],
                        "is_error": true
                    },
                    {"type": "text", "text": "also check b.rs", "cache_control": cache_marker()}
                ]
            }
        ])
    );
}

#[test]
fn cache_markers_cover_the_last_two_user_turns_and_stay_within_four() {
    let mut req = request(vec![
        Message::user("first"),
        assistant(vec![Block::text("one")]),
        Message::user("second"),
        assistant(vec![call("call_1", "read", json!({"path": "a"}))]),
        Message::tool(vec![Block::tool_result("call_1", "contents", false)]),
    ]);
    req.system = vec![SystemPart {
        text: "rules".to_string(),
        name: String::new(),
        cache_boundary: true,
    }];
    req.tools = vec![ToolSpec {
        name: "read".to_string(),
        description: "Read a file".to_string(),
        schema: json!({"type": "object"}),
        defer: false,
    }];
    let body = build(&req);

    // The system prompt's mark covers the tools before it, so they get none of their own.
    assert_eq!(count_cache_markers(&body), 3);
    assert_eq!(count_cache_markers(&body["tools"]), 0);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(count_cache_markers(&messages[0]), 0);
    assert_eq!(messages[2]["content"][0]["cache_control"], cache_marker());
    // The marker sits on the tool result itself, not inside its content.
    assert_eq!(messages[4]["content"][0]["type"], "tool_result");
    assert_eq!(messages[4]["content"][0]["cache_control"], cache_marker());
    assert_eq!(count_cache_markers(&messages[4]["content"][0]["content"]), 0);
    assert_eq!(
        count_cache_markers(&messages[1]) + count_cache_markers(&messages[3]),
        0
    );
}

/// Indexes of the messages that carry a cache mark.
fn marked_messages(body: &Value) -> Vec<usize> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, message)| count_cache_markers(message) > 0)
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn a_long_conversation_gets_a_mark_deep_inside_that_stays_put_while_it_grows() {
    let conversation = |turns: usize| {
        let mut messages = Vec::new();
        for n in 0..turns {
            messages.push(Message::user(format!("question {n}")));
            messages.push(assistant(vec![Block::text(format!("answer {n}"))]));
        }
        messages.push(Message::user("last"));
        let mut req = request(messages);
        req.system = vec![SystemPart {
            text: "rules".to_string(),
            name: String::new(),
            cache_boundary: true,
        }];
        req.tools = vec![ToolSpec {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            schema: json!({"type": "object"}),
            defer: false,
        }];
        build(&req)
    };

    // A short one has only the marks at its end.
    assert_eq!(marked_messages(&conversation(5)), vec![8, 10]);

    // From 32 messages on, a user turn before the middle is marked too, and the mark does not
    // move with every turn: requests keep finding what an earlier one wrote there.
    let deep = |turns: usize| marked_messages(&conversation(turns))[0];
    assert_eq!(marked_messages(&conversation(20)), vec![14, 38, 40]);
    for turns in 16..32 {
        let body = conversation(turns);
        assert_eq!(deep(turns), 14, "{turns} turns");
        assert_eq!(count_cache_markers(&body), 4, "{turns} turns");
    }
    assert_eq!(deep(32), 30);
}

#[test]
fn deferred_tools_are_sent_for_the_api_to_search_and_never_carry_a_cache_mark() {
    let client = azazel_ai::tls::client();
    let (provider, model) = (provider(), model(MANUAL_MODEL));
    let tool = |name: &str, defer: bool| ToolSpec {
        name: name.to_string(),
        description: format!("{name} things"),
        schema: json!({"type": "object"}),
        defer,
    };
    let send = |req: &azazel_ai::Request| {
        anthropic::build_request(&client, &provider, &model, req, &Auth::ApiKey("sk-mock".into()))
            .build()
            .unwrap()
    };
    let beta_of = |sent: &reqwest::Request| {
        sent.headers()
            .get("anthropic-beta")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let mut req = request(vec![Message::user("hi")]);
    req.tools = vec![tool("read", false), tool("zz_browser", true)];
    let sent = send(&req);
    assert!(
        beta_of(&sent).contains("advanced-tool-use-2025-11-20"),
        "{}",
        beta_of(&sent)
    );
    let body: Value = serde_json::from_slice(sent.body().unwrap().as_bytes().unwrap()).unwrap();
    let tools = body["tools"].as_array().unwrap();
    let browser = tools.iter().find(|t| t["name"] == "zz_browser").unwrap();
    assert_eq!(browser["defer_loading"], json!(true));
    assert!(browser.get("cache_control").is_none(), "{browser}");
    assert!(
        tools
            .iter()
            .any(|t| t["type"] == "tool_search_tool_bm25_20251119"),
        "{tools:?}"
    );
    // The mark goes on the last tool that is in the prompt.
    let read = tools.iter().find(|t| t["name"] == "read").unwrap();
    assert_eq!(read["cache_control"], cache_marker());

    // Without deferred tools there is no search tool and no beta.
    req.tools = vec![tool("read", false)];
    let sent = send(&req);
    let body: Value = serde_json::from_slice(sent.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(body["tools"].as_array().unwrap().len(), 1);
    assert!(
        !beta_of(&sent).contains("advanced-tool-use"),
        "{}",
        beta_of(&sent)
    );
}

#[test]
fn a_one_off_request_writes_no_cache_nothing_would_read() {
    let mut req = request(vec![Message::user("summarise this")]);
    req.system = vec![SystemPart {
        text: "You summarise.".to_string(),
        name: String::new(),
        cache_boundary: false,
    }];
    assert_eq!(count_cache_markers(&build(&req)), 0);

    // The first request of a conversation has a stable prompt to cache.
    req.system[0].cache_boundary = true;
    assert!(count_cache_markers(&build(&req)) > 0);
}

#[test]
fn only_claude_4_5_and_later_search_deferred_tools() {
    for id in [
        "claude-sonnet-4-5",
        "claude-opus-4-5-20251101",
        "claude-haiku-4-5",
        "claude-opus-4-6",
        "claude-fable-5-2",
    ] {
        assert!(anthropic::searches_tools(id), "{id}");
    }
    for id in [
        "claude-sonnet-4-20250514",
        "claude-opus-4-1",
        "claude-3-7-sonnet-latest",
        "glm-4.6",
        "kimi-k2",
    ] {
        assert!(!anthropic::searches_tools(id), "{id}");
    }
}

#[test]
fn a_subscription_login_names_its_client_without_a_system_prompt_too() {
    let client = azazel_ai::tls::client();
    let (provider, model) = (provider(), model(MANUAL_MODEL));
    let mut req = request(vec![Message::user("hi")]);
    req.system = Vec::new();
    let system = |auth: Auth| -> Value {
        let sent = anthropic::build_request(&client, &provider, &model, &req, &auth)
            .build()
            .unwrap();
        let body: Value = serde_json::from_slice(sent.body().unwrap().as_bytes().unwrap()).unwrap();
        body["system"].clone()
    };

    let login = system(Auth::OAuth {
        access: "tok-mock".to_string(),
        fields: BTreeMap::new(),
    });
    assert!(
        login[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Claude Code")),
        "{login}"
    );
    assert_eq!(system(Auth::ApiKey("sk-mock".to_string())), Value::Null);
}

#[test]
fn a_subscription_login_has_every_cache_mark_kept_for_an_hour() {
    let client = azazel_ai::tls::client();
    let (provider, model) = (provider(), model(MANUAL_MODEL));
    let mut req = request(vec![
        Message::user("first"),
        assistant(vec![Block::text("one")]),
        Message::user("second"),
    ]);
    req.system = vec![SystemPart {
        text: "rules".to_string(),
        name: String::new(),
        cache_boundary: true,
    }];
    let marks = |auth: Auth| -> Vec<Value> {
        let sent = anthropic::build_request(&client, &provider, &model, &req, &auth)
            .build()
            .unwrap();
        let body: Value = serde_json::from_slice(sent.body().unwrap().as_bytes().unwrap()).unwrap();
        let mut found = Vec::new();
        for block in body["system"].as_array().unwrap() {
            found.extend(block.get("cache_control").cloned());
        }
        for message in body["messages"].as_array().unwrap() {
            for block in message["content"].as_array().unwrap() {
                found.extend(block.get("cache_control").cloned());
            }
        }
        found
    };

    let login = marks(Auth::OAuth {
        access: "tok-mock".to_string(),
        fields: BTreeMap::new(),
    });
    assert_eq!(login.len(), 3);
    assert!(
        login
            .iter()
            .all(|mark| *mark == json!({"type": "ephemeral", "ttl": "1h"})),
        "{login:?}"
    );
    // A key pays by the token, and an hour's cache costs twice the input price to write.
    let key = marks(Auth::ApiKey("sk-mock".to_string()));
    assert_eq!(key.len(), 3);
    assert!(key.iter().all(|mark| *mark == cache_marker()), "{key:?}");
}

#[test]
fn assistant_turn_replays_thinking_and_opaque_blocks_in_original_order() {
    let server_call = json!({
        "type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "x"}
    });
    let server_result = json!({
        "type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": []
    });
    let req = request(vec![
        Message::user("go"),
        assistant(vec![
            thinking("plan", Some("sig-1"), false),
            thinking("", Some("ENCRYPTED"), true),
            Block::text("On it."),
            // Neither of these can be verified by the API, so they are not sent.
            thinking("unsigned", None, false),
            thinking("empty signature", Some(""), false),
            thinking("progress update", Some("sig-2"), false),
            call("call_1", "read", json!({"path": "a"})),
            Block::Opaque {
                provider: "mock".to_string(),
                item: server_call.clone(),
            },
            Block::Opaque {
                provider: "mock".to_string(),
                item: server_result.clone(),
            },
            Block::Opaque {
                provider: "other".to_string(),
                item: json!({"type": "reasoning", "id": "rs_1"}),
            },
        ]),
        Message::tool(vec![Block::tool_result("call_1", "contents", false)]),
    ]);
    assert_eq!(
        build(&req)["messages"][1],
        json!({
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "plan", "signature": "sig-1"},
                {"type": "redacted_thinking", "data": "ENCRYPTED"},
                {"type": "text", "text": "On it."},
                {"type": "thinking", "thinking": "progress update", "signature": "sig-2"},
                {"type": "tool_use", "id": "call_1", "name": "read", "input": {"path": "a"}},
                server_call,
                server_result
            ]
        })
    );
}

#[test]
fn manual_models_get_a_budget_per_level_below_max_tokens() {
    let levels = [
        (ThinkingLevel::Minimal, 1024),
        (ThinkingLevel::Low, 4096),
        (ThinkingLevel::Medium, 10_000),
        (ThinkingLevel::High, 24_000),
        (ThinkingLevel::Xhigh, 48_000),
        (ThinkingLevel::Max, 62_976),
    ];
    for (level, budget) in levels {
        let body = build_with_level(MANUAL_MODEL, level, None);
        assert_eq!(
            body["thinking"],
            json!({"type": "enabled", "budget_tokens": budget}),
            "{level}"
        );
        assert_eq!(body["max_tokens"], 64_000, "{level}");
        assert!(body.get("output_config").is_none(), "{level}");
    }

    // A requested limit below the budget is raised so the answer still has room.
    let body = build_with_level(MANUAL_MODEL, ThinkingLevel::High, Some(2000));
    assert_eq!(body["thinking"]["budget_tokens"], 24_000);
    assert_eq!(body["max_tokens"], 25_024);
    // One that already clears the budget is left alone.
    let body = build_with_level(MANUAL_MODEL, ThinkingLevel::Low, Some(8000));
    assert_eq!(body["max_tokens"], 8000);
}

#[test]
fn thinking_shape_follows_the_model_generation() {
    let thinking_type = |model_id: &str| {
        let body = build_with_level(model_id, ThinkingLevel::Medium, None);
        body["thinking"]["type"].as_str().unwrap().to_string()
    };
    let manual = [
        "mock-model",
        "claude-mock-4-5",
        "claude-mock-4-5-20990101",
        "claude-mock-4-20990101",
        "claude-3-7-mock-20990101",
        "vendor.claude-mock-4-5-20990101-v1:0",
        "vendor/claude-mock-4.5",
    ];
    for model_id in manual {
        assert_eq!(thinking_type(model_id), "enabled", "{model_id}");
    }
    let adaptive = [
        "claude-mock-4-6",
        "claude-mock-4-7",
        "claude-mock-5",
        "claude-mock-5-1",
        "claude-mock-preview",
        "vendor.claude-mock-5-5-v1:0",
        "claude-mock-5@20990101",
    ];
    for model_id in adaptive {
        assert_eq!(thinking_type(model_id), "adaptive", "{model_id}");
    }
}

#[test]
fn adaptive_models_get_an_effort_per_level_and_no_budget() {
    let levels = [
        (ThinkingLevel::Minimal, "low"),
        (ThinkingLevel::Low, "low"),
        (ThinkingLevel::Medium, "medium"),
        (ThinkingLevel::High, "high"),
        (ThinkingLevel::Xhigh, "xhigh"),
        (ThinkingLevel::Max, "max"),
    ];
    for (level, effort) in levels {
        let body = build_with_level(ADAPTIVE_MODEL, level, Some(2000));
        assert_eq!(
            body["thinking"],
            json!({"type": "adaptive", "display": "summarized"}),
            "{level}"
        );
        assert_eq!(body["output_config"], json!({"effort": effort}), "{level}");
        // No budget to stay above, so the requested limit is sent unchanged.
        assert_eq!(body["max_tokens"], 2000, "{level}");
    }

    // The first adaptive generation and unversioned ids have no `xhigh` effort.
    for model_id in ["claude-mock-4-6", "claude-mock-preview"] {
        let body = build_with_level(model_id, ThinkingLevel::Xhigh, None);
        assert_eq!(body["output_config"]["effort"], "high", "{model_id}");
        let body = build_with_level(model_id, ThinkingLevel::Max, None);
        assert_eq!(body["output_config"]["effort"], "max", "{model_id}");
    }
    let body = build_with_level("claude-mock-4-7", ThinkingLevel::Xhigh, None);
    assert_eq!(body["output_config"]["effort"], "xhigh");
}

#[test]
fn thinking_off_or_unsupported_sends_no_thinking_fields() {
    for model_id in [MANUAL_MODEL, ADAPTIVE_MODEL] {
        let off = build_with_level(model_id, ThinkingLevel::Off, None);
        let mut plain = model(model_id);
        plain.reasoning = false;
        let mut req = request(vec![Message::user("hi")]);
        req.thinking = ThinkingLevel::High;
        let unsupported = anthropic::build_body(&provider(), &plain, &req);
        for body in [off, unsupported] {
            assert!(body.get("thinking").is_none(), "{model_id}");
            assert!(body.get("output_config").is_none(), "{model_id}");
            assert_eq!(body["max_tokens"], 64_000, "{model_id}");
        }
    }
}

#[test]
fn manual_thinking_waits_for_a_turn_that_opens_with_thinking() {
    let tool_turn = |first: Option<Block>| {
        let mut content: Vec<Block> = first.into_iter().collect();
        content.push(call("call_1", "read", json!({"path": "a"})));
        vec![
            Message::user("go"),
            assistant(content),
            Message::tool(vec![Block::tool_result("call_1", "contents", false)]),
        ]
    };
    let build_medium = |model_id: &str, messages: Vec<Message>| {
        let mut req = request(messages);
        req.thinking = ThinkingLevel::Medium;
        anthropic::build_body(&provider(), &model(model_id), &req)
    };

    // The turn in progress was started without thinking (for example by another model).
    let body = build_medium(MANUAL_MODEL, tool_turn(None));
    assert!(body.get("thinking").is_none());
    assert_eq!(body["max_tokens"], 64_000);

    // It opens with a thinking block: thinking continues.
    let opened = tool_turn(Some(thinking("plan", Some("sig-1"), false)));
    let body = build_medium(MANUAL_MODEL, opened);
    assert_eq!(body["thinking"]["budget_tokens"], 10_000);

    // A new user prompt starts a fresh turn, whatever came before.
    let mut finished = tool_turn(None);
    finished.push(assistant(vec![Block::text("done")]));
    finished.push(Message::user("next"));
    let body = build_medium(MANUAL_MODEL, finished);
    assert_eq!(body["thinking"]["budget_tokens"], 10_000);

    // Adaptive thinking has no such requirement.
    let body = build_medium(ADAPTIVE_MODEL, tool_turn(None));
    assert_eq!(body["thinking"]["type"], "adaptive");
}

// ---- build_request / models_request ----

fn header(request: &reqwest::Request, name: &str) -> Option<String> {
    request
        .headers()
        .get(name)
        .map(|value| value.to_str().unwrap().to_string())
}

#[test]
fn build_request_posts_the_body_with_version_and_auth_headers() {
    let client = azazel_ai::tls::client();
    let (provider, model) = (provider(), model(MANUAL_MODEL));
    let req = request(vec![Message::user("hi")]);
    let send = |auth: Auth| {
        anthropic::build_request(&client, &provider, &model, &req, &auth)
            .build()
            .unwrap()
    };

    let sent = send(Auth::ApiKey("sk-mock".to_string()));
    assert_eq!(*sent.method(), reqwest::Method::POST);
    assert_eq!(sent.url().as_str(), "https://mock.invalid/v1/messages");
    assert_eq!(header(&sent, "x-api-key").as_deref(), Some("sk-mock"));
    assert_eq!(header(&sent, "authorization"), None);
    assert_eq!(header(&sent, "anthropic-version").as_deref(), Some("2026-10-21"));
    assert_eq!(header(&sent, "content-type").as_deref(), Some("application/json"));
    let body: Value = serde_json::from_slice(sent.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(body, anthropic::build_body(&provider, &model, &req));

    let sent = send(Auth::OAuth {
        access: "tok-mock".to_string(),
        fields: BTreeMap::new(),
    });
    assert_eq!(header(&sent, "authorization").as_deref(), Some("Bearer tok-mock"));
    assert_eq!(header(&sent, "x-api-key"), None);

    let sent = send(Auth::None);
    assert_eq!(header(&sent, "authorization"), None);
    assert_eq!(header(&sent, "x-api-key"), None);
}

// ---- classify_error / parse_models ----

#[test]
fn classify_error_returns_only_what_the_generic_mapping_would_miss() {
    let envelope = |kind: &str, message: &str| {
        json!({
            "type": "error",
            "error": {"type": kind, "message": message},
            "request_id": "req_mock"
        })
        .to_string()
    };
    let too_long = "prompt is too long: 215000 tokens > 200000 maximum";
    let over_limit = "input length and `max_tokens` exceed context limit: 199000 + 8192 > 200000";
    let credit = "Your credit balance is too low";
    let invalid = "invalid_request_error";
    let overflow = Some(AiError::ContextOverflow);
    let overloaded = Some(AiError::Overloaded);
    let rate_limit = Some(AiError::RateLimit { retry_after: None });
    let billing = Some(AiError::Quota {
        resets_at: None,
        message: credit.to_string(),
    });
    let cases = [
        (400, invalid, too_long, overflow.clone()),
        (400, invalid, over_limit, overflow.clone()),
        (
            413,
            "request_too_large",
            "Request too large",
            Some(AiError::PayloadTooLarge),
        ),
        (413, "request_too_large", too_long, overflow),
        (529, "overloaded_error", "Overloaded", overloaded.clone()),
        // The generic mapping would call this a plain server error.
        (500, "overloaded_error", "Overloaded", overloaded),
        (400, "rate_limit_error", "Slow down", rate_limit.clone()),
        // Out of credit: another account or model may answer.
        (402, "billing_error", credit, billing.clone()),
        (400, invalid, credit, billing),
        // A subscription refusing to bill the request to the plan: the account's allowance is
        // used up, so another account or model may answer.
        (
            400,
            invalid,
            "You're out of extra usage. Add more at claude.ai/settings/usage",
            Some(AiError::Quota {
                resets_at: None,
                message: "You're out of extra usage. Add more at claude.ai/settings/usage".into(),
            }),
        ),
        (401, "authentication_error", "invalid x-api-key", None),
        (403, "permission_error", "not allowed", None),
        (429, "rate_limit_error", "Slow down", None),
        (404, "not_found_error", "model: mock-model", None),
        (500, "api_error", "Internal server error", None),
        (504, "timeout_error", "Timed out", None),
    ];
    for (status, kind, message, expected) in cases {
        assert_eq!(
            anthropic::classify_error(status, &envelope(kind, message)),
            expected,
            "{status} {kind}"
        );
    }

    // The edge proxy answers without the JSON envelope.
    assert_eq!(
        anthropic::classify_error(413, "<html>Payload Too Large</html>"),
        Some(AiError::PayloadTooLarge)
    );
    assert_eq!(anthropic::classify_error(502, "<html>Bad Gateway</html>"), None);
    assert_eq!(anthropic::classify_error(400, ""), None);
}

fn unified(pairs: &[(&str, &str)]) -> reqwest::header::HeaderMap {
    pairs
        .iter()
        .map(|(name, value)| {
            (
                format!("anthropic-ratelimit-unified-{name}").parse().unwrap(),
                value.parse().unwrap(),
            )
        })
        .collect::<reqwest::header::HeaderMap<reqwest::header::HeaderValue>>()
}

fn window(name: &str, used: f32, resets_at: Option<u64>, status: &str) -> Window {
    Window::new(name, used, resets_at, status)
}

#[test]
fn limits_reads_the_usage_windows_of_a_subscription_from_the_headers() {
    // What a subscription answers while everything is within its allowance.
    let headers = unified(&[
        ("status", "allowed"),
        ("reset", "1790000000"),
        ("representative-claim", "five_hour"),
        ("5h-utilization", "0.42"),
        ("5h-reset", "1790000000"),
        ("7d-utilization", "0.07"),
        ("7d-reset", "1790500000"),
        ("overage-status", "rejected"),
        ("overage-disabled-reason", "org_level_disabled"),
    ]);
    assert_eq!(
        anthropic::limits(&headers),
        [
            window("5h", 0.42, Some(1_790_000_000), "allowed"),
            window("7d", 0.07, Some(1_790_500_000), "allowed"),
            window("overage", 0.0, None, "rejected (org_level_disabled)"),
        ]
    );

    // The status speaks about the window the claim names; the other stays allowed.
    let headers = unified(&[
        ("status", "rejected"),
        ("reset", "1790500000"),
        ("representative-claim", "seven_day"),
        ("5h-utilization", "0.5"),
        ("5h-reset", "1790000000"),
        ("7d-utilization", "1.0"),
        ("7d-reset", "1790500000"),
    ]);
    let windows = anthropic::limits(&headers);
    assert_eq!(windows[0], window("5h", 0.5, Some(1_790_000_000), "allowed"));
    assert_eq!(windows[1], window("7d", 1.0, Some(1_790_500_000), "rejected"));
    assert!(windows[1].exhausted() && !windows[0].exhausted());
    assert_eq!(windows[1].label(), "7-day limit");

    // A claim without utilisation headers of its own still becomes a window.
    let headers = unified(&[
        ("status", "allowed_warning"),
        ("reset", "1790600000"),
        ("representative-claim", "seven_day_opus"),
        ("overage-status", "allowed"),
        ("overage-reset", "1791000000"),
    ]);
    assert_eq!(
        anthropic::limits(&headers),
        [
            window("7d-opus", 0.0, Some(1_790_600_000), "allowed_warning").scoped("Opus"),
            window("overage", 0.0, Some(1_791_000_000), "allowed"),
        ]
    );
    let headers = unified(&[
        ("status", "rejected"),
        ("representative-claim", "five_hour"),
        ("reset", "1790000000"),
    ]);
    assert_eq!(
        anthropic::limits(&headers),
        [window("5h", 1.0, Some(1_790_000_000), "rejected")]
    );

    // The weekly window of the Fable models has headers of its own; it counts those models.
    let headers = unified(&[
        ("status", "rejected"),
        ("reset", "1790700000"),
        ("representative-claim", "seven_day_overage_included"),
        ("7d-utilization", "0.4"),
        ("7d-reset", "1790500000"),
        ("7d_oi-utilization", "1.0"),
        ("7d_oi-reset", "1790700000"),
    ]);
    let windows = anthropic::limits(&headers);
    assert_eq!(windows[0], window("7d", 0.4, Some(1_790_500_000), "allowed"));
    assert_eq!(
        windows[1],
        window("7d-fable", 1.0, Some(1_790_700_000), "rejected").scoped("Fable")
    );
    assert_eq!(windows[1].label(), "7-day Fable limit");
    assert!(windows[1].counts("claude-fable-5-2") && !windows[1].counts("claude-opus-5-5"));

    // An API key's responses carry none of these headers.
    assert!(anthropic::limits(&reqwest::header::HeaderMap::new()).is_empty());
    let headers = unified(&[("5h-utilization", "not a number"), ("status", "allowed")]);
    assert!(anthropic::limits(&headers).is_empty());
}

#[test]
fn a_full_usage_window_is_a_quota_error_with_its_reset_time() {
    let body = json!({"type": "error", "error": {"type": "rate_limit_error", "message": "This request would exceed your account's rate limit."}}).to_string();
    let rejected = unified(&[
        ("status", "rejected"),
        ("reset", "1790000000"),
        ("representative-claim", "five_hour"),
        ("5h-utilization", "1.01"),
        ("5h-reset", "1790000000"),
    ]);
    assert_eq!(
        anthropic::classify_response(429, &rejected, &body),
        Some(AiError::Quota {
            resets_at: Some(1_790_000_000),
            message: "This request would exceed your account's rate limit.".into(),
        })
    );
    // Without a body the window names what ran out.
    assert_eq!(
        anthropic::classify_response(429, &rejected, ""),
        Some(AiError::Quota {
            resets_at: Some(1_790_000_000),
            message: "the 5-hour limit of this account is used up".into(),
        })
    );
    // Asked too often, with the window still open: an ordinary rate limit, left to the generic
    // mapping and its `retry-after`.
    let allowed = unified(&[
        ("status", "allowed_warning"),
        ("5h-utilization", "0.9"),
        ("5h-reset", "1790000000"),
    ]);
    assert_eq!(anthropic::classify_response(429, &allowed, &body), None);
    assert_eq!(
        anthropic::classify_response(429, &reqwest::header::HeaderMap::new(), &body),
        None
    );

    // The 400 about extra usage takes its reset time from the window the headers call full.
    let extra = json!({"type": "error", "error": {"type": "invalid_request_error", "message": "You're out of extra usage. Add more at claude.ai/settings/usage"}}).to_string();
    let full_week = unified(&[
        ("status", "rejected"),
        ("representative-claim", "seven_day"),
        ("7d-utilization", "1.0"),
        ("7d-reset", "1790500000"),
    ]);
    assert_eq!(
        anthropic::classify_response(400, &full_week, &extra),
        Some(AiError::Quota {
            resets_at: Some(1_790_500_000),
            message: "You're out of extra usage. Add more at claude.ai/settings/usage".into(),
        })
    );
    // Everything else is what `classify_error` says.
    assert_eq!(
        anthropic::classify_response(413, &reqwest::header::HeaderMap::new(), ""),
        Some(AiError::PayloadTooLarge)
    );
}

#[test]
fn the_priority_tier_is_fast_mode_and_only_claude_models_are_asked_for_it() {
    let client = azazel_ai::tls::client();
    let auth = Auth::ApiKey("sk-mock".to_string());
    let sent = |provider: &ProviderConfig, model_id: &str, tier: Option<Tier>| {
        let mut req = request(vec![Message::user("hi")]);
        req.tier = tier;
        let built = anthropic::build_request(&client, provider, &model(model_id), &req, &auth)
            .build()
            .unwrap();
        let body: Value = serde_json::from_slice(built.body().unwrap().as_bytes().unwrap()).unwrap();
        (body.get("speed").cloned(), header(&built, "anthropic-beta"))
    };
    let plain = provider();

    // From Opus 5.5 on, and on the other families, `speed` is a regular member.
    for id in ["claude-opus-5-5", "claude-fable-5-2", "claude-mythos-5-2"] {
        assert_eq!(
            sent(&plain, id, Some(Tier::Priority)),
            (Some(json!("fast")), None),
            "{id}"
        );
    }
    // Where fast mode is a preview it needs its beta header.
    for id in ["claude-opus-5", "claude-opus-5-20260801", "claude-opus-4-8"] {
        assert_eq!(
            sent(&plain, id, Some(Tier::Priority)),
            (Some(json!("fast")), Some("fast-mode-2026-02-01".to_string())),
            "{id}"
        );
    }
    // The header joins the ones a login already sends.
    let mut login = provider();
    login
        .headers
        .insert("anthropic-beta".to_string(), "oauth-2025-04-20".to_string());
    assert_eq!(
        sent(&login, "claude-opus-5", Some(Tier::Priority)).1.as_deref(),
        Some("oauth-2025-04-20,fast-mode-2026-02-01")
    );
    assert_eq!(
        sent(&login, "claude-opus-5", None),
        (None, Some("oauth-2025-04-20".to_string()))
    );

    // No tier, the default tier and the cheaper tier send nothing; nor does another vendor's
    // model behind a compatible endpoint.
    for tier in [None, Some(Tier::Standard), Some(Tier::Economy)] {
        assert_eq!(sent(&plain, "claude-opus-5-5", tier), (None, None), "{tier:?}");
    }
    assert_eq!(sent(&plain, MANUAL_MODEL, Some(Tier::Priority)), (None, None));
}

#[test]
fn parse_models_reads_limits_and_capabilities_and_defaults_the_rest() {
    let body = json!({
        "data": [
            {
                "type": "model", "id": "mock-large", "display_name": "Mock Large",
                "created_at": "2099-01-01T00:00:00Z", "lifecycle": "active",
                "max_input_tokens": 1_000_000, "max_tokens": 128_000,
                "capabilities": {
                    "image_input": {"supported": true},
                    "thinking": {"supported": true, "types": {"adaptive": {"supported": true}}}
                }
            },
            {
                "type": "model", "id": "mock-small", "display_name": "Mock Small",
                "lifecycle": "deprecated", "max_input_tokens": null, "max_tokens": 0,
                "capabilities": null
            },
            {
                "type": "model", "id": "mock-text", "display_name": "Mock Text", "lifecycle": "active",
                "max_input_tokens": 200_000, "max_tokens": 16_000,
                "capabilities": {"image_input": {"supported": false}, "thinking": {"supported": false}}
            },
            {"type": "model", "id": "mock-gone", "lifecycle": "retired", "max_tokens": 4096},
            {"type": "model", "display_name": "No id"}
        ],
        "first_id": "mock-large",
        "has_more": false,
        "last_id": "mock-gone"
    });
    let models = anthropic::parse_models(&provider(), &body);

    let large = ModelInfo {
        context_window: 1_000_000,
        max_output: 128_000,
        vision: true,
        reasoning: true,
        limits_unknown: false,
        ..ModelInfo::unknown("mock", "mock-large")
    };
    let text = ModelInfo {
        context_window: 200_000,
        max_output: 16_000,
        limits_unknown: false,
        ..ModelInfo::unknown("mock", "mock-text")
    };
    // Unknown limits and capabilities keep the conservative defaults; retired models are left out.
    assert_eq!(models, [large, ModelInfo::unknown("mock", "mock-small"), text]);

    let error_body = json!({"type": "error", "error": {"type": "api_error", "message": "x"}});
    assert!(anthropic::parse_models(&provider(), &error_body).is_empty());
}

/// A request as the API caches it: every block in the order tools, system, messages, each with
/// its cache mark taken off, and the positions of the blocks that carried a mark. A request reads
/// what an earlier one cached exactly when it repeats that one's blocks up to a mark.
fn cache_view(body: &Value) -> (Vec<String>, Vec<usize>) {
    let mut blocks = Vec::new();
    let mut marks = Vec::new();
    let mut add = |scope: &str, block: &Value| {
        let mut block = block.clone();
        if block.as_object_mut().unwrap().remove("cache_control").is_some() {
            marks.push(blocks.len());
        }
        blocks.push(format!("{scope}:{block}"));
    };
    for tool in body["tools"].as_array().into_iter().flatten() {
        add("tool", tool);
    }
    for part in body["system"].as_array().into_iter().flatten() {
        add("system", part);
    }
    for (n, message) in body["messages"].as_array().unwrap().iter().enumerate() {
        for block in message["content"].as_array().unwrap() {
            add(&format!("{n}:{}", message["role"]), block);
        }
    }
    (blocks, marks)
}

#[test]
fn the_tail_follows_the_cache_marks_so_a_changed_note_leaves_the_cached_prefix_alone() {
    let note = |name: &str, text: &str| SystemPart {
        text: text.to_string(),
        name: name.to_string(),
        cache_boundary: false,
    };
    let mut first = request(vec![
        Message::user("fix the bug"),
        assistant(vec![call("call_1", "read", json!({"path": "a.rs"}))]),
        Message::tool(vec![Block::tool_result("call_1", "fn main() {}", false)]),
    ]);
    first.system = vec![
        SystemPart {
            text: "rules".to_string(),
            name: "rules".to_string(),
            cache_boundary: true,
        },
        note("environment", "OS: test"),
    ];
    first.tools = vec![ToolSpec {
        name: "read".to_string(),
        description: "Read a file".to_string(),
        schema: json!({"type": "object"}),
        defer: false,
    }];
    first.tail = vec![note("now", "Date: 2026-11-13"), note("plan", "[Plan] 0/1 done")];
    let body = build(&first);

    // The notes are one block after the last tool result, and the mark stays on the result.
    let last = body["messages"][2]["content"].as_array().unwrap();
    assert_eq!(last.len(), 2);
    assert_eq!(last[0]["type"], "tool_result");
    assert_eq!(last[0]["cache_control"], cache_marker());
    assert_eq!(
        last[1],
        json!({
            "type": "text",
            "text": "<system-note>\nDate: 2026-11-13\n\n[Plan] 0/1 done\n</system-note>"
        })
    );
    assert_eq!(count_cache_markers(&body), 3);

    // The next request: the conversation went on, the mode changed and the plan moved.
    let mut second = first.clone();
    second.messages.push(assistant(vec![Block::text("Fixed.")]));
    second.messages.push(Message::user("now plan the release"));
    second.tail = vec![
        note("now", "Date: 2026-11-14"),
        note("mode", "# Plan mode\nYou are planning."),
    ];
    let (was, marked) = cache_view(&body);
    let (is, _) = cache_view(&build(&second));
    let cached = *marked.last().unwrap();
    assert_eq!(was[cached], is[cached]);
    assert_eq!(
        was[..=cached],
        is[..=cached],
        "the second request repeats all the first one cached"
    );
    // What differs is what follows the cached part: the first request's notes.
    assert_ne!(was[cached + 1], is[cached + 1]);

    // A request without a user turn at its end gets the notes as a turn of their own.
    let mut open = request(vec![Message::user("hi"), assistant(vec![Block::text("hello")])]);
    open.tail = vec![note("now", "Date: 2026-11-13")];
    let messages = build(&open)["messages"].clone();
    assert_eq!(
        messages[2],
        json!({"role": "user", "content": [{"type": "text", "text": "<system-note>\nDate: 2026-11-13\n</system-note>"}]})
    );
    // Notes without text are not sent.
    let mut empty = request(vec![Message::user("hi")]);
    empty.tail = vec![note("mode", "  ")];
    assert_eq!(build(&empty)["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        build(&empty)["messages"][0]["content"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn a_reply_the_safety_system_stopped_is_an_error_that_says_why() {
    // As the API sent it for a conversation its cyber safeguards flagged: no block, no tokens.
    let refusal = json!({
        "type": "message_delta",
        "delta": {
            "stop_reason": "refusal",
            "stop_sequence": null,
            "stop_details": {
                "type": "refusal",
                "category": "cyber",
                "explanation": "Cyber safeguards flagged this message."
            }
        },
        "usage": {"output_tokens": 0}
    });
    let events = decode(&sse(&[message_start(), refusal.clone(), message_stop()]));
    let Some(StreamEvent::Error { error, partial }) = events.last() else {
        panic!("{events:?}");
    };
    assert_eq!(
        *error,
        AiError::Refused {
            category: Some("cyber".to_string()),
            explanation: "Cyber safeguards flagged this message.".to_string(),
        }
    );
    assert_eq!(*partial, None);
    assert_eq!(
        error.to_string(),
        "the model declined to answer (cyber): Cyber safeguards flagged this message."
    );
    assert!(!error.is_retryable());

    // Without details the error still names the refusal; text already written is kept.
    let mut bare = refusal;
    bare["delta"]["stop_details"] = Value::Null;
    let mut records = vec![message_start()];
    records.extend(text_block(0, "I can"));
    records.extend([bare, message_stop()]);
    let events = decode(&sse(&records));
    let Some(StreamEvent::Error { error, partial }) = events.last() else {
        panic!("{events:?}");
    };
    assert!(
        matches!(error, AiError::Refused { category: None, .. }),
        "{error:?}"
    );
    assert_eq!(partial.as_ref().map(|m| m.text()), Some("I can".to_string()));
}

/// What the prompt cache keys on, in order: tools, system blocks, then every message block with
/// its role. Cache marks are left out, as they move with the conversation's end.
fn cache_sequence(body: &Value) -> (Vec<String>, Option<usize>) {
    let mut sequence = Vec::new();
    let mut last_mark = None;
    let mut push = |role: &str, block: &Value| {
        let mut block = block.clone();
        if block
            .as_object_mut()
            .and_then(|o| o.remove("cache_control"))
            .is_some()
        {
            last_mark = Some(sequence.len());
        }
        sequence.push(format!("{role}:{block}"));
    };
    for tool in body["tools"].as_array().into_iter().flatten() {
        push("tool", tool);
    }
    for block in body["system"].as_array().into_iter().flatten() {
        push("system", block);
    }
    for message in body["messages"].as_array().into_iter().flatten() {
        let role = message["role"].as_str().unwrap_or_default();
        for block in message["content"].as_array().into_iter().flatten() {
            push(role, block);
        }
    }
    (sequence, last_mark)
}

/// Everything but the conversation: a change here makes the provider drop the cached messages.
fn parameters(body: &Value) -> Value {
    let mut body = body.clone();
    for key in ["messages", "system", "tools"] {
        body.as_object_mut().unwrap().remove(key);
    }
    body
}

#[test]
fn consecutive_requests_keep_the_cached_prefix_byte_for_byte() {
    for (model_id, level) in [
        (ADAPTIVE_MODEL, ThinkingLevel::High),
        (MANUAL_MODEL, ThinkingLevel::Medium),
        (ADAPTIVE_MODEL, ThinkingLevel::Off),
    ] {
        let mut req = Request {
            system: vec![SystemPart {
                text: "You are a test agent.".to_string(),
                name: String::new(),
                cache_boundary: true,
            }],
            tools: vec![ToolSpec {
                name: "read".to_string(),
                description: "Reads a file".to_string(),
                schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
                defer: false,
            }],
            messages: vec![Message::user("read the files")],
            thinking: level,
            thinking_explicit: true,
            ..Request::default()
        };
        let mut previous: Option<Value> = None;
        for round in 0..6 {
            // A note that changes every request rides after the conversation, outside the cache.
            req.tail = vec![SystemPart {
                text: format!("turn {round}"),
                name: "turn-budget".to_string(),
                cache_boundary: false,
            }];
            let body = anthropic::build_body(&provider(), &model(model_id), &req);
            if let Some(before) = &previous {
                let (old, mark) = cache_sequence(before);
                let (new, _) = cache_sequence(&body);
                let end = mark.expect("the earlier request has a cache mark") + 1;
                assert_eq!(
                    new[..end],
                    old[..end],
                    "{model_id} {level:?} round {round}: the prefix up to the last cache mark changed"
                );
                assert_eq!(
                    parameters(&body),
                    parameters(before),
                    "{model_id} {level:?} round {round}"
                );
            }
            previous = Some(body);
            let id = format!("call_{round}");
            req.messages.push(assistant(vec![
                Block::Thinking {
                    text: format!("thinking {round}"),
                    signature: Some(format!("sig{round}")),
                    redacted: false,
                },
                Block::ToolCall {
                    id: id.clone(),
                    name: "read".to_string(),
                    input: json!({"path": format!("{round}.rs")}),
                    signature: None,
                },
            ]));
            req.messages.push(Message::tool(vec![Block::tool_result(
                id,
                "x".repeat(200),
                false,
            )]));
        }
    }
}

#[test]
fn the_cache_lifetime_is_read_from_the_usage_when_the_api_reports_it() {
    let lifetime = |creation: Value| {
        let mut start = message_start();
        start["message"]["usage"]["cache_creation_input_tokens"] = json!(5000);
        start["message"]["usage"]["cache_creation"] = creation;
        let events = decode(&sse(&[start, message_delta("end_turn"), message_stop()]));
        done(&events).meta.as_ref().unwrap().usage.cache_ttl_secs
    };
    assert_eq!(
        lifetime(json!({"ephemeral_5m_input_tokens": 5000, "ephemeral_1h_input_tokens": 0})),
        Some(300)
    );
    assert_eq!(
        lifetime(json!({"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 5000})),
        Some(3600)
    );
    // Nothing written: the API says nothing about how long a cache lives.
    assert_eq!(
        lifetime(json!({"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 0})),
        None
    );
    assert_eq!(lifetime(Value::Null), None);
}

#[test]
fn a_turn_of_many_parallel_calls_keeps_its_results_in_one_message_and_the_marks_in_reach() {
    let ids: Vec<String> = (0..25).map(|n| format!("call_{n}")).collect();
    let calls = |ids: &[String]| assistant(ids.iter().map(|id| call(id, "read", json!({}))).collect());
    let results = |ids: &[String]| {
        Message::tool(
            ids.iter()
                .map(|id| Block::tool_result(id.as_str(), "ok", false))
                .collect(),
        )
    };
    let mut req = request(vec![
        Message::user("go"),
        calls(&ids[..1]),
        results(&ids[..1]),
        calls(&ids),
        results(&ids),
        // A steering message that arrived while the tools ran.
        Message::user("also b.rs"),
    ]);
    req.system = vec![SystemPart {
        text: "rules".to_string(),
        name: String::new(),
        cache_boundary: true,
    }];
    let body = build(&req);
    let messages = body["messages"].as_array().unwrap();
    // The results and the steer share one user message, results first.
    assert_eq!(messages.len(), 5);
    let last = messages[4]["content"].as_array().unwrap();
    assert_eq!(last.len(), 26);
    assert!(last[..25].iter().all(|b| b["type"] == "tool_result"));
    assert_eq!(last[25]["type"], "text");
    let used: Vec<&str> = last[..25]
        .iter()
        .map(|b| b["tool_use_id"].as_str().unwrap())
        .collect();
    assert_eq!(used, ids.iter().map(String::as_str).collect::<Vec<_>>());
    // The newest message and the previous request's last one (the first round's results) are
    // marked, with one assistant message of 25 consecutive tool_use blocks between them.
    assert_eq!(marked_messages(&body), vec![2, 4]);
}

#[test]
fn thinking_blocks_keep_signatures_and_order_next_to_tool_calls() {
    let req = request(vec![
        Message::user("go"),
        assistant(vec![
            thinking("a", Some("sig-a"), false),
            thinking("", Some("RED"), true),
            call("c1", "read", json!({})),
            call("c2", "read", json!({})),
        ]),
        Message::tool(vec![
            Block::tool_result("c1", "x", false),
            Block::tool_result("c2", "y", true),
        ]),
    ]);
    let body = build(&req);
    let types: Vec<&str> = body["messages"][1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["thinking", "redacted_thinking", "tool_use", "tool_use"]);
    assert_eq!(body["messages"][1]["content"][0]["signature"], "sig-a");
    assert_eq!(body["messages"][1]["content"][1]["data"], "RED");
    assert_eq!(body["messages"][2]["content"].as_array().unwrap().len(), 2);
}
