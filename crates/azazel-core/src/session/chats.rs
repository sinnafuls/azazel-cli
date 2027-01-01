//! Finding what was said in the other chats of a project. Session files can be hundreds of
//! megabytes, so they are read a line at a time and only lines that hold a word are parsed whole.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use azazel_agent::HARNESS_TAGS;
use azazel_ai::{Block, Message, Role};
use regex::bytes::{Regex, RegexBuilder};
use serde::Deserialize;

use super::{Entry, EntryKind, Header, SessionStore, snippet_around};

/// Characters of the first prompt that stand for a chat without a name.
const TITLE_CHARS: usize = 80;
/// Kinds of entries that are journal (see [`EntryKind::is_journal`]), as a file names them.
const JOURNAL: [&str; 5] = [
    "run_started",
    "request_started",
    "tool_started",
    "run_ended",
    "checkpoint_result",
];

/// A chat with something in it that was looked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Chat {
    pub id: String,
    /// Its name, or the start of its first prompt.
    pub title: String,
    /// Best first.
    pub hits: Vec<ChatHit>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatHit {
    pub entry_id: String,
    pub timestamp: String,
    /// `user` or `assistant`.
    pub role: &'static str,
    pub snippet: String,
}

/// What [`SessionStore::search_chats`] found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatSearch {
    /// Chats looked through.
    pub searched: usize,
    /// Messages that hold a word, shown or not.
    pub matches: usize,
    /// The chats with the best hits, best first.
    pub chats: Vec<Chat>,
}

/// The parts of a line that place it in the conversation, read without building the rest.
#[derive(Deserialize)]
struct Line<'a> {
    id: &'a str,
    #[serde(rename = "parentId")]
    parent: Option<&'a str>,
    #[serde(rename = "type")]
    kind: &'a str,
    message: Option<Speaker<'a>>,
}

#[derive(Deserialize)]
struct Speaker<'a> {
    role: &'a str,
}

/// A message that holds a word.
struct Found {
    /// The line it is on, among those that are no journal.
    at: usize,
    hit: ChatHit,
    /// How often it holds each word.
    counts: Vec<usize>,
}

/// One file, looked through.
struct Scanned {
    chat: Chat,
    found: Vec<Found>,
    messages: usize,
}

/// What a person or the model said in `message`: without the notes the harness adds to prompts,
/// which would match the same words in every chat.
fn said(message: &Message) -> String {
    let mut out = String::new();
    for block in &message.content {
        let Block::Text { text } = block else { continue };
        if message.role == Role::User && is_note(text) {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(text);
    }
    if message.role == Role::User
        && let Some(start) = out.find("\n\n<memory>\n")
    {
        let end = out[start..]
            .find("</memory>")
            .map_or(out.len(), |end| start + end + "</memory>".len());
        out.replace_range(start..end, "");
    }
    out
}

fn is_note(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('<') else {
        return false;
    };
    HARNESS_TAGS
        .iter()
        .filter(|tag| !matches!(**tag, "user-answer" | "user-message"))
        .filter_map(|tag| rest.strip_prefix(tag))
        .any(|rest| rest.starts_with(['>', ' ', '\n']))
}

/// The words of `query` to look for: lowercase, each once, without the punctuation around them.
fn words_of(query: &str) -> Vec<String> {
    let mut words: Vec<String> = query
        .split_whitespace()
        .map(|word| {
            let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
            if bare.is_empty() { word } else { bare }.to_lowercase()
        })
        .collect();
    words.sort();
    words.dedup();
    words
}

/// Matches a line of a session file that may hold one of `words`, as JSON writes them.
fn line_filter(words: &[String]) -> Option<Regex> {
    let any: Vec<String> = words
        .iter()
        .map(|word| {
            let quoted = serde_json::to_string(word).unwrap_or_default();
            regex::escape(
                quoted
                    .trim_start_matches('"')
                    .strip_suffix('"')
                    .unwrap_or(&quoted),
            )
        })
        .collect();
    RegexBuilder::new(&any.join("|"))
        .case_insensitive(true)
        .build()
        .ok()
}

/// The line of `text` that holds the most of `words`, cut around one of them.
fn best_line(text: &str, words: &[String]) -> String {
    let mut best: (usize, &str, &str) = (0, "", "");
    for line in text.lines() {
        let lower = line.to_lowercase();
        let mut held = words.iter().filter(|word| lower.contains(word.as_str()));
        if let Some(first) = held.next() {
            let count = 1 + held.count();
            if count > best.0 {
                best = (count, line, first);
            }
        }
    }
    snippet_around(best.1.trim(), best.2).0
}

fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    let line = line.unwrap_or_default();
    let mut title: String = line.chars().take(TITLE_CHARS).collect();
    if title.len() < line.len() {
        title.push('…');
    }
    title
}

