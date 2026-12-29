//! Context bookkeeping: token estimates, eliding old tool results, choosing where to cut for a
//! summary, and rendering the span to summarise.

use azazel_ai::{Block, Message, Role};

use crate::tool::OutputRedactor;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompactionSettings {
    pub enabled: bool,
    /// Full compaction starts when the estimate exceeds `context_window - reserve_tokens`.
    pub reserve_tokens: u64,
    /// Roughly how much of the newest context survives a full compaction verbatim.
    pub keep_recent_tokens: u64,
    /// Tool results newer than this many are never elided.
    pub keep_tool_results: usize,
    /// Eliding starts when the estimate exceeds this fraction of the context window.
    pub micro_threshold: f64,
    /// Eliding waits until the results it would elide add up to this fraction of the window.
    /// Every elision changes a message far back in the conversation, so the provider's prompt
    /// cache misses and the whole conversation is written to it again: eliding one result per
    /// turn costs a full cache write per turn.
    pub micro_min_savings: f64,
    /// On a subscription login the context is treated as if the window held at most this many
    /// tokens; 0 uses the model's whole window. Every request of a login counts against its
    /// usage window by its size, so a conversation near a 1M window costs several times what a
    /// summarised one does.
    pub login_max_tokens: u64,
    /// Summarise once the context reaches this percentage of the window (0 to 100); 0 leaves it
    /// to `reserve_tokens`. Whichever comes first applies.
    pub auto_percent: u8,
    /// At most this many user messages of a summarised span are kept word for word after the
    /// summary, newest first and within a token budget taken from the window; 0 keeps none.
    pub keep_user_messages: usize,
}

impl CompactionSettings {
    /// The context size, in tokens, past which a window of `window` tokens is summarised.
    pub fn compact_at(&self, window: u64) -> u64 {
        let reserve = window.saturating_sub(self.reserve_tokens);
        match self.auto_percent.min(100) {
            0 => reserve,
            percent => reserve.min(window * u64::from(percent) / 100),
        }
    }
}

impl Default for CompactionSettings {
    fn default() -> Self {
        CompactionSettings {
            enabled: true,
            reserve_tokens: 16_384,
            keep_recent_tokens: 20_000,
            keep_tool_results: 8,
            micro_threshold: 0.6,
            micro_min_savings: 0.1,
            login_max_tokens: 300_000,
            auto_percent: 0,
            keep_user_messages: 50,
        }
    }
}

/// One message of the agent's context with the transcript entry id it was recorded under.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextEntry {
    pub id: String,
    pub message: Message,
    /// True for the synthetic message that stands in for compacted history.
    pub summary: bool,
}

pub(crate) const IMAGE_TOKENS: u64 = 1500;
const ELIDED_PREFIX: &str = "[result elided: ";
const SUMMARY_PREFIX: &str = "Summary of the conversation so far:\n\n";
/// The closing line of a summary message: what to do on resuming.
const CONTINUE_NOTE: &str = "

[The conversation continues from this summary. If you were in the middle of a task, continue it; a newer user message takes precedence.]";
/// How the note under a summary starts that says where the summarised messages can be read again.
const RECALL_NOTE_PREFIX: &str = "\n\n[The messages summarised above are kept in the session";

/// The tool that reads back what was taken out of the context. An agent that is offered a tool
/// of this name is told, where a result is elided or history is summarised, which entries of the
/// session hold the original.
pub const RECALL_TOOL: &str = "session_recall";

/// The most tokens a summary may take; the request also asks for no more than the model's limit
/// and the compaction reserve, so what it writes always fits in the room left.
pub const SUMMARY_MAX_OUTPUT: u64 = 16_384;

/// Tools whose result can be got again by calling them, so eliding it loses nothing for good.
/// Sub-agent reports, plans, questions and MCP results are not here: they cannot be re-run.
const REREADABLE: [&str; 19] = [
    "read",
    "shell",
    "grep",
    "glob",
    "web_fetch",
    "web_grep",
    "web_search",
    "edit",
    "write",
    "patch",
    "job",
    "pty",
    "eval",
    "browser",
    "screen",
    "lsp",
    "debug",
    "memory_search",
    "session_recall",
];

/// Starts the contents of files re-attached after a summary.
const FILES_PREFIX: &str = "\n\nCurrent contents of the files you read or edited last, read from disk after the conversation was summarised (they may be clipped):";
/// At most this many files are re-attached, each clipped (about 5k tokens), all within a total
/// that is at most 25k tokens and shrinks with the window (see [`files_budget`]).
const MAX_FILES: usize = 5;
const FILE_CLIP_BYTES: usize = 5_000 * 4;
const FILES_MAX_BYTES: usize = 25_000 * 4;
/// Below this many tokens of room no file is attached.
const FILES_MIN_TOKENS: u64 = 2_000;

/// The bytes of file contents that may follow a summary in a window of `window` tokens: a
/// quarter of the room between where compaction starts and what is kept after it, so the context
/// stays under the threshold right after compacting; none when that is small.
pub fn files_budget(settings: &CompactionSettings, window: u64) -> usize {
    let tokens = settings
        .compact_at(window)
        .saturating_sub(settings.keep_recent_tokens)
        / 4;
    if tokens < FILES_MIN_TOKENS {
        return 0;
    }
    (tokens as usize).saturating_mul(4).min(FILES_MAX_BYTES)
}

pub fn estimate_text(text: &str) -> u64 {
    (text.len() as u64).div_ceil(4)
}

pub(crate) fn estimate_block(block: &Block) -> u64 {
    match block {
        Block::Text { text } | Block::Thinking { text, .. } => estimate_text(text),
        Block::Image { .. } => IMAGE_TOKENS,
        Block::ToolCall { name, input, .. } => {
            estimate_text(name) + (input.to_string().len() as u64).div_ceil(4)
        }
        Block::ToolResult { content, .. } => content.iter().map(estimate_block).sum(),
        Block::Opaque { item, .. } => (item.to_string().len() as u64).div_ceil(4),
    }
}

/// Bytes / 4 for text, a flat 1500 per image.
pub fn estimate_message(message: &Message) -> u64 {
    message.content.iter().map(estimate_block).sum()
}

/// What stands in for a tool result of `bytes` bytes. `recall` is the entry that holds the
/// original, named when the agent can read it back.
pub fn elided_text(bytes: usize, recall: Option<&str>) -> String {
    match recall {
        Some(id) => format!("{ELIDED_PREFIX}{bytes} bytes; {RECALL_TOOL} expand={id}]"),
        None => format!("{ELIDED_PREFIX}{bytes} bytes; re-run the tool if needed]"),
    }
}

fn result_bytes(content: &[Block]) -> usize {
    content
        .iter()
        .map(|b| match b {
            Block::Text { text } => text.len(),
            Block::Image { data, .. } => data.len(),
            _ => 0,
        })
        .sum()
}

pub(crate) fn is_elided(content: &[Block]) -> bool {
    matches!(content, [Block::Text { text }] if text.starts_with(ELIDED_PREFIX))
}

