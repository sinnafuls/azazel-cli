//! The messages of `agent.v1` and `aiserver.v1` that are sent and read, by their field numbers.

use serde_json::{Map, Value};

use super::proto::{Malformed, Message, Writer, decode_value, encode_value};
use crate::types::ToolSpec;

/// The provider name the tools are offered under.
pub(super) const TOOL_PROVIDER: &str = "azazel";

/// Token counts as the end of a turn reports them; `input` includes the cached tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TurnUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// What the server asks the client to do.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Exec {
    RequestContext,
    Tool(ToolCall),
    /// Which tool servers there are; the names asked about, or none for all of them.
    ToolServers(Vec<String>),
    /// Something this client does not do, by its field number.
    Unknown(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum ServerMessage {
    Text(String),
    Thinking(String),
    ThinkingEnd,
    Tokens(u64),
    TurnEnded(TurnUsage),
    /// A tool the server runs itself was called.
    ServedCall,
    /// All calls of the step have been made; this is how many.
    CallsListed(u64),
    /// How many tokens the conversation takes up.
    Context(u64),
    Heartbeat,
    Exec {
        id: u64,
        exec_id: String,
        exec: Exec,
    },
    GetBlob {
        id: u64,
        blob: Vec<u8>,
    },
    SetBlob {
        id: u64,
        blob: Vec<u8>,
        data: Vec<u8>,
    },
    /// A question to the user's editor, by the field number of its kind.
    Query {
        id: u64,
        kind: u32,
    },
    /// Nothing that needs an answer or shows in the reply.
    Other,
}

pub(super) fn server_message(bytes: &[u8]) -> Result<ServerMessage, Malformed> {
    let message = Message::read(bytes)?;
    if let Some(update) = message.message(1)? {
        if let Some(delta) = update.message(1)? {
            return Ok(ServerMessage::Text(delta.string(1)));
        }
        if let Some(delta) = update.message(4)? {
            return Ok(ServerMessage::Thinking(delta.string(1)));
        }
        if update.message(5)?.is_some() {
            return Ok(ServerMessage::ThinkingEnd);
        }
        if let Some(delta) = update.message(8)? {
            return Ok(ServerMessage::Tokens(delta.uint(1)));
        }
        if let Some(end) = update.message(14)? {
            return Ok(ServerMessage::TurnEnded(TurnUsage {
                input: end.uint(1),
                output: end.uint(2),
                cache_read: end.uint(3),
                cache_write: end.uint(4),
                reasoning: end.uint(5),
            }));
        }
        // A call of one of our tools is taken from its exec message only.
        if let Some(started) = update.message(2)?
            && let Some(call) = started.message(2)?
            && call.message(15)?.is_none()
        {
            return Ok(ServerMessage::ServedCall);
        }
        if let Some(listed) = update.message(27)? {
            return Ok(ServerMessage::CallsListed(listed.uint(1)));
        }
        if update.message(13)?.is_some() {
            return Ok(ServerMessage::Heartbeat);
        }
        return Ok(ServerMessage::Other);
    }
    if let Some(exec) = message.message(2)? {
        return exec_message(&exec);
    }
    if let Some(checkpoint) = message.message(3)? {
        let used = checkpoint.message(5)?.map_or(0, |details| details.uint(1));
        return Ok(match used {
            0 => ServerMessage::Other,
            used => ServerMessage::Context(used),
        });
    }
    if let Some(kv) = message.message(4)? {
        let id = kv.uint(1);
        if let Some(get) = kv.message(2)? {
            return Ok(ServerMessage::GetBlob {
                id,
                blob: get.bytes(1).to_vec(),
            });
        }
        if let Some(set) = kv.message(3)? {
            return Ok(ServerMessage::SetBlob {
                id,
                blob: set.bytes(1).to_vec(),
                data: set.bytes(2).to_vec(),
            });
        }
        return Ok(ServerMessage::Other);
    }
    if let Some(query) = message.message(7)? {
        let kind = query.numbers().find(|n| (2..=9).contains(n));
        return Ok(kind.map_or(ServerMessage::Other, |kind| ServerMessage::Query {
            id: query.uint(1),
            kind,
        }));
    }
    Ok(ServerMessage::Other)
}

fn exec_message(message: &Message<'_>) -> Result<ServerMessage, Malformed> {
    // The id, the exec id, the span and a flag stand beside the `oneof` of what is asked.
    let Some(kind) = message.numbers().find(|n| !matches!(n, 1 | 15 | 19 | 55)) else {
        return Ok(ServerMessage::Other);
    };
    let exec = match kind {
        10 => Exec::RequestContext,
        11 => match message.message(11)? {
            Some(args) => Exec::Tool(tool_call(&args)?),
            None => Exec::Unknown(kind),
        },
        36 => Exec::ToolServers(match message.message(36)? {
            Some(args) => args
                .repeated(1)
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect(),
            None => Vec::new(),
        }),
        kind => Exec::Unknown(kind),
    };
    Ok(ServerMessage::Exec {
        id: message.uint(1),
        exec_id: message.string(15),
        exec,
    })
}

fn tool_call(args: &Message<'_>) -> Result<ToolCall, Malformed> {
    let mut input = Map::new();
    for entry in args.repeated(2) {
        let entry = Message::read(entry)?;
        let bytes = entry.bytes(2);
        // An argument is a `Value`; one that is not is read as JSON text, or else as a string.
        let value = decode_value(bytes).unwrap_or_else(|_| {
            serde_json::from_slice(bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(bytes).into_owned()))
        });
        input.insert(entry.string(1), value);
    }
    let tool = args.string(5);
    Ok(ToolCall {
        id: args.string(3),
        name: if tool.is_empty() { args.string(1) } else { tool },
        input: Value::Object(input),
    })
}

