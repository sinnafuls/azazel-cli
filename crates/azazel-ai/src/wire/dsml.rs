//! Tool calls a DeepSeek model wrote into its reply text, in its DSML markup. Some OpenAI-compatible
//! servers run these models without a tool-call parser, so the call arrives as ordinary content.
//!
//! Running a call the model only quoted is the risk, so markup counts only when it is the end of a
//! reply, outside a fenced code block, and names offered tools. Anything else stays text.

use crate::types::ToolSpec;

/// How every DSML opening tag starts (the bars are U+FF5C).
const MARKER: &str = "<｜DSML｜";
const END_OF_SENTENCE: &str = "<｜end▁of▁sentence｜>";

/// Held text this short is checked on every delta, so that prose which merely mentions a tag goes
/// back to streaming. Longer text waits for the end of the reply: checking it again on each delta
/// of a large argument would cost quadratic time.
const EARLY_CHECK_BYTES: usize = 512;

/// A call read from the markup: the tool's name and its arguments as JSON text.
pub(super) type Call = (String, String);

/// Splits the reply text of one response into what can be shown and what may be a tool call.
pub(super) struct Dsml {
    deepseek: bool,
    tools: Vec<String>,
    /// The reply holds a structured call, or markup that turned out not to be a call.
    off: bool,
    /// Text not shown yet: the possible start of a marker, or everything from a marker on.
    held: String,
    capturing: bool,
    /// Text shown so far, which decides whether a marker is inside a code fence.
    shown: String,
}

impl Dsml {
    pub(super) fn new(model: &str) -> Self {
        Dsml {
            deepseek: model.to_ascii_lowercase().contains("deepseek"),
            tools: Vec::new(),
            off: false,
            held: String::new(),
            capturing: false,
            shown: String::new(),
        }
    }

    pub(super) fn offer(&mut self, tools: &[ToolSpec]) {
        self.tools = tools.iter().map(|tool| tool.name.clone()).collect();
    }

    /// Takes a piece of reply text and returns what can be shown now.
    pub(super) fn push(&mut self, delta: &str) -> String {
        if !self.deepseek || self.tools.is_empty() || self.off {
            return delta.to_string();
        }
        self.held.push_str(delta);
        let start = self.shown.len();
        while !self.capturing
            && let Some(at) = self.held.find(MARKER)
        {
            self.shown.extend(self.held.drain(..at));
            if in_fence(&self.shown) {
                self.shown.extend(self.held.drain(..MARKER.len()));
            } else {
                self.capturing = true;
            }
        }
        if !self.capturing {
            let keep = (1..MARKER.len())
                .rev()
                .find(|&len| MARKER.is_char_boundary(len) && self.held.ends_with(&MARKER[..len]))
                .unwrap_or(0);
            self.shown.extend(self.held.drain(..self.held.len() - keep));
        }
        // Blank lines before a call would otherwise be left as a text block of their own.
        if start == 0 && self.shown.trim().is_empty() {
            self.held.insert_str(0, &self.shown);
            self.shown.clear();
        }
        let mut out = self.shown[start..].to_string();
        if self.capturing && self.held.len() <= EARLY_CHECK_BYTES && parse(&self.held) == Err(Bad::Wrong) {
            out.push_str(&self.stop());
        }
        out
    }

    /// Gives up on calls for this response and returns the text still held.
    pub(super) fn stop(&mut self) -> String {
        self.off = true;
        self.capturing = false;
        std::mem::take(&mut self.held)
    }

    /// The reply is complete: the calls it ends in, or the held text when there are none.
    pub(super) fn finish(&mut self) -> (String, Vec<Call>) {
        if self.capturing
            && let Ok(calls) = parse(&self.held)
            && calls.iter().all(|(name, _)| self.tools.contains(name))
        {
            self.stop();
            return (String::new(), calls);
        }
        (self.stop(), Vec::new())
    }
}