/// Looks through one file. `None` when it is no session file or `stop` says to stop.
fn scan(path: &Path, words: &[String], filter: &Regex, stop: &dyn Fn() -> bool) -> Option<Scanned> {
    let mut reader = BufReader::with_capacity(1 << 16, File::open(path).ok()?);
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).ok()?;
    let header: Header = serde_json::from_slice(&line).ok()?;
    if !crate::artifacts::is_loadable_id(&header.id) {
        return None;
    }
    let mut ids: HashMap<String, usize> = HashMap::new();
    // The parent of each entry. One whose parent was lost hangs from the entry before it, as
    // when the file is opened.
    let mut parents: Vec<Option<usize>> = Vec::new();
    let mut spoken: Vec<usize> = Vec::new();
    let mut found = Vec::new();
    let (mut name, mut first) = (None, None);
    loop {
        line.clear();
        if stop() {
            return None;
        }
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            break;
        }
        // A line cut short by a crash costs that line only.
        let Ok(head) = serde_json::from_slice::<Line>(&line) else {
            continue;
        };
        if JOURNAL.contains(&head.kind) || ids.contains_key(head.id) {
            continue;
        }
        let at = parents.len();
        parents.push(
            head.parent
                .and_then(|parent| ids.get(parent).copied().or(at.checked_sub(1))),
        );
        ids.insert(head.id.to_string(), at);
        let role = match head.message.as_ref().map(|message| message.role) {
            Some("user") => "user",
            Some("assistant") => "assistant",
            _ if head.kind == "session_info" => "",
            _ => continue,
        };
        if !role.is_empty() {
            spoken.push(at);
        }
        let untitled = role == "user" && first.is_none();
        if !role.is_empty() && !untitled && !filter.is_match(&line) {
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<Entry>(&line) else {
            continue;
        };
        let message = match entry.kind {
            EntryKind::SessionInfo { name: given } => {
                name = Some(given);
                continue;
            }
            EntryKind::Message { message } => message,
            _ => continue,
        };
        let text = said(&message);
        if untitled && !text.trim().is_empty() {
            first = Some(title_of(&text));
        }
        let lower = text.to_lowercase();
        let counts: Vec<usize> = words
            .iter()
            .map(|word| lower.matches(word.as_str()).count())
            .collect();
        if counts.iter().all(|count| *count == 0) {
            continue;
        }
        found.push(Found {
            at,
            hit: ChatHit {
                entry_id: entry.id,
                timestamp: entry.timestamp,
                role,
                snippet: best_line(&text, words),
            },
            counts,
        });
    }
    // Only the branch the chat is on: what was rewound away was taken back.
    let mut on_branch = vec![false; parents.len()];
    let mut cursor = parents.len().checked_sub(1);
    while let Some(at) = cursor.filter(|at| !on_branch[*at]) {
        on_branch[at] = true;
        cursor = parents[at];
    }
    found.retain(|found| on_branch[found.at]);
    Some(Scanned {
        chat: Chat {
            id: header.id,
            title: name.or(first).unwrap_or_else(|| "untitled".to_string()),
            hits: Vec::new(),
        },
        messages: spoken.iter().filter(|at| on_branch[**at]).count(),
        found,
    })
}