/// `McpArgs` for a call of the history.
pub(super) fn tool_args(call_id: &str, name: &str, input: &Value) -> Writer {
    let mut args = Writer::new().string(1, name);
    for (key, value) in input.as_object().into_iter().flatten() {
        args = args.message(2, Writer::new().string(1, key).bytes(2, &encode_value(value)));
    }
    args.string(3, call_id).string(4, TOOL_PROVIDER).string(5, name)
}

/// `McpSuccess` holding one text.
pub(super) fn tool_success(text: &str, is_error: bool) -> Writer {
    let item = Writer::new().message(1, Writer::new().string(1, text));
    Writer::new().message(1, item).uint(2, u64::from(is_error))
}

fn tool_definition(tool: &ToolSpec) -> Writer {
    Writer::new()
        .string(1, &tool.name)
        .string(2, &tool.description)
        .bytes(3, &encode_value(&tool.schema))
        .string(4, TOOL_PROVIDER)
        .string(5, &tool.name)
}

fn exec_reply(id: u64, exec_id: &str, field: u32, result: Writer) -> Vec<u8> {
    let exec = Writer::new()
        .uint(1, id)
        .string(15, exec_id)
        .message(field, result);
    Writer::new().message(2, exec).done()
}

/// The system prompt as rules and the tools the model may call.
pub(super) fn request_context_result(id: u64, exec_id: &str, system: &[&str], tools: &[ToolSpec]) -> Vec<u8> {
    let mut context = Writer::new();
    for (index, text) in system.iter().enumerate() {
        let rule = Writer::new()
            .string(1, &format!("/azazel/system-prompt/{index}.mdc"))
            .string(2, text)
            .message(3, Writer::new().message(1, Writer::new()))
            .uint(4, 2);
        context = context.message(2, rule);
    }
    for tool in tools {
        context = context.message(7, tool_definition(tool));
    }
    let success = Writer::new().message(1, context);
    exec_reply(id, exec_id, 10, Writer::new().message(1, success))
}

/// The one server the offered tools belong to, when it is among those asked about.
pub(super) fn tool_servers_result(id: u64, exec_id: &str, asked: &[String], tools: &[ToolSpec]) -> Vec<u8> {
    let mut success = Writer::new();
    if !tools.is_empty() && (asked.is_empty() || asked.iter().any(|name| name == TOOL_PROVIDER)) {
        let mut server = Writer::new().string(1, TOOL_PROVIDER).string(2, TOOL_PROVIDER);
        for tool in tools {
            server = server.message(5, tool_definition(tool));
        }
        success = success.message(1, server);
    }
    exec_reply(id, exec_id, 36, Writer::new().message(1, success))
}

/// Fails an exec message nothing here answers, then closes it.
pub(super) fn exec_refusal(id: u64, error: &str) -> [Vec<u8>; 2] {
    let throw = Writer::new().uint(1, id).string(2, error);
    let close = Writer::new().uint(1, id);
    [
        Writer::new().message(5, Writer::new().message(2, throw)).done(),
        Writer::new().message(5, Writer::new().message(1, close)).done(),
    ]
}

pub(super) fn get_blob_result(id: u64, data: Option<&[u8]>) -> Vec<u8> {
    let result = match data {
        Some(data) => Writer::new().bytes(1, data),
        None => Writer::new(),
    };
    Writer::new()
        .message(3, Writer::new().uint(1, id).message(2, result))
        .done()
}

pub(super) fn set_blob_result(id: u64) -> Vec<u8> {
    Writer::new()
        .message(3, Writer::new().uint(1, id).message(3, Writer::new()))
        .done()
}

/// The answer to a query of kind `kind`: searches and fetches go ahead, what needs a person is
/// turned down, and `None` when there is nothing to say.
pub(super) fn query_answer(id: u64, kind: u32) -> Option<Vec<u8>> {
    const NOBODY: &str = "not available in this client; go on without it";
    let answer = match kind {
        2 | 5 | 6 | 9 => Writer::new().message(1, Writer::new()),
        3 => Writer::new().message(1, Writer::new().message(3, Writer::new().string(1, NOBODY))),
        4 => Writer::new().message(2, Writer::new().string(1, NOBODY)),
        7 => Writer::new().message(1, Writer::new().message(2, Writer::new().string(1, NOBODY))),
        _ => return None,
    };
    let response = Writer::new().uint(1, id).message(kind, answer);
    Some(Writer::new().message(6, response).done())
}

pub(super) fn heartbeat() -> Vec<u8> {
    Writer::new().message(7, Writer::new()).done()
}

pub(super) fn request_id(id: &str) -> Vec<u8> {
    Writer::new().string(1, id).done()
}

/// The envelope one client message travels in.
pub(super) fn append_request(request: &str, seqno: u64, message: &[u8]) -> Vec<u8> {
    Writer::new()
        .message(2, Writer::new().string(1, request))
        .uint(3, seqno)
        .bytes(4, message)
        .done()
}

/// `(id, display name)` of each model of a `GetUsableModelsResponse`.
pub(super) fn usable_models(bytes: &[u8]) -> Result<Vec<(String, String)>, Malformed> {
    Message::read(bytes)?
        .repeated(1)
        .map(|model| {
            let model = Message::read(model)?;
            let name = model.string(4);
            let name = if name.is_empty() { model.string(5) } else { name };
            Ok((model.string(1), name))
        })
        .collect()
}