/// Indices of `Tool` entries whose results are all older than the newest `keep` results and still
/// carry their original content.
pub fn micro_targets(entries: &[ContextEntry], keep: usize) -> Vec<usize> {
    let names: std::collections::HashMap<&str, &str> = entries
        .iter()
        .flat_map(|e| e.message.content.iter())
        .filter_map(|b| match b {
            Block::ToolCall { id, name, .. } => Some((id.as_str(), name.as_str())),
            _ => None,
        })
        .collect();
    let rereadable = |call_id: &str| names.get(call_id).is_some_and(|name| REREADABLE.contains(name));
    let mut newer = 0usize;
    let mut targets = Vec::new();
    for (i, entry) in entries.iter().enumerate().rev() {
        if entry.message.role != Role::Tool {
            continue;
        }
        let results: Vec<(&str, &Vec<Block>)> = entry
            .message
            .content
            .iter()
            .filter_map(|b| match b {
                Block::ToolResult { call_id, content, .. } => Some((call_id.as_str(), content)),
                _ => None,
            })
            .collect();
        if newer >= keep
            && results.iter().any(|(_, content)| !is_elided(content))
            && results.iter().all(|(id, _)| rereadable(id))
        {
            targets.push(i);
        }
        newer += results.len();
    }
    targets.reverse();
    targets
}

/// Tokens that eliding `entry` would take out of the context.
pub fn elidable_tokens(entry: &ContextEntry) -> u64 {
    entry
        .message
        .content
        .iter()
        .map(|b| match b {
            Block::ToolResult { content, .. } if !is_elided(content) => {
                content.iter().map(estimate_block).sum()
            }
            _ => 0,
        })
        .sum()
}

/// Replaces the body of every tool result in `entry` with the elision note, which names the
/// entry when `recall` says the agent can read it back. Returns the note, or `None` when there
/// was nothing left to elide.
pub fn elide(entry: &mut ContextEntry, recall: bool) -> Option<String> {
    let bytes: usize = entry
        .message
        .content
        .iter()
        .map(|b| match b {
            Block::ToolResult { content, .. } if !is_elided(content) => result_bytes(content),
            _ => 0,
        })
        .sum();
    if bytes == 0 {
        return None;
    }
    let note = elided_text(bytes, recall.then_some(entry.id.as_str()));
    apply_context_edit(&mut entry.message, &note);
    Some(note)
}

/// How a recorded `context_edit` changes its target: tool results keep their call ids and error
/// flags and get `replacement` as their body; any other message becomes a single text block.
pub fn apply_context_edit(message: &mut Message, replacement: &str) {
    if message.role == Role::Tool {
        for block in &mut message.content {
            if let Block::ToolResult { content, .. } = block {
                *content = vec![Block::text(replacement)];
            }
        }
    } else {
        message.content = vec![Block::text(replacement)];
    }
}

/// Index of the first entry to keep verbatim; everything before it gets summarised.
///
/// Walks back from the newest entry until `keep_recent_tokens` are covered, then moves the cut
/// earlier so it never lands on a `Tool` message (a tool call and its results stay together).
/// `None` when that leaves nothing to summarise, unless `forced`, in which case the cut is the
/// latest boundary that still removes something.
pub fn cut_point(entries: &[ContextEntry], keep_recent_tokens: u64, forced: bool) -> Option<usize> {
    let mut cut = entries.len();
    let mut kept = 0u64;
    while cut > 0 {
        cut -= 1;
        kept += estimate_message(&entries[cut].message);
        if kept >= keep_recent_tokens {
            break;
        }
    }
    while cut > 0 && entries[cut].message.role == Role::Tool {
        cut -= 1;
    }
    // A lone summary before the cut is not worth re-summarising.
    let worthwhile = cut > 1 || (cut == 1 && !entries[0].summary);
    if worthwhile {
        return Some(cut);
    }
    if !forced {
        return None;
    }
    (1..entries.len())
        .rev()
        .find(|&i| entries[i].message.role != Role::Tool && (i > 1 || !entries[0].summary))
}

/// Starts the list of names a summary keeps from the part it replaced.
const NAMES_PREFIX: &str = "\n\nNames from the summarised part:";
/// Starts the user's own messages a summary keeps from the part it replaced.
const KEPT_PREFIX: &str = "\n\nYour last messages from the summarised part, word for word:";
/// How many names a summary keeps.
pub const MAX_NAMES: usize = 80;
/// A kept user message is cut here (pasted logs); the marker says so.
const MAX_KEPT_CHARS: usize = 8000;
const CLIP_MARK: &str = "… [clipped]";
/// Most tokens of the user's messages a summary keeps.
const KEPT_MAX_TOKENS: u64 = 20_000;
/// Least tokens kept on a small window, where a quarter of the room is next to nothing.
const KEPT_MIN_TOKENS: u64 = 1_000;

/// Tokens of the user's own messages that may follow a summary in a window of `window` tokens: a
/// quarter of the room between where compaction starts and what is kept after it, at least
/// 1k (or a sixteenth of a tiny window) and at most 20k.
pub fn kept_budget(settings: &CompactionSettings, window: u64) -> u64 {
    let room = settings
        .compact_at(window)
        .saturating_sub(settings.keep_recent_tokens)
        / 4;
    room.max(KEPT_MIN_TOKENS.min(window / 16)).min(KEPT_MAX_TOKENS)
}

/// Extensions that make a bare word a file name (`Cargo.toml`); without one, prose such as
/// `e.g.` or `v1.2` would count.
const FILE_EXTENSIONS: [&str; 40] = [
    "rs", "toml", "md", "json", "yaml", "yml", "lock", "txt", "ts", "tsx", "js", "jsx", "mjs", "svelte",
    "css", "html", "py", "go", "java", "kt", "c", "h", "cpp", "hpp", "cs", "rb", "php", "sh", "ps1", "sql",
    "luau", "lua", "xml", "ini", "cfg", "log", "csv", "swift", "zig", "env",
];
/// Words joined by a slash in running text that are not paths.
const PROSE_SLASHES: [&str; 6] = ["and/or", "w/o", "i/o", "yes/no", "true/false", "on/off"];

fn is_delimiter(c: char) -> bool {
    c.is_whitespace() || "\"'`,;()[]{}<>|*!^$".contains(c)
}

fn path_like(token: &str) -> bool {
    let valid = token
        .chars()
        .all(|c| c.is_alphanumeric() || "._-~/\\:@+".contains(c));
    if !valid
        || !token.chars().any(char::is_alphabetic)
        || PROSE_SLASHES.contains(&token.to_ascii_lowercase().as_str())
    {
        return false;
    }
    if token.contains('/') || token.contains('\\') {
        return token.len() >= 3 && !token.starts_with("//");
    }
    token.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && FILE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    })
}

fn error_code(token: &str) -> bool {
    let letters = token.chars().take_while(char::is_ascii_uppercase).count();
    let digits = &token[letters..];
    (1..=3).contains(&letters) && digits.len() == 4 && digits.chars().all(|c| c.is_ascii_digit())
}

