//! A [`Request`] as an `AgentRunRequest`. Nothing is kept between requests: the whole
//! conversation is written out each time, as blobs the server asks for by their hash.

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::messages::{TOOL_PROVIDER, tool_args, tool_success};
use super::proto::Writer;
use crate::catalog::ModelInfo;
use crate::types::{Block, Message, Request, Role};

/// The blobs a run refers to, by their SHA-256.
pub(super) type Blobs = HashMap<Vec<u8>, Vec<u8>>;

/// The server's own tool through which the model calls the tools it is offered. Earlier calls are
/// recorded as calls of it: recorded under their own names, the model looks for tools by those
/// names, does not find them and starts over.
const CALL_TOOL: &str = "CallDynamicTool";

const IMAGE_IN_RESULT: &str = "[image omitted: tool results can only be sent as text]";

/// A random (version 4) UUID.
pub(super) fn uuid() -> String {
    let mut bytes = rand::random::<[u8; 16]>();
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn store(blobs: &mut Blobs, data: Vec<u8>) -> Vec<u8> {
    let id = Sha256::digest(&data).to_vec();
    blobs.insert(id.clone(), data);
    id
}

fn result_text(content: &[Block]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } => Some(text.as_str()),
            Block::Image { .. } => Some(IMAGE_IN_RESULT),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn user_content(content: &[Block]) -> Vec<Value> {
    content
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } if !text.trim().is_empty() => Some(json!({"type": "text", "text": text})),
            Block::Image { mime, data } => Some(json!({
                "type": "image",
                "image": format!("data:{mime};base64,{data}"),
                "mediaType": mime,
            })),
            _ => None,
        })
        .collect()
}

fn user_message(message: &Message, tail: Option<&str>) -> Writer {
    let mut text = message.text();
    if let Some(tail) = tail {
        text = format!("{text}\n\n{tail}");
    }
    let mut images = Writer::new();
    let mut any = false;
    for block in &message.content {
        if let Block::Image { mime, data } = block
            && let Ok(bytes) = STANDARD.decode(data)
        {
            images = images.message(1, Writer::new().string(7, mime).bytes(8, &bytes));
            any = true;
        }
    }
    let writer = Writer::new().string(1, &text).string(2, &uuid());
    match any {
        true => writer.message(3, images),
        false => writer,
    }
}

/// The history as the JSON records the server builds its prompt from.
fn records(system: &[&str], history: &[Message]) -> Vec<Value> {
    let mut out: Vec<Value> = system
        .iter()
        .map(|text| json!({"role": "system", "content": text}))
        .collect();
    // With history in the request the server puts its own prompt in place of the system
    // records and does not build this one from the rules again.
    if !history.is_empty() && !system.is_empty() {
        let rules = format!("<rules>\n{}\n</rules>", system.join("\n\n"));
        out.push(json!({"role": "user", "content": rules}));
    }
    let mut results: HashMap<&str, (&[Block], bool)> = HashMap::new();
    for block in history.iter().flat_map(|message| &message.content) {
        if let Block::ToolResult {
            call_id,
            content,
            is_error,
        } = block
        {
            results.insert(call_id, (content, *is_error));
        }
    }
    let mut called: HashSet<&str> = HashSet::new();
    let mut written: HashSet<String> = HashSet::new();
    let result_record = |id: &str, content: &[Block], is_error: bool| {
        let mut part = json!({
            "type": "tool-result",
            "toolName": CALL_TOOL,
            "toolCallId": id,
            "result": result_text(content),
        });
        if is_error {
            part["isError"] = Value::Bool(true);
        }
        json!({"role": "tool", "id": id, "content": [part]})
    };
    for message in history {
        match message.role {
            Role::User => {
                let content = user_content(&message.content);
                if !content.is_empty() {
                    out.push(json!({"role": "user", "content": content}));
                }
            }
            Role::Assistant => {
                // One step: what was said, then the calls it ended in, then their results.
                let mut parts: Vec<Value> = Vec::new();
                let mut calls: Vec<&str> = Vec::new();
                let mut flush = |parts: &mut Vec<Value>, calls: &mut Vec<&str>| {
                    if !parts.is_empty() {
                        out.push(json!({"role": "assistant", "content": std::mem::take(parts)}));
                    }
                    for id in calls.drain(..) {
                        if let Some((content, is_error)) = results.get(id) {
                            out.push(result_record(id, content, *is_error));
                            written.insert(id.to_string());
                        }
                    }
                };
                for block in &message.content {
                    match block {
                        Block::Text { text } if !text.is_empty() => {
                            if !calls.is_empty() {
                                flush(&mut parts, &mut calls);
                            }
                            parts.push(json!({"type": "text", "text": text}));
                        }
                        Block::ToolCall { id, name, input, .. } => {
                            called.insert(id);
                            calls.push(id);
                            parts.push(json!({
                                "type": "tool-call",
                                "toolCallId": id,
                                "toolName": CALL_TOOL,
                                "args": {"namespace": TOOL_PROVIDER, "toolName": name, "arguments": input},
                            }));
                        }
                        _ => {}
                    }
                }
                flush(&mut parts, &mut calls);
            }
            Role::Tool => {
                for block in &message.content {
                    let Block::ToolResult {
                        call_id,
                        content,
                        is_error,
                    } = block
                    else {
                        continue;
                    };
                    if written.contains(call_id.as_str()) {
                        continue;
                    }
                    out.push(match called.contains(call_id.as_str()) {
                        true => result_record(call_id, content, *is_error),
                        // A result whose call is not there (a compacted history) as plain text.
                        false => {
                            let kind = if *is_error { "Tool Error" } else { "Tool Result" };
                            let text = format!("[{kind}]\n{}", result_text(content));
                            json!({"role": "assistant", "content": [{"type": "text", "text": text}]})
                        }
                    });
                }
            }
        }
    }
    out
}