/// Whether text following `before` would be inside a fenced code block.
fn in_fence(before: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in before.split('\n') {
        let line = line.trim_start_matches([' ', '\t', '>']);
        let Some(mark @ ('`' | '~')) = line.chars().next() else {
            continue;
        };
        let rest = line.trim_start_matches(mark);
        let length = line.len() - rest.len();
        match open {
            // Three backticks with another backtick after them on the line are inline code.
            None if length >= 3 && !(mark == '`' && rest.contains('`')) => open = Some((mark, length)),
            Some((opened, needed)) if mark == opened && length >= needed && rest.trim().is_empty() => {
                open = None;
            }
            _ => {}
        }
    }
    open.is_some()
}

/// Why text is not a sequence of calls.
#[derive(Debug, PartialEq, Eq)]
enum Bad {
    /// More text could still complete it.
    Short,
    Wrong,
}

struct Cursor<'a>(&'a str);

impl<'a> Cursor<'a> {
    fn space(&mut self) {
        self.0 = self.0.trim_start();
    }

    fn eat(&mut self, literal: &str) -> Result<(), Bad> {
        match self.0.strip_prefix(literal) {
            Some(rest) => {
                self.0 = rest;
                Ok(())
            }
            None if literal.starts_with(self.0) => Err(Bad::Short),
            None => Err(Bad::Wrong),
        }
    }

    /// The start of an opening or closing tag, with or without the space before its name.
    fn tag(&mut self, closing: bool) -> Result<(), Bad> {
        if closing {
            self.eat("</｜DSML｜")?;
        } else {
            self.eat(MARKER)?;
        }
        self.0 = self.0.strip_prefix(' ').unwrap_or(self.0);
        Ok(())
    }

    /// An attribute value up to its closing quote.
    fn quoted(&mut self) -> Result<&'a str, Bad> {
        let (value, rest) = self.0.split_once('"').ok_or(Bad::Short)?;
        self.0 = rest;
        Ok(value)
    }
}

/// Reads `text` as calls and nothing else: `invoke` elements, inside one outer element of any name
/// or bare, then perhaps the end-of-sentence token.
fn parse(text: &str) -> Result<Vec<Call>, Bad> {
    let mut at = Cursor(text);
    at.space();
    at.tag(false)?;
    let wrapper = match at.eat("invoke ") {
        Ok(()) => None,
        Err(Bad::Short) => return Err(Bad::Short),
        Err(Bad::Wrong) => {
            let end =
                at.0.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .ok_or(Bad::Short)?;
            let (name, rest) = at.0.split_at(end);
            at.0 = rest;
            at.eat(">")?;
            at.space();
            at.tag(false)?;
            at.eat("invoke ")?;
            Some(name)
        }
    };
    let mut calls = Vec::new();
    loop {
        calls.push(invoke(&mut at)?);
        at.space();
        match wrapper {
            Some(name) if at.0.starts_with("</") => {
                at.tag(true)?;
                at.eat(name)?;
                at.eat(">")?;
                break;
            }
            None if at.0.is_empty() || END_OF_SENTENCE.starts_with(at.0) => break,
            None if at.0.starts_with(END_OF_SENTENCE) => break,
            _ => {
                at.tag(false)?;
                at.eat("invoke ")?;
            }
        }
    }
    at.space();
    if !at.0.is_empty() {
        at.eat(END_OF_SENTENCE)?;
        at.space();
        if !at.0.is_empty() {
            return Err(Bad::Wrong);
        }
    }
    Ok(calls)
}