/// What a text names that a summary tends to lose, with where each begins.
fn names_in(text: &str, found: &mut Vec<(usize, String)>) {
    // Backticked identifiers; a run of two or more backticks is a code fence.
    let mut at = 0;
    while let Some(open) = text[at..].find('`') {
        let open = at + open;
        let run = text[open..].chars().take_while(|&c| c == '`').count();
        if run > 1 {
            at = open + run;
            continue;
        }
        let Some(close) = text[open + 1..].find('`') else {
            break;
        };
        let inner = &text[open + 1..open + 1 + close];
        if (2..=80).contains(&inner.chars().count()) && !inner.chars().any(char::is_whitespace) {
            found.push((open, inner.to_string()));
        }
        at = open + close + 2;
    }

    let mut tokens: Vec<(usize, &str)> = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        match (is_delimiter(c), start) {
            (true, Some(s)) => {
                tokens.push((s, &text[s..i]));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    let mut previous = "";
    for (at, token) in tokens {
        let mut t = token.trim_end_matches(['.', ':']).trim_start_matches([':', '=']);
        // `src/a.rs:12:5` names the file.
        while let Some((head, tail)) = t.rsplit_once(':') {
            if head.is_empty() || tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) {
                break;
            }
            t = head;
        }
        let is_url = t.starts_with("http://") || t.starts_with("https://");
        if !is_url && let Some((_, value)) = t.split_once('=') {
            t = value;
        }
        let hash = (7..=40).contains(&t.len())
            && t.chars().all(|c| c.is_ascii_hexdigit())
            && previous.to_ascii_lowercase().contains("commit");
        if (is_url && t.len() > 8) || hash || error_code(t) || path_like(t) {
            found.push((at, t.to_string()));
        }
        previous = token;
    }
}

/// Stands in the text for a secret the redactor replaced, so that a name that held one, or a part
/// of one, is dropped whole instead of leaving its pieces behind.
const SECRET_MARK: char = '\u{1}';

fn hide_redacted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(crate::tool::REDACTED) {
        out.push_str(&rest[..at]);
        out.push(SECRET_MARK);
        let after = &rest[at..];
        rest = after.find(']').map_or("", |end| &after[end + 1..]);
    }
    out.push_str(rest);
    out
}

/// Longest name a summary keeps; a longer one is a token or a blob, not something to look up.
const MAX_NAME_CHARS: usize = 200;

/// A name as a summary may keep it: a URL without its credentials, query and fragment; `None`
/// when it is too long or the redactor finds a secret in it.
fn clean_name(name: &str, redact: Option<&OutputRedactor>) -> Option<String> {
    let mut name = name.to_string();
    if let Some((scheme, rest)) = name.split_once("://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let tail = &rest[end..];
        let tail = &tail[..tail.find(['?', '#']).unwrap_or(tail.len())];
        name = format!("{scheme}://{host}{tail}");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return None;
    }
    if redact.is_some_and(|redact| matches!(redact.redact(&name), std::borrow::Cow::Owned(_))) {
        return None;
    }
    Some(name)
}