/// The session files in `dir`, last written first.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<(u128, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .map(|path| {
            let written = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |time| time.as_nanos());
            (written, path)
        })
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    files.into_iter().map(|(_, path)| path).collect()
}

impl SessionStore {
    /// The messages in the chats kept beside this one that hold words of `query`, at most
    /// `limit` and `per_chat` of one chat. Those with more and rarer words come first, then the
    /// newest. What a copy of a chat shares with it, or with this one, is found once. `None`
    /// when `stop` said to stop.
    pub fn search_chats(
        &self,
        query: &str,
        limit: usize,
        per_chat: usize,
        stop: &dyn Fn() -> bool,
    ) -> Option<ChatSearch> {
        let words = words_of(query);
        let own = self.path();
        let (Some(dir), false) = (own.parent(), words.is_empty()) else {
            return Some(ChatSearch::default());
        };
        let Some(filter) = line_filter(&words) else {
            return Some(ChatSearch::default());
        };
        let mut seen: HashSet<(String, String)> = self.with_branch(|branch| {
            branch
                .iter()
                .filter(|entry| matches!(entry.kind, EntryKind::Message { .. }))
                .map(|entry| (entry.id.clone(), entry.timestamp.clone()))
                .collect()
        });
        let mut out = ChatSearch::default();
        let mut messages = 0;
        let mut chats: Vec<Chat> = Vec::new();
        let mut all: Vec<(usize, Found)> = Vec::new();
        for path in files(dir) {
            if path.file_name() == own.file_name() {
                continue;
            }
            let scanned = scan(&path, &words, &filter, stop);
            if stop() {
                return None;
            }
            let Some(scanned) = scanned else { continue };
            out.searched += 1;
            messages += scanned.messages;
            for found in scanned.found {
                if seen.insert((found.hit.entry_id.clone(), found.hit.timestamp.clone())) {
                    all.push((chats.len(), found));
                }
            }
            chats.push(scanned.chat);
        }
        out.matches = all.len();

        let rarity: Vec<f64> = (0..words.len())
            .map(|w| {
                let holders = all.iter().filter(|(_, found)| found.counts[w] > 0).count();
                (1.0 + messages as f64 / holders.max(1) as f64).ln()
            })
            .collect();
        let score = |found: &Found| -> f64 {
            let counts = found.counts.iter().zip(&rarity);
            counts
                .map(|(count, rarity)| rarity * (*count as f64 / (*count as f64 + 1.0)))
                .sum()
        };
        let mut ranked: Vec<(f64, usize, ChatHit)> = all
            .into_iter()
            .map(|(chat, found)| (score(&found), chat, found.hit))
            .collect();
        ranked.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| b.2.timestamp.cmp(&a.2.timestamp))
        });
        let mut order: Vec<usize> = Vec::new();
        let mut shown = 0;
        for (_, chat, hit) in ranked {
            if shown == limit {
                break;
            }
            if chats[chat].hits.len() == per_chat {
                continue;
            }
            if !order.contains(&chat) {
                order.push(chat);
            }
            chats[chat].hits.push(hit);
            shown += 1;
        }
        out.chats = order.into_iter().map(|chat| chats[chat].clone()).collect();
        Some(out)
    }

    /// The file of the chat `id`, kept beside this one. The start of an id will do when only
    /// one chat has it.
    pub fn chat_file(&self, id: &str) -> io::Result<PathBuf> {
        let missing = |why: String| io::Error::new(io::ErrorKind::NotFound, why);
        let own = self.path();
        let mut found = Vec::new();
        for path in files(own.parent().unwrap_or(Path::new(""))) {
            // The id is compared with what is there and never made into a path.
            match SessionStore::id_of(&path) {
                Some(full) if full == id => return Ok(path),
                Some(full) if !id.is_empty() && full.starts_with(id) => found.push(path),
                _ => {}
            }
        }
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(missing(format!("this project has no chat `{id}`"))),
            n => Err(missing(format!(
                "{n} chats have an id that starts with `{id}`; give all of it"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(store: &SessionStore, role: Role, text: &str) -> String {
        let mut message = Message::user(text);
        message.role = role;
        store.append(EntryKind::Message { message })
    }

    fn search(store: &SessionStore, query: &str) -> ChatSearch {
        store.search_chats(query, 10, 3, &|| false).unwrap()
    }

    fn ids(found: &ChatSearch) -> Vec<&str> {
        let hits = found.chats.iter().flat_map(|chat| &chat.hits);
        hits.map(|hit| hit.entry_id.as_str()).collect()
    }

    #[test]
    fn rarer_words_lead_and_the_open_chat_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let new = || SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let (own, a, b) = (new(), new(), new());
        say(&own, Role::User, "the heron crash again");
        let fixed = say(
            &a,
            Role::Assistant,
            "The Heron crash came from a \"stale\" handle.",
        );
        say(&b, Role::User, "what is the crash rate?");
        for n in 0..5 {
            say(&b, Role::Assistant, &format!("crash number {n}"));
        }
        let found = search(&own, "heron crash?");
        assert_eq!((found.searched, found.matches, found.chats.len()), (2, 7, 2));
        assert_eq!(found.chats[0].hits[0].entry_id, fixed);
        assert_eq!(found.chats[0].id, a.id());
        assert_eq!(found.chats[1].title, "what is the crash rate?");
        // At most three of one chat.
        assert_eq!(found.chats[1].hits.len(), 3);
        // A word JSON has to escape is found too.
        assert_eq!(ids(&search(&own, "a\"stale")), Vec::<&str>::new());
        assert_eq!(ids(&search(&own, "\"stale\"")), [&fixed]);
        assert_eq!(search(&own, "  ").searched, 0);
        assert!(own.search_chats("crash", 10, 3, &|| true).is_none());
    }

    #[test]
    fn notes_of_the_harness_and_rewound_messages_are_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let own = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let other = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let root = say(
            &other,
            Role::User,
            "fix the build\n\n<memory>\n- [fact] herons fly\n</memory>",
        );
        say(&other, Role::User, "<stop-hook>\nheron\n</stop-hook>");
        let abandoned = say(&other, Role::Assistant, "abandoned heron");
        assert_eq!(ids(&search(&own, "heron")), [&abandoned]);
        other.set_leaf(Some(&root));
        let kept = say(&other, Role::Assistant, "kept heron");
        assert_eq!(ids(&search(&own, "heron")), [&kept]);
    }

    #[test]
    fn what_a_copy_shares_is_found_once() {
        let dir = tempfile::tempdir().unwrap();
        let own = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let other = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let said = say(&other, Role::User, "the heron question");
        let copy = other.fork(dir.path(), None).unwrap();
        assert_eq!(ids(&search(&own, "heron")), [&said]);
        // The copy itself finds nothing new in the chat it came from.
        assert_eq!(search(&copy, "heron").matches, 0);
    }

    #[test]
    fn a_chat_is_named_by_its_id_or_the_start_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let own = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let other = SessionStore::create(dir.path(), dir.path(), None).unwrap();
        say(&other, Role::User, "hello");
        let id = other.id();
        assert_eq!(own.chat_file(&id).unwrap(), other.path());
        assert_eq!(own.chat_file(&id[..id.len() - 1]).unwrap(), other.path());
        for wrong in ["", "nope", "../secrets"] {
            assert!(own.chat_file(wrong).is_err());
        }
        assert!(own.chat_file(&id[..1]).is_err());
    }
}