/// The rest of an `invoke` element, from its `name` attribute on.
fn invoke(at: &mut Cursor<'_>) -> Result<Call, Bad> {
    at.eat("name=\"")?;
    let name = at.quoted()?;
    at.eat(">")?;
    let mut members = Vec::new();
    loop {
        at.space();
        if at.0.starts_with("</") {
            at.tag(true)?;
            at.eat("invoke>")?;
            break;
        }
        at.tag(false)?;
        at.eat("parameter name=\"")?;
        let parameter = at.quoted()?;
        at.eat(" string=\"")?;
        let literal = match at.quoted()? {
            "true" => true,
            "false" => false,
            _ => return Err(Bad::Wrong),
        };
        at.eat(">")?;
        let (start, end) = ["</｜DSML｜ parameter>", "</｜DSML｜parameter>"]
            .iter()
            .filter_map(|close| at.0.find(close).map(|start| (start, start + close.len())))
            .min()
            .ok_or(Bad::Short)?;
        let value = &at.0[..start];
        at.0 = &at.0[end..];
        // A JSON value goes in as written: one that is not JSON makes the arguments invalid, which
        // the agent answers as it does for a structured call.
        let value = if literal {
            serde_json::Value::from(value).to_string()
        } else {
            value.to_string()
        };
        members.push(format!("{}:{value}", serde_json::Value::from(parameter)));
    }
    Ok((name.to_string(), format!("{{{}}}", members.join(","))))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::wire::{decode_sse, openai_chat};
    use crate::{
        Block, INVALID_JSON_KEY, Message, ModelInfo, ProviderConfig, StopReason, StreamEvent, ToolSpec,
        WireApi,
    };

    const MODEL: &str = "deepseek-v4.1-flash-1214";

    const DOCUMENTED: &str = r#"<｜DSML｜ calls>
<｜DSML｜ invoke name="function_name">
<｜DSML｜ parameter name="param" string="true">string_value</｜DSML｜ parameter>
<｜DSML｜ parameter name="count" string="false">5</｜DSML｜ parameter>
</｜DSML｜ invoke>
</｜DSML｜ calls><｜end▁of▁sentence｜>"#;

    /// No outer element, one line, two calls.
    const BARE: &str = concat!(
        r#"<｜DSML｜ invoke name="read"><｜DSML｜ parameter name="path" string="true">a.rs</｜DSML｜ parameter></｜DSML｜ invoke>"#,
        r#"<｜DSML｜invoke name="read"><｜DSML｜parameter name="path" string="true">b.rs</｜DSML｜parameter></｜DSML｜invoke>"#,
    );

    fn events(model: &str, deltas: &[Value]) -> Vec<StreamEvent> {
        let provider = ProviderConfig::new("mock", WireApi::OpenAiChat, "http://localhost:9/v1");
        let mut decoder = openai_chat::decoder(&provider, &ModelInfo::unknown("mock", model));
        let tools: Vec<ToolSpec> = ["function_name", "read"]
            .into_iter()
            .map(|name| ToolSpec {
                name: name.into(),
                description: String::new(),
                schema: json!({"type": "object"}),
                defer: false,
            })
            .collect();
        decoder.offer_tools(&tools);
        let mut body = String::new();
        for delta in deltas {
            let chunk = json!({"choices": [{"index": 0, "delta": delta}]});
            body.push_str(&format!("data: {chunk}\n\n"));
        }
        body.push_str("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n");
        decode_sse(body.as_bytes(), &mut *decoder)
    }

    fn reply(model: &str, pieces: &[&str]) -> Vec<StreamEvent> {
        let deltas: Vec<Value> = pieces.iter().map(|piece| json!({"content": piece})).collect();
        events(model, &deltas)
    }

    fn done(events: &[StreamEvent]) -> &Message {
        match events.last() {
            Some(StreamEvent::Done { message }) => message,
            other => panic!("expected a terminal Done, got {other:?}"),
        }
    }

    fn streamed(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::TextDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect()
    }

    fn calls(message: &Message) -> Vec<(String, Value)> {
        message
            .tool_calls()
            .map(|(_, name, input)| (name.to_string(), input.clone()))
            .collect()
    }

    fn assert_stays_text(model: &str, text: &str) {
        let events = reply(model, &[text]);
        let message = done(&events);
        assert_eq!(message.content, vec![Block::text(text)], "{text}");
        assert_eq!(streamed(&events), text);
        assert_eq!(message.meta.as_ref().unwrap().stop, StopReason::Stop);
    }

    #[test]
    fn the_documented_markup_is_a_tool_call() {
        let events = reply(MODEL, &[DOCUMENTED]);
        let message = done(&events);
        let input = json!({"param": "string_value", "count": 5});
        assert_eq!(calls(message), [("function_name".to_string(), input.clone())]);
        assert_eq!(message.content.len(), 1);
        assert_eq!(message.meta.as_ref().unwrap().stop, StopReason::ToolUse);
        assert_eq!(streamed(&events), "");

        let (id, ..) = message.tool_calls().next().unwrap();
        assert!(id.starts_with("call_"), "{id}");
        assert!(matches!(
            &events[1..],
            [
                StreamEvent::ToolCallStart { index: 0, name, .. },
                StreamEvent::ToolCallDelta { index: 0, delta },
                StreamEvent::BlockEnd { index: 0, .. },
                StreamEvent::Done { .. },
            ] if name == "function_name" && serde_json::from_str::<Value>(delta).unwrap() == input
        ));
    }

    #[test]
    fn two_bare_calls_on_one_line_get_their_own_ids() {
        let events = reply(MODEL, &[BARE]);
        let message = done(&events);
        assert_eq!(
            calls(message),
            [
                ("read".to_string(), json!({"path": "a.rs"})),
                ("read".to_string(), json!({"path": "b.rs"})),
            ]
        );
        let ids: Vec<&str> = message.tool_calls().map(|(id, ..)| id).collect();
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn markup_split_anywhere_is_the_same_call_and_only_the_text_before_it_shows() {
        let before = "Reading a < b.\n";
        let text = format!("{before}{DOCUMENTED}");
        let check = |pieces: &[&str]| {
            let events = reply(MODEL, pieces);
            let message = done(&events);
            assert_eq!(streamed(&events), before, "{pieces:?}");
            assert_eq!(message.content.len(), 2, "{pieces:?}");
            assert_eq!(message.content[0], Block::text(before), "{pieces:?}");
            assert_eq!(calls(message).len(), 1, "{pieces:?}");
        };
        let boundaries: Vec<usize> = (1..text.len()).filter(|&at| text.is_char_boundary(at)).collect();
        for &at in &boundaries {
            check(&[&text[..at], &text[at..]]);
        }
        let chars: Vec<String> = text.chars().map(String::from).collect();
        check(&chars.iter().map(String::as_str).collect::<Vec<_>>());
    }

    #[test]
    fn blank_lines_before_a_call_leave_no_text_block() {
        let events = reply(MODEL, &["\n\n", BARE]);
        assert_eq!(done(&events).content.len(), 2);
        assert_eq!(calls(done(&events)).len(), 2);
        assert_eq!(streamed(&events), "");
    }

    #[test]
    fn any_outer_element_name_is_accepted() {
        for name in ["function_calls", "tool_calls"] {
            let text = format!("<｜DSML｜{name}>{BARE}</｜DSML｜{name}>");
            assert_eq!(calls(done(&reply(MODEL, &[&text]))).len(), 2, "{name}");
        }
    }

    #[test]
    fn a_quoted_call_stays_text() {
        assert_stays_text(MODEL, &format!("The format:\n```\n{DOCUMENTED}\n```\n"));
        // Cut off inside the fence, so nothing follows the markup.
        assert_stays_text(MODEL, &format!("The format:\n```xml\n{DOCUMENTED}"));
        assert_stays_text(MODEL, &format!("{BARE}\nis what such a call looks like."));
        // A real call after a closed fence still runs.
        let text = format!("```\n{BARE}\n```\n{DOCUMENTED}");
        assert_eq!(calls(done(&reply(MODEL, &[&text]))).len(), 1);
    }

    #[test]
    fn prose_that_mentions_a_tag_goes_on_streaming() {
        let pieces = ["The `<｜DSML｜ calls>", "` tag ", "opens a list."];
        let events = reply(MODEL, &pieces);
        let deltas = events
            .iter()
            .filter(|event| matches!(event, StreamEvent::TextDelta { .. }))
            .count();
        assert_eq!(deltas, 3);
        assert_eq!(streamed(&events), pieces.concat());
    }

    #[test]
    fn a_tool_that_was_not_offered_stays_text() {
        assert_stays_text(MODEL, &BARE.replace("\"read\"", "\"delete\""));
        // One unknown name keeps the whole reply as text.
        assert_stays_text(MODEL, &BARE.replacen("\"read\"", "\"delete\"", 1));
    }

    #[test]
    fn only_deepseek_models_write_calls_as_text() {
        assert_stays_text("gpt-5-mini", DOCUMENTED);
        assert_eq!(calls(done(&reply("vendor/DeepSeek-V4", &[DOCUMENTED]))).len(), 1);
    }

    #[test]
    fn cut_off_or_malformed_markup_is_passed_through() {
        for (end, _) in DOCUMENTED.char_indices().skip(1) {
            let cut = &DOCUMENTED[..end];
            // With the closing tags all there, only the end-of-sentence token is missing.
            if !cut.contains("</｜DSML｜ calls>") {
                assert_stays_text(MODEL, cut);
            }
        }
        assert_stays_text(MODEL, &DOCUMENTED.replace("string=\"false\"", "string=\"no\""));
        assert_stays_text(MODEL, &DOCUMENTED.replace("</｜DSML｜ calls>", ""));
    }

    #[test]
    fn a_reply_cut_at_the_output_limit_runs_nothing() {
        let provider = ProviderConfig::new("mock", WireApi::OpenAiChat, "http://localhost:9/v1");
        let mut decoder = openai_chat::decoder(&provider, &ModelInfo::unknown("mock", MODEL));
        decoder.offer_tools(&[ToolSpec {
            name: "read".into(),
            description: String::new(),
            schema: json!({}),
            defer: false,
        }]);
        let chunk = json!({"choices": [{"delta": {"content": BARE}, "finish_reason": "length"}]});
        let events = decode_sse(
            format!(
                "data: {chunk}

"
            )
            .as_bytes(),
            &mut *decoder,
        );
        let message = done(&events);
        assert_eq!(message.content, vec![Block::text(BARE)]);
        assert_eq!(message.meta.as_ref().unwrap().stop, StopReason::Length);
    }

    #[test]
    fn a_value_that_is_not_json_is_reported_like_bad_structured_arguments() {
        let text = DOCUMENTED.replace(">5<", ">five<");
        let events = reply(MODEL, &[&text]);
        let (_, input) = calls(done(&events)).remove(0);
        assert_eq!(
            input,
            json!({INVALID_JSON_KEY: r#"{"param":"string_value","count":five}"#})
        );
    }

    #[test]
    fn a_reply_with_a_structured_call_keeps_the_markup_as_text() {
        let structured = json!({"tool_calls": [{
            "index": 0, "id": "call_a", "function": {"name": "read", "arguments": "{}"},
        }]});
        let markup = json!({"content": BARE});
        for deltas in [[markup.clone(), structured.clone()], [structured, markup]] {
            let events = events(MODEL, &deltas);
            let message = done(&events);
            assert_eq!(calls(message), [("read".to_string(), json!({}))]);
            assert_eq!(message.text(), BARE);
            assert_eq!(streamed(&events), BARE);
        }
    }

    #[test]
    fn markup_held_when_the_stream_breaks_is_kept_as_text() {
        let provider = ProviderConfig::new("mock", WireApi::OpenAiChat, "http://localhost:9/v1");
        let mut decoder = openai_chat::decoder(&provider, &ModelInfo::unknown("mock", MODEL));
        decoder.offer_tools(&[ToolSpec {
            name: "read".into(),
            description: String::new(),
            schema: json!({}),
            defer: false,
        }]);
        let chunk = json!({"choices": [{"delta": {"content": BARE}}]});
        let events = decode_sse(format!("data: {chunk}\n\n").as_bytes(), &mut *decoder);
        let Some(StreamEvent::Error {
            partial: Some(partial),
            ..
        }) = events.last()
        else {
            panic!("expected an error with a partial message, got {events:?}");
        };
        assert_eq!(partial.content, vec![Block::text(BARE)]);
    }
}