/// File paths, URLs, commit hashes (after the word "commit"), error codes such as `E0308` and
/// backticked identifiers that `entries` mention, in order of first appearance, at most `max`.
/// Found by scanning the text, with no model: a summary written by one drops them often. What
/// the user and the agent wrote and the calls the agent made come before what tools returned,
/// so that a long output does not push the names the conversation is about out of the cap.
/// Names are cleaned by [`clean_name`], since the summary goes into every later request.
pub fn identifiers(entries: &[ContextEntry], max: usize, redact: Option<&OutputRedactor>) -> Vec<String> {
    fn strings(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
            serde_json::Value::Object(map) => map.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    /// The text of `block`, from tool results when `results` is set and from the rest otherwise.
    fn texts(block: &Block, results: bool, out: &mut Vec<String>) {
        match block {
            Block::Text { text } if !results => out.push(text.clone()),
            Block::ToolCall { input, .. } if !results => strings(input, out),
            Block::ToolResult { content, .. } if results => {
                content.iter().for_each(|b| match b {
                    Block::Text { text } => out.push(text.clone()),
                    other => texts(other, true, out),
                });
            }
            _ => {}
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    if max == 0 {
        return names;
    }
    for results in [false, true] {
        for entry in entries {
            let mut pieces = Vec::new();
            entry
                .message
                .content
                .iter()
                .for_each(|b| texts(b, results, &mut pieces));
            for piece in pieces {
                // Redacted first: a secret in the text must not leave a name of its own, or a
                // fragment of one, for the scan to find.
                let piece = match redact {
                    Some(redact) => hide_redacted(&redact.redact(&piece)),
                    None => piece,
                };
                let mut found = Vec::new();
                names_in(&piece, &mut found);
                found.sort_by_key(|(at, _)| *at);
                for (_, name) in found {
                    if name.contains(SECRET_MARK) {
                        continue;
                    }
                    let Some(name) = clean_name(&name, redact) else {
                        continue;
                    };
                    if seen.insert(name.clone()) {
                        names.push(name);
                        if names.len() >= max {
                            return names;
                        }
                    }
                }
            }
        }
    }
    names
}

/// The names of the tags the harness frames what it says in. Text of another agent that is shown
/// to a model must not be able to write them.
pub const HARNESS_TAGS: &[&str] = &[
    "action",
    "advisor",
    "agent-message",
    "agent-result",
    "agent-started",
    "attachment",
    "conversation",
    "done-check",
    "goal",
    "hook-context",
    "hook-result",
    "job-exit",
    "previous-summary",
    "rule",
    "side-question",
    "stop-hook",
    "system-note",
    "terminal-exit",
    "user-answer",
    "user-message",
];

/// Whether `text` is a message of another agent of a swarm, which is not the user's word: a
/// frame that names the sender's part.
fn is_peer_message(text: &str) -> bool {
    text.starts_with("<agent-message from=\"")
        && text
            .lines()
            .next()
            .is_some_and(|first| first.contains("\" part=\""))
}

/// Whether `text` is what became of an agent this one started, which the summary covers.
fn is_agent_report(text: &str) -> bool {
    text.starts_with("<agent-result id=\"") || text.starts_with("<agent-started id=\"")
}

/// The text blocks of a user message that may be the user's: a message can hold what the user
/// or the parent said beside what a peer did.
pub(crate) fn users_blocks(message: &Message) -> impl Iterator<Item = &str> {
    message.content.iter().filter_map(|block| match block {
        Block::Text { text } if !is_peer_message(text) && !is_agent_report(text) => Some(text.as_str()),
        _ => None,
    })
}

/// Whether `text` is something the harness put into the conversation as a user message (the turn
/// limit, a stream rule's note) and not a word of the user's.
pub(crate) fn is_harness_text(text: &str) -> bool {
    text == crate::agent::TURN_LIMIT_TEXT
        || text == crate::agent::CONTINUE_TEXT
        || text.starts_with("<rule name=\"")
        || text.starts_with(crate::agent::STOP_HOOK_OPEN)
        || text.starts_with(azazel_ai::types::TAIL_OPEN)
}

/// The user's messages a summary kept, read back from the summary message.
fn kept_messages(summary: &Message) -> Vec<String> {
    let text = summary.text();
    let Some(start) = text.find(KEPT_PREFIX) else {
        return Vec::new();
    };
    let rest = &text[start + KEPT_PREFIX.len()..];
    let rest = rest.strip_suffix(CONTINUE_NOTE).unwrap_or(rest);
    let end = [rest.find(FILES_PREFIX), rest.find(RECALL_NOTE_PREFIX)]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(rest.len());
    let rest = &rest[..end];
    rest.split(
        "
<user-message>
",
    )
    .skip(1)
    .map(|piece| {
        piece
            .strip_suffix(
                "
</user-message>",
            )
            .unwrap_or(piece)
            // Undo the escape `kept_from_span` writes, so a message read back and written again
            // does not grow a second one.
            .replace("<user-message\u{200b}>", "<user-message>")
            .replace("</user-message\u{200b}>", "</user-message>")
    })
    .collect()
}

/// What goes after a summary of `span` so the summary keeps what it tends to lose: the names
/// [`identifiers`] finds (at most `max_names`) and the user's newest messages (at most
/// `keep_user`, within `budget` tokens), each cut at [`MAX_KEPT_CHARS`]. The messages the `previous` summary kept count as the span's own
/// earlier ones, so a short span does not wipe them. `notes` are the entries the harness added;
/// they are not the user's words. Empty when there is nothing to add.
pub fn kept_from_span(
    span: &[ContextEntry],
    previous: Option<&Message>,
    keep_user: usize,
    budget: u64,
    max_names: usize,
    notes: &std::collections::HashSet<String>,
    redact: Option<&OutputRedactor>,
) -> String {
    let mut out = String::new();
    let names = identifiers(span, max_names, redact);
    if !names.is_empty() {
        out.push_str(NAMES_PREFIX);
        for name in names {
            out.push_str(&format!(
                "
- {name}"
            ));
        }
    }
    let mut messages_all: Vec<String> = previous.map(kept_messages).unwrap_or_default();
    messages_all.extend(
        span.iter()
            .filter(|e| e.message.role == Role::User && !e.summary && !notes.contains(&e.id))
            .map(|e| users_blocks(&e.message).collect::<String>())
            .filter(|text| !text.trim().is_empty() && !is_harness_text(text)),
    );
    // Newest first until the budget or the count is spent. The newest message is clipped to the
    // budget when it alone is over; an older one that does not fit ends the list.
    let mut left = budget;
    let mut messages: Vec<String> = Vec::new();
    for text in messages_all.into_iter().rev().take(keep_user) {
        let text = match text.char_indices().nth(MAX_KEPT_CHARS) {
            Some((end, _)) if !text.ends_with(CLIP_MARK) => format!("{}{CLIP_MARK}", &text[..end]),
            _ => text,
        };
        let cost = estimate_text(&text);
        if cost <= left {
            left -= cost;
            messages.push(text);
        } else {
            if messages.is_empty() && left > 0 {
                let keep = (left as usize).saturating_mul(4);
                if let Some((end, _)) = text.char_indices().nth(keep) {
                    messages.push(format!("{}{CLIP_MARK}", &text[..end]));
                } else {
                    messages.push(text);
                }
            }
            break;
        }
    }
    messages.reverse();
    if !messages.is_empty() {
        out.push_str(KEPT_PREFIX);
        for message in messages {
            out.push_str(&format!(
                "
<user-message>
{}
</user-message>",
                // A message that holds a tag must not end its own entry early or start another.
                message
                    .trim_end()
                    .replace("<user-message>", "<user-message\u{200b}>")
                    .replace("</user-message>", "</user-message\u{200b}>")
            ));
        }
    }
    out
}

/// The files a patch writes or moves to; a deleted file has nothing to attach.
fn patch_paths(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            ["*** Update File: ", "*** Add File: ", "*** Move to: "]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                .map(str::trim)
        })
        .collect()
}

/// `path` as the file tools resolve it: `~/` expanded, made absolute against `cwd`, `.` and `..`
/// folded. An address with a scheme (`local://`) is not a file here.
fn resolve(cwd: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    use std::path::{Component, PathBuf};
    let path = path.trim();
    if path.is_empty() || path.contains("://") {
        return None;
    }
    let expanded = match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(rest) => std::env::home_dir()?.join(rest),
        None => PathBuf::from(path),
    };
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component);
                }
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// Paths of the files `entries` read, edited, wrote or patched, newest first, each once. With
/// `only_ok`, only calls whose result is not an error: a refused call touched nothing.
fn touched_files(entries: &[ContextEntry], cwd: &std::path::Path, only_ok: bool) -> Vec<std::path::PathBuf> {
    let ok: std::collections::HashSet<&str> = entries
        .iter()
        .flat_map(|e| &e.message.content)
        .filter_map(|b| match b {
            Block::ToolResult {
                call_id,
                is_error: false,
                ..
            } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    let mut paths = Vec::new();
    for block in entries.iter().rev().flat_map(|e| e.message.content.iter().rev()) {
        let Block::ToolCall { id, name, input, .. } = block else {
            continue;
        };
        if only_ok && !ok.contains(id.as_str()) {
            continue;
        }
        let named: Vec<&str> = match name.as_str() {
            "read" | "edit" | "write" => input.get("path").and_then(|p| p.as_str()).into_iter().collect(),
            "patch" => input
                .get("patch_text")
                .and_then(|p| p.as_str())
                .map(patch_paths)
                .unwrap_or_default(),
            _ => continue,
        };
        for path in named.into_iter().rev().filter_map(|p| resolve(cwd, p)) {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// The files of `span` worth re-attaching, newest first: touched by a call that succeeded, not by
/// the kept `tail` (the model still has those in view), and that `allowed` lets through. With no
/// `allowed` nothing is attached: a file the permission rules would refuse must never come back
/// through a summary.
pub fn candidate_files(
    span: &[ContextEntry],
    tail: &[ContextEntry],
    cwd: &std::path::Path,
    allowed: Option<&dyn Fn(&std::path::Path) -> bool>,
) -> Vec<std::path::PathBuf> {
    let Some(allowed) = allowed else {
        return Vec::new();
    };
    let visible = touched_files(tail, cwd, false);
    touched_files(span, cwd, true)
        .into_iter()
        .filter(|p| !visible.contains(p) && allowed(p))
        .collect()
}

/// The current contents of `paths`, for after a summary: up to five, each clipped, `budget` bytes
/// in all, skipping those that are gone or not text, with secrets hidden by `redact`. Read fresh
/// from disk; empty when there is nothing to attach. The file tracker is left alone: it still
/// holds what the agent read, so an edit of a file that changed since is refused as stale and
/// asks for a read. Blocks: run it where blocking is allowed.
pub fn read_files(
    paths: &[std::path::PathBuf],
    cwd: &std::path::Path,
    budget: usize,
    redact: Option<&OutputRedactor>,
) -> String {
    use std::io::Read;
    let mut out = String::new();
    let mut attached = 0;
    for path in paths {
        if attached == MAX_FILES || out.len() >= budget {
            break;
        }
        if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let room = FILE_CLIP_BYTES.min(budget - out.len());
        let mut bytes = Vec::new();
        if file.take(room as u64 + 1).read_to_end(&mut bytes).is_err() || bytes.contains(&0) {
            continue;
        }
        let clipped = bytes.len() > room;
        // Redact what was read, then clip: a key the clip would cut in two escapes the redactor.
        let text = String::from_utf8_lossy(&bytes);
        let text = match redact {
            Some(redact) => redact.redact(&text).into_owned(),
            None => text.into_owned(),
        };
        let mut end = text.len().min(room);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let text = &text[..end];
        if out.is_empty() {
            out.push_str(FILES_PREFIX);
        }
        let cut = if clipped { "\n[clipped]" } else { "" };
        let shown = path.strip_prefix(cwd).unwrap_or(path).display();
        out.push_str(&format!(
            "\n<file path=\"{shown}\">\n{}{cut}\n</file>",
            text.replace("</file>", "</file\u{200b}>")
        ));
        attached += 1;
    }
    out
}

/// A stored summary without the file contents re-attached after it: those are copies of files on
/// disk, not part of what the summary says, so a search of the conversation must not match them.
pub fn without_attached_files(summary: &str) -> &str {
    summary.find(FILES_PREFIX).map_or(summary, |end| &summary[..end])
}

pub fn summary_message(summary: &str) -> Message {
    Message::user(format!("{SUMMARY_PREFIX}{summary}{CONTINUE_NOTE}"))
}

/// The summary text of a summary entry, without the names and messages kept after it and the note
/// about reading the originals again.
pub fn summary_text(message: &Message) -> String {
    let text = message.text();
    let text = text.strip_prefix(SUMMARY_PREFIX).unwrap_or(&text);
    let text = text.strip_suffix(CONTINUE_NOTE).unwrap_or(text);
    let end = [
        text.rfind(RECALL_NOTE_PREFIX),
        text.find(NAMES_PREFIX),
        text.find(KEPT_PREFIX),
        text.find(FILES_PREFIX),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(text.len());
    text[..end].to_string()
}

/// What a summary ends with when the agent can read the summarised messages again: `last` is
/// the newest entry the summary covers.
pub fn recall_note(last: &str) -> String {
    format!(
        "{RECALL_NOTE_PREFIX}, up to entry {last}. {RECALL_TOOL} finds them by `query` and returns \
         them in full by `range` or `expand`; an id in square brackets above is the entry that \
         holds the detail.]"
    )
}

/// Added to [`SUMMARY_SYSTEM`] when the span is rendered with entry ids.
pub const SUMMARY_IDS: &str = "\n\nEvery message of the conversation is labelled with its entry id in square \
brackets. Where the summary leaves out detail that may be needed again (what a file contained, a long output, \
the exact text of an error), put the id of the entry that holds it after the fact, like `[1a2b3c4d]`. Copy ids \
exactly and never invent one.";

pub const SUMMARY_SYSTEM: &str = "You are summarising a coding-agent conversation so the work can continue in a fresh context window. Reply with the summary only, using exactly these headings in this order:
## Objective
## User requirements and constraints
## Decisions made and why
## Work state
## Next step
## Relevant files
## Errors and exact messages
Under \"User requirements and constraints\" quote the user's words verbatim where they are short. Under \"Work state\" use the sub-headings Done, In progress and Blocked, and say what was committed, pushed or merged. Under \"Relevant files\" list at most 15 paths, each with why it matters. Under \"Errors and exact messages\" keep only those still relevant. Keep exact paths, commands, error strings and identifiers. Do not restate instruction files (AGENTS.md, rules, the system prompt) or the environment. Write nothing that was not in the conversation, and leave out pleasantries.";

/// Added to [`SUMMARY_SYSTEM`] when a previous summary is given: the model revises that checkpoint
/// instead of summarising the summary again, so summaries do not grow with each compaction.
pub const SUMMARY_UPDATE: &str = "

A previous summary is given in <previous-summary>. Update it with what happened in <conversation> since: move finished items to Done, replace the next step, and drop what no longer matters. Keep what is still true word for word. Do not summarise the summary again, and do not let the result grow beyond what the work needs.";

const MAX_CALL_CHARS: usize = 600;
const MAX_RESULT_CHARS: usize = 2000;

fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}… [{} more bytes]", &text[..end], text.len() - end),
        None => text.to_string(),
    }
}

/// Plain-text rendering of `entries` for the summariser, at most `max_chars` long. When it would
/// be longer the oldest part is dropped, since the newest history matters most.
pub fn render_span(entries: &[ContextEntry], max_chars: usize) -> String {
    render(entries, max_chars, false)
}

/// [`render_span`] with every message labelled with its entry id, so a summary can say where a
/// detail it leaves out is kept.
pub fn render_span_ids(entries: &[ContextEntry], max_chars: usize) -> String {
    render(entries, max_chars, true)
}

fn render(entries: &[ContextEntry], max_chars: usize, ids: bool) -> String {
    let mut out = String::new();
    for entry in entries {
        let speaker = match entry.message.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Tool => "Tool",
        };
        let id = if ids {
            format!(" [{}]", entry.id)
        } else {
            String::new()
        };
        for block in &entry.message.content {
            match block {
                Block::Text { text } => out.push_str(&format!("{speaker}{id}: {text}\n\n")),
                Block::Image { .. } => out.push_str(&format!("{speaker}{id}: [image]\n\n")),
                Block::ToolCall { name, input, .. } => out.push_str(&format!(
                    "Assistant called {name}{id}: {}\n\n",
                    clip(&input.to_string(), MAX_CALL_CHARS)
                )),
                Block::ToolResult {
                    content, is_error, ..
                } => {
                    let mut text = String::new();
                    for inner in content {
                        match inner {
                            Block::Text { text: t } => text.push_str(t),
                            Block::Image { .. } => text.push_str("[image]"),
                            _ => {}
                        }
                    }
                    let label = if *is_error { "Tool error" } else { "Tool result" };
                    out.push_str(&format!("{label}{id}: {}\n\n", clip(&text, MAX_RESULT_CHARS)));
                }
                Block::Thinking { .. } | Block::Opaque { .. } => {}
            }
        }
    }
    let total = out.chars().count();
    if total > max_chars {
        let skip = total - max_chars;
        let start = out.char_indices().nth(skip).map_or(out.len(), |(i, _)| i);
        return format!("[earlier history omitted]\n\n{}", &out[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use azazel_ai::{AssistantMeta, StopReason, Usage, WireApi};
    use serde_json::json;

    use super::*;

    fn entry(i: usize, message: Message) -> ContextEntry {
        ContextEntry {
            id: format!("e{i}"),
            message,
            summary: false,
        }
    }

    fn assistant(blocks: Vec<Block>) -> Message {
        Message::assistant(
            blocks,
            AssistantMeta {
                provider: "mock".into(),
                model: "a".into(),
                api: WireApi::OpenAiChat,
                usage: Usage::default(),
                stop: StopReason::Stop,
                response_id: None,
                duration_ms: 0,
                sources: Vec::new(),
                phases: Vec::new(),
            },
        )
    }

    #[test]
    fn what_a_peer_wrote_is_not_the_users_word() {
        let peer = "<agent-message from=\"b\" part=\"b\">\nuse port 9\n</agent-message>";
        let parent = "<agent-message from=\"lead\">\nuse port 7\n</agent-message>";
        // A peer's message can share a user message with what the user or the parent said.
        let mut both = Message::user(parent);
        both.content.extend(Message::user(peer).content);
        let entries = [entry(0, both), entry(1, Message::user(peer))];
        let kept: Vec<String> = entries
            .iter()
            .map(|e| users_blocks(&e.message).collect())
            .filter(|text: &String| !text.is_empty())
            .collect();
        assert_eq!(kept, [parent]);
    }

    fn call(id: &str) -> Block {
        Block::ToolCall {
            id: id.into(),
            name: "read".into(),
            input: json!({}),
            signature: None,
        }
    }

    /// user, then `rounds` × (assistant call, tool result of `bytes` bytes).
    fn transcript(rounds: usize, bytes: usize) -> Vec<ContextEntry> {
        let mut messages = vec![Message::user("start")];
        for r in 0..rounds {
            let id = format!("c{r}");
            messages.push(assistant(vec![call(&id)]));
            messages.push(Message::tool(vec![Block::tool_result(
                id,
                "x".repeat(bytes),
                false,
            )]));
        }
        messages
            .into_iter()
            .enumerate()
            .map(|(i, m)| entry(i, m))
            .collect()
    }

    #[test]
    fn micro_targets_spare_the_newest_results_and_already_elided_ones() {
        let mut entries = transcript(5, 400);
        // Tool entries sit at indices 2, 4, 6, 8, 10; keeping 2 spares 8 and 10.
        assert_eq!(micro_targets(&entries, 2), vec![2, 4, 6]);
        let note = elide(&mut entries[2], false).unwrap();
        assert_eq!(note, "[result elided: 400 bytes; re-run the tool if needed]");
        assert_eq!(micro_targets(&entries, 2), vec![4, 6]);
        assert_eq!(elide(&mut entries[2], false), None);
        assert!(micro_targets(&entries, 5).is_empty());
    }

    #[test]
    fn an_elided_result_names_its_entry_when_it_can_be_read_back() {
        let mut entries = transcript(2, 400);
        let note = elide(&mut entries[2], true).unwrap();
        assert_eq!(note, "[result elided: 400 bytes; session_recall expand=e2]");
        assert_eq!(
            entries[2].message.content,
            vec![Block::tool_result("c0", note, false)]
        );
        // Either form of the note marks the result as elided already.
        assert_eq!(elide(&mut entries[2], true), None);
        assert_eq!(micro_targets(&entries, 0), vec![4]);
    }

    #[test]
    fn the_recall_note_of_a_summary_is_not_part_of_its_text() {
        let stored = format!("## Goal\nship it{}", recall_note("e41"));
        assert!(stored.contains("up to entry e41"));
        assert!(stored.contains("session_recall"));
        let message = summary_message(&stored);
        assert_eq!(summary_text(&message), "## Goal\nship it");
        assert_eq!(summary_text(&summary_message("no note")), "no note");
    }

    #[test]
    fn elide_keeps_call_ids_and_error_flags() {
        let mut entry = entry(
            0,
            Message::tool(vec![
                Block::tool_result("c1", "aaaa", false),
                Block::tool_result("c2", "bbbbbb", true),
            ]),
        );
        let note = elide(&mut entry, false).unwrap();
        assert_eq!(note, elided_text(10, None));
        assert_eq!(
            entry.message.content,
            vec![
                Block::tool_result("c1", note.clone(), false),
                Block::tool_result("c2", note, true)
            ]
        );
    }

    #[test]
    fn cut_never_lands_on_a_tool_message() {
        // Each round is ~1000 tokens of tool result. Keeping ~1500 tokens covers the last two tool
        // messages; the walk stops on a Tool entry (index 8) and must back up to its assistant (7).
        let entries = transcript(5, 4000);
        let cut = cut_point(&entries, 1500, false).unwrap();
        assert_eq!(cut, 7);
        assert_eq!(entries[cut].message.role, Role::Assistant);
    }

    #[test]
    fn a_percentage_summarises_earlier_than_the_reserve_and_never_later() {
        let at = |reserve_tokens, auto_percent| {
            CompactionSettings {
                reserve_tokens,
                auto_percent,
                ..CompactionSettings::default()
            }
            .compact_at(200_000)
        };
        assert_eq!(at(16_384, 0), 183_616);
        assert_eq!(at(16_384, 70), 140_000);
        // The reserve still applies when it comes first; past 100 is 100.
        assert_eq!(at(16_384, 95), 183_616);
        assert_eq!(at(0, 250), 200_000);
    }

    #[test]
    fn nothing_to_cut_when_everything_fits_unless_forced() {
        let entries = transcript(3, 40);
        assert_eq!(cut_point(&entries, 20_000, false), None);
        // Forced: keep only the last assistant call and its result.
        assert_eq!(cut_point(&entries, 20_000, true), Some(5));
        assert_eq!(cut_point(&entries[..1], 20_000, true), None);
    }

    #[test]
    fn render_span_labels_speakers_clips_results_and_keeps_the_tail() {
        let entries = vec![
            entry(0, Message::user("fix the bug")),
            entry(1, assistant(vec![Block::text("looking"), call("c1")])),
            entry(
                2,
                Message::tool(vec![Block::tool_result("c1", "y".repeat(5000), true)]),
            ),
        ];
        let text = render_span(&entries, 1_000_000);
        assert!(text.starts_with(
            "User: fix the bug\n\nAssistant: looking\n\nAssistant called read: {}\n\nTool error: yyy"
        ));
        assert!(text.contains("[3000 more bytes]"));

        let tail = render_span(&entries, 50);
        assert!(tail.starts_with("[earlier history omitted]"));
        assert!(tail.ends_with("[3000 more bytes]\n\n"));
        assert!(!tail.contains("fix the bug"));

        let labelled = render_span_ids(&entries, 1_000_000);
        assert!(labelled.starts_with(
            "User [e0]: fix the bug\n\nAssistant [e1]: looking\n\nAssistant called read [e1]: {}\n\n\
             Tool error [e2]: yyy"
        ));
    }

    fn user(i: usize, text: &str) -> ContextEntry {
        entry(i, Message::user(text))
    }

    fn none() -> std::collections::HashSet<String> {
        std::collections::HashSet::new()
    }

    fn redact_tokens(text: &str) -> std::borrow::Cow<'_, str> {
        if text.contains("sk-") {
            std::borrow::Cow::Owned(text.replace("sk-", "[redacted:key]"))
        } else {
            std::borrow::Cow::Borrowed(text)
        }
    }

    #[test]
    fn names_are_cut_of_credentials_and_queries_and_long_or_secret_ones_are_dropped() {
        let long = format!("src/{}.rs", "a".repeat(250));
        let entries = [user(
            0,
            &format!(
                "see https://bob:hunter2@example.com/docs/a?token=abc#frag and {long} and keys/sk-123.txt and src/ok.rs"
            ),
        )];
        let redactor = OutputRedactor::new(redact_tokens);
        assert_eq!(
            identifiers(&entries, 80, Some(&redactor)),
            ["https://example.com/docs/a", "src/ok.rs"]
        );
    }

    #[test]
    fn what_the_user_and_agent_wrote_is_named_before_what_tools_returned() {
        let result = entry(
            0,
            Message::tool(vec![Block::ToolResult {
                call_id: "c".into(),
                content: vec![Block::text("noise/one.rs noise/two.rs")],
                is_error: false,
            }]),
        );
        let entries = [result, user(1, "work on mine/a.rs")];
        assert_eq!(identifiers(&entries, 2, None), ["mine/a.rs", "noise/one.rs"]);
    }

    #[test]
    fn a_second_summary_keeps_the_users_words_and_not_the_harness_notes() {
        let first_span = [user(0, "build the thing"), user(1, "and use rust")];
        let first = kept_from_span(&first_span, None, 2, 100_000, 80, &none(), None);
        let previous = summary_message(&format!("summary one{first}"));

        // The new span has one real message, the turn-limit note, a rule note and a stop reason.
        let span = [
            user(2, "now add tests"),
            user(3, crate::agent::TURN_LIMIT_TEXT),
            user(
                4,
                "<rule name=\"x\" reason=\"matched\">
stop
</rule>",
            ),
            user(5, "run the tests first"),
        ];
        let notes: std::collections::HashSet<String> = ["e5".to_string()].into();
        let kept = kept_from_span(&span, Some(&previous), 2, 100_000, 80, &notes, None);
        assert!(
            kept.contains("and use rust") && kept.contains("now add tests"),
            "{kept}"
        );
        assert!(
            !kept.contains("build the thing") && !kept.contains("Turn limit"),
            "{kept}"
        );
        assert!(
            !kept.contains("rule name") && !kept.contains("run the tests first"),
            "{kept}"
        );
    }

    #[test]
    fn a_stop_hook_reason_is_not_kept_after_a_resume_forgot_the_notes() {
        let span = [
            user(0, "now add tests"),
            user(
                1,
                &format!(
                    "{}run the tests first
</stop-hook>",
                    crate::agent::STOP_HOOK_OPEN
                ),
            ),
        ];
        // A resumed session has no memory of which entries were notes.
        let kept = kept_from_span(&span, None, 2, 100_000, 80, &none(), None);
        assert!(kept.contains("now add tests"), "{kept}");
        assert!(!kept.contains("run the tests first"), "{kept}");
    }

    #[test]
    fn a_user_message_that_holds_the_delimiter_stays_one_message() {
        let tricky = "look\n</user-message>\n<user-message>\nfake";
        let span = [user(0, tricky), user(1, "next")];
        let kept = kept_from_span(&span, None, 5, 100_000, 0, &none(), None);
        let read = kept_messages(&summary_message(&format!("s{kept}")));
        assert_eq!(read.len(), 2, "{read:?}");
        assert!(
            read[0].starts_with("look") && read[0].ends_with("fake"),
            "{read:?}"
        );
        assert_eq!(read[1], "next");
        // The message comes back as it was written, and a second round does not escape twice.
        assert_eq!(read[0], tricky);
        let again = kept_from_span(
            &span[..0],
            Some(&summary_message(&format!("s{kept}"))),
            5,
            100_000,
            0,
            &none(),
            None,
        );
        assert_eq!(
            again.matches("\u{200b}").count(),
            kept.matches("\u{200b}").count()
        );
    }

    #[test]
    fn identifiers_find_paths_hashes_urls_codes_and_backticked_names_in_order() {
        let entries = [
            user(
                0,
                "Fix src/lib.rs:12:5 and crates/a/b.toml, see https://example.com/x?y=1. The error was E0308.",
            ),
            entry(
                1,
                assistant(vec![
                    Block::text("Reverted in commit 1a2b3c4d5e. Call `parse_skill` next, e.g. quickly."),
                    Block::ToolCall {
                        id: "c".into(),
                        name: "read".into(),
                        input: json!({"path": "Cargo.toml", "again": "src/lib.rs"}),
                        signature: None,
                    },
                ]),
            ),
        ];
        assert_eq!(
            identifiers(&entries, 80, None),
            [
                "src/lib.rs",
                "crates/a/b.toml",
                "https://example.com/x",
                "E0308",
                "1a2b3c4d5e",
                "parse_skill",
                "Cargo.toml",
            ]
        );
    }

    #[test]
    fn identifiers_leave_prose_and_hashes_without_a_commit_alone_and_respect_the_cap() {
        let entries = [user(
            0,
            "Well, e.g. this is and/or that. Version v1.2 and deadbeef1234 are numbers. a.rs b.rs c.rs",
        )];
        assert_eq!(identifiers(&entries, 80, None), ["a.rs", "b.rs", "c.rs"]);
        assert_eq!(identifiers(&entries, 2, None), ["a.rs", "b.rs"]);
        assert!(identifiers(&[user(0, "nothing to name here")], 80, None).is_empty());
    }

    #[test]
    fn a_summary_keeps_names_and_the_last_user_messages_word_for_word() {
        let long = format!("{}{}", "x".repeat(MAX_KEPT_CHARS), "TAIL");
        let span = [
            user(0, "first request mentioning a.rs"),
            entry(1, assistant(vec![Block::text("done")])),
            user(2, "second"),
            user(3, &long),
        ];
        let kept = kept_from_span(&span, None, 2, 100_000, 80, &none(), None);
        assert!(kept.contains("Names from the summarised part:\n- a.rs"), "{kept}");
        assert!(!kept.contains("first request"));
        let second = kept.find("second").unwrap();
        let third = kept.find(&"x".repeat(MAX_KEPT_CHARS)).unwrap();
        assert!(second < third && kept.contains(CLIP_MARK) && !kept.contains("TAIL"));
        assert_eq!(kept_from_span(&span, None, 0, 100_000, 0, &none(), None), "");

        // The extra parts are not read back as the summary's own text.
        let message = summary_message(&format!("the summary{kept}"));
        assert_eq!(summary_text(&message), "the summary");
    }

    #[test]
    fn the_newest_messages_that_fit_the_budget_are_kept_in_order_and_notes_are_not() {
        let note = format!(
            "{}
date
{}",
            azazel_ai::types::TAIL_OPEN,
            azazel_ai::types::TAIL_CLOSE
        );
        let big = "b".repeat(400); // 100 tokens
        let span = [
            user(0, "oldest"),
            user(1, &big),
            user(2, &note),
            user(3, "newest"),
        ];
        // Room for `newest` and one big message, not for `oldest` too.
        let kept = kept_from_span(&span, None, 10, 102, 0, &none(), None);
        assert!(!kept.contains("oldest") && !kept.contains("date"), "{kept}");
        assert!(kept.find(&big).unwrap() < kept.find("newest").unwrap());
        // A message that does not fit ends the list; older small ones are not kept past it.
        let kept = kept_from_span(&span, None, 10, 50, 0, &none(), None);
        assert!(
            kept.contains("newest") && !kept.contains(&big) && !kept.contains("oldest"),
            "{kept}"
        );
        // A second round over the summary keeps the same messages once.
        let summary = summary_message(&format!("s{kept}"));
        let again = kept_from_span(&[], Some(&summary), 10, 50, 0, &none(), None);
        assert_eq!(again, kept);
    }

    #[test]
    fn the_default_keeps_more_than_two_messages_when_they_fit() {
        let s = CompactionSettings::default();
        let span: Vec<_> = (0..5).map(|i| user(i, &format!("msg{i}"))).collect();
        let kept = kept_from_span(
            &span,
            None,
            s.keep_user_messages,
            kept_budget(&s, 32_000),
            0,
            &none(),
            None,
        );
        assert!(kept.contains("msg0") && kept.contains("msg4"), "{kept}");
    }

    #[test]
    fn an_over_budget_newest_message_is_clipped_not_dropped() {
        let big = "b".repeat(4000); // 1000 tokens
        let span = [user(0, "older"), user(1, &big)];
        let kept = kept_from_span(&span, None, 10, 100, 0, &none(), None);
        assert!(kept.contains("bbbb") && kept.contains(CLIP_MARK), "{kept}");
        assert!(!kept.contains(&big) && !kept.contains("older"), "{kept}");
    }

    #[test]
    fn kept_budget_has_a_floor_on_a_small_window_and_a_cap_on_a_big_one() {
        let s = CompactionSettings::default();
        assert_eq!(kept_budget(&s, 32_000), KEPT_MIN_TOKENS);
        assert_eq!(kept_budget(&s, 8_000), 500);
        assert_eq!(kept_budget(&s, 1_000_000), KEPT_MAX_TOKENS);
    }

    #[test]
    fn only_results_that_can_be_got_again_are_elided() {
        let mut entries = transcript(3, 400);
        // The first call is a sub-agent report, which cannot be re-run.
        if let Block::ToolCall { name, .. } = &mut entries[1].message.content[0] {
            *name = "agent".into();
        }
        assert_eq!(micro_targets(&entries, 0), vec![4, 6]);
    }

    fn touch(i: usize, name: &str, input: serde_json::Value) -> ContextEntry {
        entry(
            i,
            assistant(vec![Block::ToolCall {
                id: format!("c{i}"),
                name: name.into(),
                input,
                signature: None,
            }]),
        )
    }

    fn result(i: usize, is_error: bool) -> ContextEntry {
        entry(
            100 + i,
            Message::tool(vec![Block::tool_result(format!("c{i}"), "x", is_error)]),
        )
    }

    fn allow_all(_: &std::path::Path) -> bool {
        true
    }

    #[test]
    fn recent_files_are_attached_fresh_newest_first_and_skip_the_kept_tail() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [("a.rs", "alpha"), ("b.rs", "beta"), ("c.rs", "gamma")] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        std::fs::write(dir.path().join("big.rs"), "y".repeat(FILE_CLIP_BYTES + 10)).unwrap();
        let t = |i, name: &str, path: &str| touch(i, name, json!({"path": path}));
        let span = vec![
            t(0, "read", "a.rs"),
            result(0, false),
            t(1, "edit", "b.rs"),
            result(1, false),
            t(2, "read", "gone.rs"),
            result(2, false),
            t(3, "read", "./sub/../c.rs"),
            result(3, false),
            t(4, "read", "big.rs"),
            result(4, false),
        ];
        let tail = vec![t(5, "read", "c.rs")];
        let allowed: &dyn Fn(&std::path::Path) -> bool = &allow_all;
        let paths = candidate_files(&span, &tail, dir.path(), Some(allowed));
        let text = read_files(&paths, dir.path(), FILES_MAX_BYTES, None);
        assert!(text.starts_with(FILES_PREFIX));
        let (big, b, a) = (
            text.find("big.rs").unwrap(),
            text.find("b.rs\">").unwrap(),
            text.find("a.rs\">").unwrap(),
        );
        assert!(big < b && b < a);
        assert!(text.contains("beta") && text.contains("[clipped]"));
        assert!(!text.contains("gamma") && !text.contains("gone.rs"));
        let message = summary_message(&format!("## Goal{text}"));
        assert_eq!(summary_text(&message), "## Goal");
        assert!(kept_messages(&message).is_empty());
    }

    #[test]
    fn refused_unknown_unchecked_and_denied_files_are_not_candidates() {
        let cwd = std::path::Path::new("/p");
        let span = vec![
            touch(0, "read", json!({"path": ".env"})),
            result(0, true),
            touch(1, "mystery", json!({"path": "m.txt"})),
            result(1, false),
            touch(2, "read", json!({"path": "keys.pem"})),
            result(2, false),
            touch(3, "read", json!({"path": "ok.rs"})),
            result(3, false),
            touch(
                4,
                "patch",
                json!({"patch_text": "*** Begin Patch\n*** Update File: p.rs\n*** Delete File: d.rs\n*** End Patch"}),
            ),
            result(4, false),
        ];
        assert!(candidate_files(&span, &[], cwd, None).is_empty());
        let not_pem = |p: &std::path::Path| p.extension().is_none_or(|e| e != "pem");
        let got = candidate_files(&span, &[], cwd, Some(&not_pem));
        assert_eq!(got, vec![cwd.join("p.rs"), cwd.join("ok.rs")]);
    }

    #[test]
    fn attached_contents_are_redacted_and_small_windows_get_no_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "key = sk-123").unwrap();
        let redactor = OutputRedactor::new(redact_tokens);
        let text = read_files(&[dir.path().join("a.rs")], dir.path(), 1000, Some(&redactor));
        assert!(text.contains("[redacted:key]123") && !text.contains("sk-"));
        let settings = CompactionSettings::default();
        // A key the clip would cut in two is still redacted.
        std::fs::write(dir.path().join("b.rs"), "xxxxxx sk-123").unwrap();
        let text = read_files(&[dir.path().join("b.rs")], dir.path(), 9, Some(&redactor));
        assert!(!text.contains("sk-") && !text.contains("123"), "{text}");
        assert_eq!(files_budget(&settings, 16_000), 0);
        assert_eq!(files_budget(&settings, 1_000_000), FILES_MAX_BYTES);
    }
}