/// One blob per earlier user message, with what was done about it.
fn turns(history: &[Message], blobs: &mut Blobs) -> Vec<Vec<u8>> {
    let results: HashMap<&str, (&[Block], bool)> = history
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            Block::ToolResult {
                call_id,
                content,
                is_error,
            } => Some((call_id.as_str(), (content.as_slice(), *is_error))),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    let mut rest = history.iter().skip_while(|m| m.role != Role::User).peekable();
    while let Some(user) = rest.next() {
        let user = store(blobs, user_message(user, None).done());
        let mut turn = Writer::new().bytes(1, &user);
        while let Some(message) = rest.next_if(|m| m.role != Role::User) {
            if message.role != Role::Assistant {
                continue;
            }
            for block in &message.content {
                let step = match block {
                    Block::Text { text } if !text.is_empty() => {
                        Writer::new().message(1, Writer::new().string(1, text))
                    }
                    Block::ToolCall { id, name, input, .. } => {
                        let mut call = Writer::new().message(1, tool_args(id, name, input));
                        if let Some((content, is_error)) = results.get(id.as_str()) {
                            let success = tool_success(&result_text(content), *is_error);
                            call = call.message(2, Writer::new().message(1, success));
                        }
                        Writer::new().message(2, Writer::new().message(15, call).string(57, id))
                    }
                    _ => continue,
                };
                turn = turn.bytes(2, &store(blobs, step.done()));
            }
        }
        let turn = Writer::new().message(1, turn);
        out.push(store(blobs, turn.done()));
    }
    out
}

/// The `AgentClientMessage` that starts a run of `req`, which has been prepared for `model`, and
/// the blobs it names.
pub(super) fn run_request(model: &ModelInfo, req: &Request) -> (Vec<u8>, Blobs) {
    let mut blobs = Blobs::new();
    let system: Vec<&str> = req.system.iter().map(|part| part.text.as_str()).collect();
    let tail = req.tail_text();
    // A request that ends in what the user said starts that turn; any other goes on with one.
    let (history, active) = match req.messages.split_last() {
        Some((last, before)) if last.role == Role::User => (before, Some(last)),
        _ => (req.messages.as_slice(), None),
    };
    let mut records = records(&system, history);
    if active.is_none()
        && let Some(tail) = &tail
    {
        // With what the user said last: as a message of its own after the tool results, the model
        // takes it for a new request and answers it.
        let note = json!({"type": "text", "text": tail});
        let said = records.iter_mut().rev().filter(|record| record["role"] == "user");
        match said.filter_map(|record| record["content"].as_array_mut()).next() {
            Some(content) => content.push(note),
            None => records.push(json!({"role": "user", "content": [note]})),
        }
    }
    let mut state = Writer::new();
    for record in records {
        state = state.bytes(1, &store(&mut blobs, record.to_string().into_bytes()));
    }
    for turn in turns(history, &mut blobs) {
        state = state.bytes(8, &turn);
    }
    let action = match active {
        Some(message) => {
            let user = user_message(message, tail.as_deref());
            Writer::new().message(1, Writer::new().message(1, user))
        }
        None => Writer::new().message(2, Writer::new()),
    };
    let name = model.name.as_deref().unwrap_or(&model.id);
    let details = Writer::new()
        .string(1, &model.id)
        .string(3, &model.id)
        .string(4, name);
    let run = Writer::new()
        .message(1, state)
        .message(2, action)
        .message(3, details)
        .message(9, Writer::new().string(1, &model.id))
        .string(5, &uuid());
    (Writer::new().message(1, run).done(), blobs)
}
