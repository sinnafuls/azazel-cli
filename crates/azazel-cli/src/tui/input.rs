//! What happens around the input line: the external editor, dropped files, the queue of
//! follow-up messages, the draft stash, Vim keys, and the keys that step through thinking levels
//! and favourite models.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use azazel_ai::{Block, ThinkingLevel};
use azazel_core::commands::split_args;
use azazel_core::config::{EditorMode, QueueMode};
use azazel_tools::Foreground;
use azazel_tui::components::editor::atom_label;
use azazel_tui::components::{chips, image_cards};
use azazel_tui::{Atom, Editor, Glyph, GlyphLevel, Line, Role, Vim};
use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::paste::{self, Clip};
use super::{Internal, Tui, first_line, view};

/// Files larger than this are mentioned, never read to see whether they are images.
const MAX_DROPPED_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// More paths than this in one paste is text about files, not a drop.
const MAX_DROPPED_FILES: usize = 32;
/// What an image attached to the draft is called in it: `[Image #1]`.
pub(super) const IMAGE: &str = "Image";
/// How long the models the cycling keys step through stay in view after a step.
const STRIP_SHOWN: Duration = Duration::from_secs(2);

/// What the cycling keys step through, in view above the input for a moment.
pub(super) struct Strip {
    names: Vec<String>,
    /// The one the lead is on now.
    at: usize,
    until: Instant,
}
pub(super) const NO_EDITOR: &str = "no editor found: set $VISUAL or $EDITOR, or [editor] command";

/// Messages typed while the agent works, waiting for it to finish. The UI holds them, so that
/// each one is sent like a typed prompt (mentions expanded, checkpoint taken, prompt hooks run)
/// and can still be taken back.
#[derive(Default)]
pub(crate) struct Queue {
    /// Id (what `queue_edit` and the others name it by), text, images and folded-paste tokens of
    /// each message; the tokens keep their accent in the echo when it is finally sent.
    waiting: VecDeque<(String, String, Vec<Block>, Vec<String>)>,
}

impl Queue {
    #[cfg(any(test, feature = "test-support", feature = "detach", feature = "remote"))]
    pub(crate) fn push(&mut self, text: String, images: Vec<Block>) {
        self.push_marked(text, images, Vec::new());
    }

    pub(crate) fn push_marked(&mut self, text: String, images: Vec<Block>, tokens: Vec<String>) {
        self.waiting
            .push_back((uuid::Uuid::now_v7().to_string(), text, images, tokens));
    }

    /// Queues a message under the id a browser sent it with.
    #[cfg(feature = "remote")]
    pub(crate) fn push_named(&mut self, id: String, text: String, images: Vec<Block>) {
        self.waiting.push_back((id, text, images, Vec::new()));
    }

    /// Takes back the message queued last.
    pub(crate) fn pop_last(&mut self) -> Option<(String, Vec<Block>)> {
        self.waiting.pop_back().map(|(_, text, images, _)| (text, images))
    }

    #[cfg(feature = "remote")]
    fn at(&self, id: &str) -> Result<usize, String> {
        self.waiting
            .iter()
            .position(|(known, ..)| known == id)
            .ok_or_else(|| format!("no queued message `{id}`: it was taken up, or never queued"))
    }

    #[cfg(feature = "remote")]
    pub(crate) fn edit(&mut self, id: &str, text: String) -> Result<(), String> {
        let at = self.at(id)?;
        self.waiting[at].1 = text;
        Ok(())
    }

    #[cfg(feature = "remote")]
    pub(crate) fn remove(&mut self, id: &str) -> Result<(), String> {
        let at = self.at(id)?;
        self.waiting.remove(at);
        Ok(())
    }

    #[cfg(feature = "remote")]
    /// Moves a message to place `to` (0 goes next), or to the end when `to` is past it.
    pub(crate) fn move_to(&mut self, id: &str, to: usize) -> Result<(), String> {
        let at = self.at(id)?;
        if let Some(entry) = self.waiting.remove(at) {
            self.waiting.insert(to.min(self.waiting.len()), entry);
        }
        Ok(())
    }

    /// Takes the message out of the queue, to be sent now.
    #[cfg(feature = "remote")]
    pub(crate) fn take(&mut self, id: &str) -> Result<(String, Vec<Block>), String> {
        let at = self.at(id)?;
        let (_, text, images, _) = self.waiting.remove(at).ok_or("no such message")?;
        Ok((text, images))
    }

    /// The queue as the protocol states it.
    #[cfg(feature = "remote")]
    pub(crate) fn rows(&self) -> Vec<azazel_protocol::Queued> {
        self.waiting
            .iter()
            .map(|(id, text, ..)| azazel_protocol::Queued {
                id: id.clone(),
                kind: "follow_up".to_string(),
                text: text.clone(),
            })
            .collect()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.waiting.len()
    }

    fn texts(&self) -> impl Iterator<Item = &str> {
        self.waiting.iter().map(|(_, text, ..)| text.as_str())
    }

    /// Takes what goes out as the next prompt: the oldest message, or with [`QueueMode::All`]
    /// every message as one prompt, a blank line between them. The images of the later messages
    /// are numbered on from those of the earlier ones, so that each label still names one image.
    pub(crate) fn next(&mut self, mode: QueueMode) -> Option<(String, Vec<Block>, Vec<String>)> {
        let (_, mut text, mut images, mut tokens) = self.waiting.pop_front()?;
        if mode == QueueMode::All {
            for (_, more, pictures, marks) in self.waiting.drain(..) {
                tokens.extend(marks);
                text.push_str("\n\n");
                text.push_str(&renumbered(&more, pictures.len(), images.len()));
                images.extend(pictures);
            }
        }
        Some((text, images, tokens))
    }
}

/// `text` with the labels of its `count` images (`[Image #1]`, ...) moved up by `by`.
fn renumbered(text: &str, count: usize, by: usize) -> String {
    let mut text = text.to_string();
    if by > 0 {
        // From the last label down: the number a label moves to has been left by then.
        for number in (1..=count).rev() {
            text = text.replace(&atom_label(IMAGE, number), &atom_label(IMAGE, number + by));
        }
    }
    text
}

/// For tests, which have no terminal to type into: the messages of `AZAZEL_TEST_QUEUE`, one per
/// line, queued the way `alt+enter` queues them.
#[cfg(feature = "test-support")]
pub(crate) fn queue_from_env() -> Queue {
    let mut queue = Queue::default();
    for line in std::env::var("AZAZEL_TEST_QUEUE").unwrap_or_default().lines() {
        if !line.trim().is_empty() {
            queue.push(line.to_string(), Vec::new());
        }
    }
    queue
}

/// How long the next key of a paste may take to arrive before the burst counts as over.
const BURST_GAP: std::time::Duration = std::time::Duration::from_millis(10);
/// Fewer keys than this were typed, however fast they arrived.
const BURST_MIN_KEYS: usize = 4;
/// A burst this long is a paste even when it is one line that ends with enter.
const BURST_LINE_KEYS: usize = 32;
/// Keys read in one burst; a longer paste arrives as several.
const BURST_MAX_KEYS: usize = 1 << 20;

/// The character a key press types, for telling pasted text from commands: a letter without
/// `ctrl` or `alt` (both together are AltGr), `enter` as a line break, `tab`.
pub(super) fn typed_char(key: &KeyEvent) -> Option<char> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
    match key.code {
        KeyCode::Char(c) if ctrl == alt => Some(c),
        KeyCode::Enter if plain => Some('\n'),
        KeyCode::Tab if plain => Some('\t'),
        _ => None,
    }
}

/// Reads the key presses that are already waiting behind `first`. A console without bracketed
/// paste (Windows) delivers a paste this way: as key presses that arrive faster than anyone
/// types. Returns what the keys type, and the event that ended the burst when it was not a key
/// that types.
pub(super) fn read_burst(first: char) -> (String, Option<Event>) {
    read_burst_with(first, |wait| match crossterm::event::poll(wait) {
        Ok(true) => crossterm::event::read().ok(),
        _ => None,
    })
}

/// [`read_burst`] over any source of events: `next` gets how long it may wait for one.
pub(super) fn read_burst_with(
    first: char,
    mut next: impl FnMut(std::time::Duration) -> Option<Event>,
) -> (String, Option<Event>) {
    let mut text = String::from(first);
    let mut wait = std::time::Duration::ZERO;
    while text.len() < BURST_MAX_KEYS {
        let Some(event) = next(wait) else { break };
        // The first look is free, so ordinary typing is never delayed.
        wait = BURST_GAP;
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Release => {}
            Event::Key(key) => match typed_char(&key) {
                Some(c) => text.push(c),
                None => return (text, Some(Event::Key(key))),
            },
            other => return (text, Some(other)),
        }
    }
    (text, None)
}

/// Whether an event is a bare `esc` key press, the start of what a Windows console may hand
/// over as a terminal's key report.
pub(super) fn is_bare_esc(event: &Event) -> Option<KeyEvent> {
    match event {
        Event::Key(key)
            if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press && key.modifiers.is_empty() =>
        {
            Some(*key)
        }
        _ => None,
    }
}

/// The keys to deliver for what [`read_after_esc`] found after `esc`.
pub(super) fn keys_after_esc(esc: KeyEvent, after: AfterEsc) -> Vec<KeyEvent> {
    match after {
        AfterEsc::Alone => vec![esc],
        AfterEsc::Report(key) if key.kind == KeyEventKind::Release => Vec::new(),
        AfterEsc::Report(key) => vec![key],
        AfterEsc::Swallowed => Vec::new(),
        AfterEsc::Typed(text) => std::iter::once(esc).chain(text.chars().map(key_for)).collect(),
    }
}

/// What came after an `esc` key press.
#[derive(Debug, PartialEq)]
pub(super) enum AfterEsc {
    /// Nothing: the `esc` is a key of its own.
    Alone,
    /// The rest of a key report the console handed over as key presses (`ESC [ 13 ; 2 u`).
    Report(KeyEvent),
    /// A complete report of a key azazel has no use for: dropped, never typed.
    Swallowed,
    /// Characters that are not a report: `esc` was a key and these were typed after it.
    Typed(String),
}

/// Reads what follows an `esc` the Windows console reported as a key press. A terminal's key
/// report arrives there as `esc` and the characters of the report, one key press each, which
/// would otherwise be typed into the input. `next` gives the next waiting event, or `None` when
/// none arrives within a moment. Returns what it made of them, and the event that ended the
/// sequence when it was not a key that types.
pub(super) fn read_after_esc(mut next: impl FnMut() -> Option<Event>) -> (AfterEsc, Option<Event>) {
    let mut text = String::new();
    loop {
        let Some(event) = next() else {
            return (typed_or_alone(text), None);
        };
        let typed = match &event {
            Event::Key(key) if key.kind == KeyEventKind::Release => continue,
            Event::Key(key) => typed_char(key).filter(|c| *c != '\n' && *c != '\t'),
            _ => None,
        };
        let Some(c) = typed else {
            return (typed_or_alone(text), Some(event));
        };
        text.push(c);
        match azazel_tui::decode_escape(&text) {
            azazel_tui::Escape::Incomplete => {}
            azazel_tui::Escape::Key(key) => return (AfterEsc::Report(key), None),
            azazel_tui::Escape::Ignored => return (AfterEsc::Swallowed, None),
            azazel_tui::Escape::Invalid => return (AfterEsc::Typed(text), None),
        }
    }
}

fn typed_or_alone(text: String) -> AfterEsc {
    if text.is_empty() {
        AfterEsc::Alone
    } else {
        AfterEsc::Typed(text)
    }
}

/// The next event when one arrives within [`BURST_GAP`].
pub(super) fn next_within_gap() -> Option<Event> {
    match crossterm::event::poll(BURST_GAP) {
        Ok(true) => crossterm::event::read().ok(),
        _ => None,
    }
}

/// Whether a burst of key presses was pasted rather than typed. A few keys that queued up while
/// the UI was busy are typing, and so is a short line that ends with `enter`: it is sent, as it
/// would be in a shell.
pub(super) fn is_paste(burst: &str) -> bool {
    let keys = burst.chars().count();
    let body = burst.strip_suffix('\n').unwrap_or(burst);
    keys >= BURST_MIN_KEYS && (body.contains('\n') || body.len() == burst.len() || keys >= BURST_LINE_KEYS)
}

/// A typed character as the key press it came from.
pub(super) fn key_for(c: char) -> KeyEvent {
    match c {
        '\n' => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        '\t' => KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        c => KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
    }
}

/// After this long without typed keys, a lone release of the paste key is not the end of a
/// paste of text.
const PASTE_RELEASE_GAP: std::time::Duration = std::time::Duration::from_millis(100);

/// `ctrl+v`, with or without `shift`: the keys Windows Terminal pastes with.
pub(super) fn is_paste_key(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('v' | 'V'))
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
}

/// Whether the release of the paste key stands for a press the terminal kept: none reached
/// azazel (`pressed` is false), and no typed keys came just before it. Windows Terminal pastes
/// the clipboard's text as typed keys followed by that release; with nothing but an image on
/// the clipboard it sends the release alone. `since_typed` is how long ago keys were last typed.
pub(super) fn press_was_kept(pressed: bool, since_typed: Option<std::time::Duration>) -> bool {
    !pressed && since_typed.is_none_or(|since| since >= PASTE_RELEASE_GAP)
}

/// The program and arguments that open a file for editing: `[editor] command`, else `$VISUAL`,
/// else `$EDITOR`, else Notepad on Windows and `vi` elsewhere.
pub(super) fn editor_command(
    configured: &str,
    visual: Option<String>,
    editor: Option<String>,
) -> Vec<String> {
    let fallback = if cfg!(windows) { "notepad" } else { "vi" };
    [Some(configured.to_string()), visual, editor]
        .into_iter()
        .flatten()
        .map(|command| split_args(&command))
        .find(|words| !words.is_empty())
        .unwrap_or_else(|| vec![fallback.to_string()])
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Pasted text split the way a shell would: at white space, with `'…'`, `"…"` and (outside
/// Windows, where it separates path components) backslash escapes keeping words together.
fn shell_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                started = true;
            }
            None if c == '\\' && !cfg!(windows) => {
                word.extend(chars.next());
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// A Windows path (`C:\dir\file`, `C:/dir/file`) as WSL has it, under `/mnt/c`. `None` for
/// anything that does not start with a drive.
pub(super) fn wsl_path(windows: &str) -> Option<PathBuf> {
    let mut chars = windows.chars();
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    let rest = chars.as_str().strip_prefix(':')?;
    let rest = rest.strip_prefix(['\\', '/'])?;
    Some(PathBuf::from(format!(
        "/mnt/{}/{}",
        drive.to_ascii_lowercase(),
        rest.replace('\\', "/")
    )))
}

/// One dropped word as a path: `file://` URLs are decoded and `~/` is the home directory.
/// `None` for anything that is not an absolute path, because a pasted word that happens to name
/// a file in the project is far more often just text.
pub(super) fn dropped_path(word: &str, home: Option<&Path>) -> Option<PathBuf> {
    let path = if let Some(rest) = word.strip_prefix("file://") {
        let decoded = percent_decode(rest.strip_prefix("localhost").unwrap_or(rest));
        // `file:///C:/x` on Windows: the slash before the drive letter is not part of the path.
        let windows_drive = decoded.as_bytes().get(2) == Some(&b':') && decoded.starts_with('/');
        PathBuf::from(if windows_drive { &decoded[1..] } else { &decoded })
    } else if let Some(rest) = word.strip_prefix("~/") {
        home?.join(rest)
    } else if let Some(mounted) = wsl_path(word).filter(|_| cfg!(unix)) {
        // A path copied on the Windows side of WSL.
        mounted
    } else {
        PathBuf::from(word)
    };
    (path.is_absolute() && path.is_file()).then_some(path)
}

/// A line of a paste without the quotes around it, when it has them at both ends.
fn unquoted(line: &str) -> &str {
    let line = line.trim();
    ['"', '\'']
        .into_iter()
        .find_map(|quote| line.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(line)
}

/// The files a paste names, when it is nothing but existing files: what a terminal types when
/// files are dropped on it.
pub(super) fn dropped_files(pasted: &str, home: Option<&Path>) -> Option<Vec<PathBuf>> {
    let pasted = pasted.trim();
    if pasted.is_empty() || pasted.len() > 16 * 1024 {
        return None;
    }
    // One path with spaces, dropped without quotes.
    if !pasted.contains('\n')
        && let Some(path) = dropped_path(pasted, home)
    {
        return Some(vec![path]);
    }
    // One path a line, as they are copied from a file manager or written in a list: spaces
    // and (on Windows paths) backslashes are part of the path.
    let lines: Vec<&str> = pasted.lines().filter(|line| !line.trim().is_empty()).collect();
    if lines.len() > 1
        && lines.len() <= MAX_DROPPED_FILES
        && let Some(files) = lines
            .iter()
            .map(|line| dropped_path(unquoted(line), home))
            .collect::<Option<Vec<_>>>()
    {
        return Some(files);
    }
    let words = shell_words(pasted);
    if words.is_empty() || words.len() > MAX_DROPPED_FILES {
        return None;
    }
    words.iter().map(|word| dropped_path(word, home)).collect()
}

/// A file as an `@` mention: relative to `cwd` when it is inside it, quoted when it has spaces.
pub(super) fn mention(path: &Path, cwd: &Path) -> String {
    let shown = path.strip_prefix(cwd).unwrap_or(path);
    let shown = shown.to_string_lossy().replace('\\', "/");
    if shown.contains(char::is_whitespace) {
        format!("@\"{shown}\"")
    } else {
        format!("@{shown}")
    }
}

/// The levels a model that takes `supported` is offered, lowest first: `off` is always one of
/// them, and a model that says nothing about its levels is offered every level.
pub(super) fn offered_thinking(supported: &[ThinkingLevel]) -> Vec<ThinkingLevel> {
    ThinkingLevel::ALL
        .into_iter()
        .filter(|level| supported.is_empty() || *level == ThinkingLevel::Off || supported.contains(level))
        .collect()
}

/// The level after `current` among those offered (see [`offered_thinking`]), wrapping around.
pub(super) fn next_thinking(current: ThinkingLevel, supported: &[ThinkingLevel]) -> ThinkingLevel {
    let levels = offered_thinking(supported);
    let at = levels.iter().position(|level| *level >= current).unwrap_or(0);
    if levels.get(at) == Some(&current) {
        levels[(at + 1) % levels.len()]
    } else {
        levels[at]
    }
}

/// The entry of a cycle of `count` entries to go to from the one at `at`, a step forwards or
/// backwards. From a model that is not in the cycle (`None`): its first entry, or its last.
pub(super) fn step(count: usize, at: Option<usize>, forward: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match at {
        Some(at) if forward => (at + 1) % count,
        Some(at) => (at + count - 1) % count,
        None if forward => 0,
        None => count - 1,
    })
}

/// `tui.favourites` as `file` has it; empty when the file has none.
fn saved_favourites(file: &Path) -> Vec<String> {
    let config = std::fs::read_to_string(file)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok());
    config
        .as_ref()
        .and_then(|config| config.get("tui")?.get("favourites")?.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|spec| spec.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A change to what ctrl+p steps through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FavouriteChange {
    Add,
    Remove,
    /// One place nearer the start.
    Earlier,
    /// One place nearer the end.
    Later,
}

/// `list` after `change` to `spec`. A move of what is not in the list changes nothing.
pub(super) fn favourites_changed(mut list: Vec<String>, spec: &str, change: FavouriteChange) -> Vec<String> {
    let at = list.iter().position(|other| other == spec);
    match (change, at) {
        (FavouriteChange::Add, _) | (FavouriteChange::Remove, _) => {
            list.retain(|other| other != spec);
            if change == FavouriteChange::Add {
                list.push(spec.to_string());
            }
        }
        (FavouriteChange::Earlier, Some(at)) if at > 0 => list.swap(at, at - 1),
        (FavouriteChange::Later, Some(at)) if at + 1 < list.len() => list.swap(at, at + 1),
        _ => {}
    }
    list
}

/// The cards of the images whose chips are in the draft, numbered in the order of the chips.
fn cards_for(chips: &[Atom], images: &[(Atom, Block)]) -> Vec<image_cards::Card> {
    chips
        .iter()
        .enumerate()
        .filter_map(|(at, chip)| {
            let (_, block) = images.iter().find(|(owner, _)| owner == chip)?;
            Some(image_card(at + 1, block))
        })
        .collect()
}

/// The card of the `number`th image: `PNG 640x480 12 KB`, each part left out when unknown.
fn image_card(number: usize, block: &Block) -> image_cards::Card {
    let label = format!("{IMAGE} #{number}");
    let Block::Image { mime, data } = block else {
        return image_cards::Card {
            label,
            detail: String::new(),
        };
    };
    use base64::Engine as _;
    let engine = base64::engine::general_purpose::STANDARD;
    let format = mime.strip_prefix("image/").unwrap_or(mime).to_uppercase();
    let bytes =
        (data.len() / 4 * 3).saturating_sub(data.bytes().rev().take(2).filter(|b| *b == b'=').count());
    // shortcut: the size is read from the first 256 KB of the picture; a header further in
    // shows no pixel size. Upgrade when a format puts it later.
    let head = &data[..data.len().min(256 * 1024) / 4 * 4];
    let size = engine
        .decode(head)
        .ok()
        .and_then(|head| azazel_core::media::image_size(&head))
        .map(|(w, h)| format!("{w}x{h}"));
    let file = if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1048576.0)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    };
    let parts: Vec<String> = [Some(format), size, Some(file)].into_iter().flatten().collect();
    image_cards::Card {
        label,
        detail: parts.join(" "),
    }
}

/// The images of `attached` whose chips are among `chips`, in the order of the chips.
fn claim(chips: &[Atom], mut attached: Vec<(Atom, Block)>) -> Vec<Block> {
    let mut images = Vec::with_capacity(chips.len());
    for (at, chip) in chips.iter().enumerate() {
        let Some(found) = attached.iter().position(|(owner, _)| owner == chip) else {
            continue;
        };
        // A chip that was cut and pasted back twice stands for its image twice.
        images.push(if chips[at + 1..].contains(chip) {
            attached[found].1.clone()
        } else {
            attached.swap_remove(found).1
        });
    }
    images
}

/// Puts `text` in `editor` and makes the label of each image it has (`[Image #1]` for the
/// first of `images`, and so on) that image's chip. Returns the images that are attached.
fn reattach(editor: &mut Editor, text: &str, images: Vec<Block>) -> Vec<(Atom, Block)> {
    editor.set_text(text);
    let mut attached = Vec::with_capacity(images.len());
    for (index, block) in images.into_iter().enumerate() {
        if let Some(chip) = editor.atomize(&atom_label(IMAGE, index + 1), IMAGE) {
            attached.push((chip, block));
        }
    }
    attached
}

impl Tui {
    // ------------------------------------------------------------ the rule above the input

    /// What rides the rule above the input: the Vim mode, and what the lead is doing.
    pub(super) fn rule_status(&self) -> Option<String> {
        let mode = self
            .vim
            .as_ref()
            .and_then(Vim::label)
            .map(|label| self.theme.paint(Role::Accent, &label));
        match (mode, self.activity()) {
            (Some(mode), Some(activity)) => Some(format!("{mode} {activity}")),
            (mode, activity) => mode.or(activity),
        }
    }

    /// One muted row per queued message and one for stashed drafts, shown above the input.
    pub(super) fn waiting_lines(&self, width: usize) -> Vec<Line> {
        let glyphs = self.theme.glyphs();
        let muted = |row: &str| {
            let cut = azazel_tui::text::truncate(row, width, glyphs.get(Glyph::Ellipsis));
            self.theme.paint(Role::Muted, &cut)
        };
        let mut lines: Vec<Line> = self
            .queued
            .texts()
            .map(|text| {
                muted(&format!(
                    "{}queued: {}",
                    glyphs.prefix(Glyph::Queued),
                    first_line(text)
                ))
            })
            .collect();
        if !self.stashed.is_empty() {
            let count = self.stashed.len();
            lines.push(muted(&format!(
                "{count} draft{} stashed{}ctrl+s on an empty input brings {} back",
                if count == 1 { "" } else { "s" },
                glyphs.get(Glyph::Separator),
                if count == 1 { "it" } else { "the last one" }
            )));
        }
        lines
    }

    // ------------------------------------------------------------ queue and stash

    /// Holds a message typed while the agent works until it finishes.
    pub(super) fn queue_message(&mut self, text: String, images: Vec<Block>, tokens: Vec<String>) {
        self.queued.push_marked(text, images, tokens);
        #[cfg(feature = "remote")]
        self.share_queue();
        self.notice = Some(format!(
            "queued until the agent finishes ({} waiting){}alt+up takes it back",
            self.queued.len(),
            self.theme.glyph(Glyph::Separator)
        ));
    }

    /// After the lead went idle: sends the next queued message as a prompt of its own, or with
    /// `tui.queue_mode = "all"` everything that is queued as one prompt.
    pub(super) async fn send_queued(&mut self) {
        if !std::mem::take(&mut self.run_ended) || self.busy {
            return;
        }
        let Some((text, images, tokens)) = self.queued.next(self.env.config.tui.queue_mode) else {
            return;
        };
        #[cfg(feature = "remote")]
        self.share_queue();
        let mut marks = view::image_marks(images.len());
        marks.extend(tokens);
        let sent = self.backend.prompt(text.clone(), images).await;
        self.notice = None;
        self.prompts.push(text.clone());
        self.remember(&text);
        let lines = self.prompt_lines(&text, &marks);
        self.say(lines);
        if let Err(reason) = sent {
            self.fail(&format!("prompt rejected: {reason}"));
        }
    }

    /// Takes the last queued message back into the input, with its images.
    pub(super) fn dequeue(&mut self) {
        let Some((text, images)) = self.queued.pop_last() else {
            return;
        };
        // What was being typed is not lost: it waits in the stash.
        if !self.editor.is_empty() {
            let draft = self.editor.take_draft();
            self.stashed.push((draft, std::mem::take(&mut self.images)));
        }
        #[cfg(feature = "remote")]
        self.share_queue();
        self.set_draft(&text, images);
        self.completion = None;
    }

    /// `ctrl+s`: parks the draft, or on an empty input brings the last parked one back.
    pub(super) fn stash(&mut self) {
        if self.editor.is_empty() {
            match self.stashed.pop() {
                Some((draft, images)) => {
                    self.editor.restore_draft(draft);
                    self.images = images;
                }
                None => self.notice = Some("no draft is stashed".to_string()),
            }
            return;
        }
        // The row above the input counts what is parked.
        let draft = self.editor.take_draft();
        self.stashed.push((draft, std::mem::take(&mut self.images)));
        self.completion = None;
    }

    // ------------------------------------------------------------ attached images

    /// Attaches an image to the draft: a chip at the cursor, `[Image #1]`, stands for it and
    /// goes with the text when it is sent. Deleting the chip takes the image off again.
    pub(super) fn attach_image(&mut self, block: Block) {
        let chip = self.editor.insert_atom(IMAGE);
        self.editor.insert_str(" ");
        self.images.push((chip, block));
    }

    /// One row of cards above the input for the images in the draft: label, format, pixel
    /// size and file size. A chip whose image is gone has no card.
    pub(super) fn image_cards(&self, width: usize) -> Option<Line> {
        let cards = cards_for(&self.editor.atoms(), &self.images);
        image_cards::render(&cards, width, &self.theme)
    }

    /// Takes the images whose chips are in the draft, in the order of the chips, which is the
    /// order their numbers have. Images whose chips were deleted are let go.
    pub(super) fn claim_images(&mut self) -> Vec<Block> {
        claim(&self.editor.atoms(), std::mem::take(&mut self.images))
    }

    /// Puts a message that was written out back in the input with its images: each
    /// `[Image #N]` it still has for one of them is that image's chip again, and an image
    /// whose label is gone is let go.
    pub(super) fn set_draft(&mut self, text: &str, images: Vec<Block>) {
        self.images = reattach(&mut self.editor, text, images);
    }

    // ------------------------------------------------------------ pastes

    /// `ctrl+v`, `alt+v`: reads the clipboard in the background; [`Tui::on_clipboard`] gets
    /// what it held.
    pub(super) fn paste_image(&mut self) {
        self.notice = Some(format!(
            "reading the clipboard{}",
            self.theme.glyph(Glyph::Ellipsis)
        ));
        let done = self.internal_tx.clone();
        tokio::spawn(async move {
            let _ = done.send(Internal::Clipboard(paste::read().await));
        });
    }

    /// `ctrl+shift+v`, `alt+shift+v`: the clipboard's text, as text whatever it says.
    pub(super) fn paste_text(&mut self) {
        let done = self.internal_tx.clone();
        tokio::spawn(async move {
            let _ = done.send(Internal::ClipboardText(paste::read_text().await));
        });
    }

    /// What the clipboard held when a paste key was pressed: an image is attached, files are
    /// attached or mentioned, text is pasted.
    pub(super) fn on_clipboard(&mut self, clip: Clip) {
        self.notice = None;
        match clip {
            Clip::Image(block) => {
                self.fleet.focus = None;
                self.attach_image(block);
                self.refresh_completion();
            }
            Clip::Files(files) => {
                self.fleet.focus = None;
                self.drop_files(&files);
                self.refresh_completion();
            }
            Clip::Text(text) => self.on_paste(&text),
            Clip::Empty => self.notice = Some("the clipboard holds no image, file or text".to_string()),
        }
    }

    /// The clipboard's text for the key that pastes text only: it goes in as it is, a path
    /// in it stays a path.
    pub(super) fn on_clipboard_text(&mut self, text: Option<String>) {
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            self.notice = Some("the clipboard holds no text".to_string());
            return;
        };
        if let Some(overlay) = &mut self.overlay {
            return overlay.on_paste(&text);
        }
        if self.term_paste(&text) {
            return;
        }
        if let Some(panel) = &mut self.btw {
            return panel.on_paste(&text);
        }
        self.fleet.focus = None;
        self.editor.insert_paste(&text, self.fold_paste_lines);
        self.refresh_completion();
    }

    /// Pasted text: dropped files become attachments and mentions, a long paste folds into a
    /// token, anything else goes in as typed. A paste with nothing in it is what a terminal
    /// sends for a clipboard that holds an image and no text: the clipboard is read for it.
    pub(super) fn on_paste(&mut self, pasted: &str) {
        if pasted.is_empty() {
            if self.overlay.is_none() && self.btw.is_none() {
                self.paste_image();
            }
            return;
        }
        if let Some(overlay) = &mut self.overlay {
            return overlay.on_paste(pasted);
        }
        if self.term_paste(pasted) {
            return;
        }
        if let Some(panel) = &mut self.btw {
            return panel.on_paste(pasted);
        }
        // What is pasted is for the input, wherever the keyboard was.
        self.fleet.focus = None;
        let home = std::env::home_dir();
        match dropped_files(pasted, home.as_deref()) {
            Some(files) => self.drop_files(&files),
            None => self.editor.insert_paste(pasted, self.fold_paste_lines),
        }
        self.refresh_completion();
    }

    fn drop_files(&mut self, files: &[PathBuf]) {
        let mut attached = 0;
        for path in files {
            let small = std::fs::metadata(path).is_ok_and(|meta| meta.len() <= MAX_DROPPED_IMAGE_BYTES);
            let image = small
                .then(|| std::fs::read(path).ok())
                .flatten()
                .and_then(|bytes| paste::image_from(&bytes));
            match image {
                Some(block) => {
                    self.attach_image(block);
                    attached += 1;
                }
                None => {
                    // A session elsewhere does not have this machine's files under its own
                    // directory: the path is given as it is here.
                    let mention = match self.local_cwd() {
                        Some(cwd) => mention(path, &cwd),
                        None => path.display().to_string(),
                    };
                    self.editor.insert_str(&format!("{mention} "));
                }
            }
        }
        if attached > 0 {
            self.notice = Some(format!(
                "attached {attached} image{}",
                if attached == 1 { "" } else { "s" }
            ));
        }
    }

    // ------------------------------------------------------------ external editor

    /// Opens the draft (or the text of an input overlay) in the user's editor and takes back
    /// what they saved.
    pub(super) async fn external_editor(&mut self) {
        let draft = match &mut self.overlay {
            Some(overlay) => match overlay.editor_mut() {
                Some(editor) => editor.expanded(),
                None => return,
            },
            None => self.editor.expanded(),
        };
        let file = self
            .env
            .paths
            .cache_dir()
            .join(format!("prompt-{}.md", std::process::id()));
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&file, &draft));
        if let Err(e) = written {
            return self.fail(&format!("could not write {}: {e}", file.display()));
        }
        let words = editor_command(
            &self.editor_command,
            std::env::var("VISUAL").ok(),
            std::env::var("EDITOR").ok(),
        );
        let Some((program, args)) = words.split_first() else {
            return self.fail(NO_EDITOR);
        };

        // The editor gets the terminal as a shell would hand it over: cooked, no bracketed
        // paste, no enhanced keys, and nobody else reading its input.
        let _ = self.renderer.suspend();
        // The editor writes on the screen: the rows above the region are not ours any more.
        self.renderer.forget_transcript();
        self.terminal = None;
        self.guard.suspend();
        let status = tokio::process::Command::new(program)
            .args(args)
            .arg(&file)
            .status()
            .await;
        self.guard.resume();
        self.terminal = Some(EventStream::new());
        self.recheck_size();

        let edited = std::fs::read_to_string(&file);
        let _ = std::fs::remove_file(&file);
        match status {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return self.fail(NO_EDITOR),
            Err(e) => return self.fail(&format!("could not start {program}: {e}")),
            Ok(status) if !status.success() => {
                return self.warn(&format!("{program} ended with {status}; the draft is unchanged"));
            }
            Ok(_) => {}
        }
        let edited = match edited {
            Ok(edited) => edited,
            Err(e) => return self.fail(&format!("could not read the draft back: {e}")),
        };
        // Editors end a file with a line break the prompt does not want.
        let edited = edited.trim_end_matches(['\n', '\r']);
        match &mut self.overlay {
            Some(overlay) => {
                if let Some(editor) = overlay.editor_mut() {
                    editor.set_text(edited);
                }
            }
            None => {
                // The file has the labels of the attached images; those it still has are
                // their chips again.
                let images = self.claim_images();
                self.set_draft(edited, images);
                self.completion = None;
            }
        }
    }

    // ------------------------------------------------------------ Vim keys

    pub(super) fn set_vim(&mut self, on: bool) {
        self.vim = on.then(Vim::new);
    }

    /// `/vim`: switches Vim keys on or off and keeps the choice for later sessions.
    pub(super) fn toggle_vim(&mut self) {
        let on = self.vim.is_none();
        self.set_vim(on);
        let mode = if on { EditorMode::Vim } else { EditorMode::Emacs };
        let saved = crate::init::set_config_value(
            &self.env.paths.home_config(),
            &["editor", "mode"],
            Some(toml_edit::value(mode.to_string())),
        );
        match saved {
            Ok(()) if on => self.info("Vim keys are on: esc leaves insert mode, i returns to it"),
            Ok(()) => self.info("Vim keys are off"),
            Err(e) => self.warn(&format!("Vim keys changed for this session only: {e:#}")),
        }
    }

    // ------------------------------------------------------------ thinking and model keys

    /// Steps to the next thinking level the current model supports.
    pub(super) async fn cycle_thinking(&mut self) {
        let supported = self.backend.thinking_levels();
        let level = next_thinking(self.backend.status().thinking, &supported);
        match self.backend.set_thinking(level).await {
            Ok(()) => self.notice = Some(format!("thinking: {level}")),
            Err(why) => self.fail(&why),
        }
    }

    /// Changes the lead's thinking level; the session records it, so that it comes back on it
    /// when it is resumed.
    pub(super) async fn set_thinking(&mut self, level: ThinkingLevel) {
        match self.backend.set_thinking(level).await {
            Ok(()) => self.info(&format!("thinking: {level}")),
            Err(why) => self.fail(&why),
        }
    }

    /// What the cycling keys step through: the favourites (models and `@roles`), or with none
    /// the roles that were given a model. What resolves to no model is left out.
    pub(super) fn model_cycle(&self) -> Vec<String> {
        let cycle = match self.favourites.is_empty() {
            true => self.backend.cycle_roles(),
            false => self.favourites.clone(),
        };
        cycle
            .into_iter()
            .filter(|spec| self.backend.resolves(spec))
            .collect()
    }

    /// Puts the lead on the next or the previous entry of the cycle, and shows the cycle
    /// above the input for a moment with the entry it is on now.
    pub(super) async fn cycle_model(&mut self, forward: bool) {
        let cycle = self.model_cycle();
        let at = self.backend.place_in(&cycle);
        let Some(next) = step(cycle.len(), at, forward) else {
            self.notice = Some(format!(
                "no favourite model can be used; ctrl+f in the model picker ({}) adds one",
                self.key_of("model_picker")
            ));
            return;
        };
        if at == Some(next) {
            self.notice = Some(format!(
                "there is one model to cycle through; ctrl+f in the model picker ({}) adds favourites",
                self.key_of("model_picker")
            ));
            return;
        }
        match self.backend.set_model(std::slice::from_ref(&cycle[next])).await {
            Ok(_) => {
                self.remember_model(&cycle[next]);
                self.strip = Some(Strip {
                    names: cycle,
                    at: next,
                    until: Instant::now() + STRIP_SHOWN,
                });
            }
            Err(why) => self.fail(&why),
        }
    }

    /// The first key bound to `action`, as the key table writes it; `unbound` without one.
    pub(super) fn key_of(&self, action: &str) -> String {
        self.keymap
            .keys_for(action)
            .first()
            .map_or_else(|| "unbound".to_string(), ToString::to_string)
    }

    /// The cycle and where the lead is in it, while it is in view.
    pub(super) fn strip_line(&self, width: usize) -> Option<Line> {
        let strip = self.strip.as_ref()?;
        let separator = self.theme.glyph(Glyph::Separator);
        let hint = format!(
            "{} next{separator}{} all",
            self.key_of("cycle_model"),
            self.key_of("model_picker")
        );
        Some(chips::strip(&strip.names, strip.at, &hint, width, &self.theme))
    }

    /// Takes the cycle out of view once it has been shown long enough.
    pub(super) fn fold_strip(&mut self) {
        if self
            .strip
            .as_ref()
            .is_some_and(|strip| strip.until <= Instant::now())
        {
            self.strip = None;
        }
    }

    pub(super) fn strip_deadline(&self) -> Option<Instant> {
        self.strip.as_ref().map(|strip| strip.until)
    }

    /// Keeps `spec` among the models chosen lately, for the model picker.
    pub(super) fn remember_model(&self, spec: &str) {
        super::recent::remember(&super::recent::file(&self.env.paths), spec);
    }

    /// Adds `spec` to the favourites or removes it, and saves the change. Returns whether it
    /// is a favourite now.
    pub(super) fn toggle_favourite(&mut self, spec: &str) -> bool {
        let added = !self.favourites.iter().any(|favourite| favourite == spec);
        let change = match added {
            true => FavouriteChange::Add,
            false => FavouriteChange::Remove,
        };
        self.change_favourite(spec, change);
        added
    }

    /// Changes what ctrl+p steps through, and saves the change in the home config.
    pub(super) fn change_favourite(&mut self, spec: &str, change: FavouriteChange) {
        self.favourites = favourites_changed(std::mem::take(&mut self.favourites), spec, change);
        // The list of the file is what changes: the one in use may be this run's alone
        // (`--models`).
        let file = self.env.paths.home_config();
        let saved = favourites_changed(saved_favourites(&file), spec, change);
        let list = toml_edit::Array::from_iter(saved.iter().map(String::as_str));
        if let Err(e) =
            crate::init::set_config_value(&file, &["tui", "favourites"], Some(toml_edit::value(list)))
        {
            self.warn(&format!("the favourites were not saved: {e:#}"));
        }
    }

    // ------------------------------------------------------------ running commands

    /// The tool call of the lead's shell command that is running in the foreground, if any.
    pub(super) fn foreground_call(&self) -> Option<String> {
        let foreground = self.backend.local()?.app.registry.services.get::<Foreground>()?;
        let running = foreground.running();
        self.tools
            .iter()
            .rev()
            .chain(self.followed_tools.iter().rev())
            .find(|tool| running.iter().any(|(call_id, _)| *call_id == tool.call_id))
            .map(|tool| tool.call_id.clone())
    }

    /// Moves the running shell command to the background; the agent's call returns with a job id.
    pub(super) fn background_shell(&mut self, call_id: &str) {
        let moved = self
            .backend
            .local()
            .and_then(|local| local.app.registry.services.get::<Foreground>())
            .is_some_and(|foreground| foreground.background(call_id));
        self.notice = Some(
            if moved {
                "moving the command to the background; /jobs lists it"
            } else {
                "the command has just finished"
            }
            .to_string(),
        );
    }

    // ------------------------------------------------------------ settings that apply at once

    /// Applies a setting the settings screen just saved, or is trying on, to the running UI.
    /// The appearance settings are kept in the UI's own copy of the configuration, where
    /// whatever draws reads them.
    pub(super) fn apply_setting(&mut self, path: &str, value: &toml::Value) {
        let tui = &mut self.env.config.tui;
        match (path, value) {
            ("tui.theme", toml::Value::String(name)) => {
                self.apply_theme(name);
            }
            ("tui.glyphs", toml::Value::String(set)) => {
                if let Ok(setting) = set.parse() {
                    tui.glyphs = setting;
                }
                // `AZAZEL_GLYPHS` still wins, as it did when the UI opened.
                let level = GlyphLevel::detect(set, |name| std::env::var(name).ok());
                self.theme = self.theme.clone().with_glyphs(level);
            }
            ("tui.indicator", toml::Value::String(mode)) => {
                if let Ok(mode) = mode.parse() {
                    tui.indicator = mode;
                }
            }
            ("tui.session_accent", toml::Value::Boolean(on)) => tui.session_accent = *on,
            ("tui.tool_style", toml::Value::String(style)) => {
                if let Ok(style) = style.parse() {
                    tui.tool_style = style;
                }
            }
            ("tui.input", toml::Value::String(shape)) => {
                if let Ok(shape) = shape.parse() {
                    tui.input = shape;
                }
            }
            ("tui.message_style", toml::Value::String(style)) => {
                if let Ok(style) = style.parse() {
                    tui.message_style = style;
                }
            }
            ("tui.redact", toml::Value::Boolean(on)) => tui.redact = *on,
            ("tui.popups", toml::Value::Boolean(on)) => tui.popups = *on,
            ("tui.mouse", toml::Value::Boolean(on)) => tui.mouse = *on,
            ("tui.complete_ignored", toml::Value::Boolean(on)) => {
                tui.complete_ignored = *on;
                // The file list of `@` is read again.
                self.load_files();
            }
            ("tui.queue_mode", toml::Value::String(mode)) => {
                if let Ok(mode) = mode.parse() {
                    tui.queue_mode = mode;
                }
            }
            ("tui.autocomplete", toml::Value::String(mode)) => {
                if let Ok(mode) = mode.parse() {
                    tui.autocomplete = mode;
                }
            }
            ("tui.predict_next", toml::Value::Boolean(on)) => {
                tui.predict_next = *on;
                if !*on {
                    self.predictor.cancel();
                }
            }
            ("tui.show_thinking", toml::Value::Boolean(on)) => self.set_show_thinking(*on),
            ("tui.expand_tools", toml::Value::Boolean(on)) => self.expand_tools = *on,
            ("editor.mode", toml::Value::String(mode)) => self.set_vim(mode == "vim"),
            ("editor.command", toml::Value::String(command)) => self.editor_command = command.clone(),
            ("editor.fold_paste_lines", toml::Value::Integer(lines)) => {
                self.fold_paste_lines = usize::try_from(*lines).unwrap_or(0);
            }
            ("editor.paste", toml::Value::String(mode)) => {
                if let Ok(mode) = mode.parse() {
                    self.paste_mode = mode;
                }
            }
            ("tui.favourites", toml::Value::Array(list)) => {
                self.favourites = list
                    .iter()
                    .filter_map(|spec| spec.as_str().map(str::to_string))
                    .collect();
            }
            (path, value) => {
                if let Some(key) = path.strip_prefix("statusline.") {
                    self.apply_statusline_setting(key, value);
                }
            }
        }
        self.restyle_calls();
        self.sync_ghost();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn focus_reports_after_a_split_esc_are_not_typed() {
        for report in ["[I", "[O", "[200~"] {
            let mut keys: std::collections::VecDeque<Event> =
                report.chars().map(|c| Event::Key(key_for(c))).collect();
            let (after, next) = read_after_esc(|| keys.pop_front());
            assert_eq!((after, next), (AfterEsc::Swallowed, None), "{report}");
        }
    }

    use super::*;

    fn typed(text: &str) -> VecDeque<Event> {
        text.chars().map(|c| Event::Key(key_for(c))).collect()
    }

    fn after_esc(text: &str) -> (AfterEsc, Option<Event>) {
        let mut events = typed(text);
        read_after_esc(|| events.pop_front())
    }

    #[test]
    fn a_kitty_shift_enter_after_esc_is_a_key_not_text() {
        let (after, rest) = after_esc("[13;2u");
        assert_eq!(
            after,
            AfterEsc::Report(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT))
        );
        assert_eq!(rest, None);
    }

    #[test]
    fn an_unknown_report_after_esc_is_swallowed() {
        assert_eq!(after_esc("[57358u").0, AfterEsc::Swallowed);
        assert_eq!(after_esc("[1;2X").0, AfterEsc::Swallowed);
    }

    #[test]
    fn esc_alone_and_esc_before_text_stay_keys() {
        assert_eq!(after_esc("").0, AfterEsc::Alone);
        assert_eq!(after_esc("hi").0, AfterEsc::Typed("h".into()));
        // A report cut short by a pause is typed, the way the terminal sent it.
        assert_eq!(after_esc("[13;").0, AfterEsc::Typed("[13;".into()));
    }

    #[test]
    fn a_key_that_does_not_type_ends_the_sequence_and_is_handed_back() {
        let mut events = typed("[1");
        let stop = Event::Key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        events.push_back(stop.clone());
        let (after, rest) = read_after_esc(|| events.pop_front());
        assert_eq!(after, AfterEsc::Typed("[1".into()));
        assert_eq!(rest, Some(stop));
    }

    #[test]
    fn an_esc_that_ends_a_burst_still_reads_the_key_report_behind_it() {
        // Text typed fast, then `shift+enter` as `ESC [ 13 ; 2 u`: the burst stops at the `esc`.
        let mut events = typed("hello");
        events.push_back(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        events.extend(typed("[13;2u"));
        let (text, ended_by) = read_burst_with('a', |_| events.pop_front());
        assert_eq!(text, "ahello");
        let esc = is_bare_esc(&ended_by.expect("the esc ends the burst")).expect("a bare esc");
        let (after, rest) = read_after_esc(|| events.pop_front());
        assert_eq!(rest, None);
        assert_eq!(
            keys_after_esc(esc, after),
            [KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)]
        );
        // An `esc` that is a key of its own stays one.
        assert_eq!(keys_after_esc(esc, AfterEsc::Alone), [esc]);
        // `esc` then text is both, in order.
        assert_eq!(
            keys_after_esc(esc, AfterEsc::Typed("Oh".into())),
            [esc, key_for('O'), key_for('h')]
        );
    }

    #[test]
    fn the_editor_is_the_setting_then_visual_then_editor_then_a_default() {
        let fallback = if cfg!(windows) { "notepad" } else { "vi" };
        assert_eq!(editor_command("", None, None), [fallback]);
        assert_eq!(
            editor_command("", Some("code --wait".into()), Some("nano".into())),
            ["code", "--wait"]
        );
        assert_eq!(editor_command("", None, Some("nano".into())), ["nano"]);
        assert_eq!(
            editor_command("hx -c 'my config'", Some("code".into()), None),
            ["hx", "-c", "my config"]
        );
        // Blank values are skipped, not run.
        assert_eq!(
            editor_command("  ", Some(String::new()), Some("vim".into())),
            ["vim"]
        );
    }

    #[test]
    fn a_paste_of_existing_absolute_paths_is_a_drop() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("notes.txt");
        let spaced = dir.path().join("my file.md");
        std::fs::write(&plain, "x").unwrap();
        std::fs::write(&spaced, "y").unwrap();
        let (plain_text, spaced_text) = (plain.to_string_lossy(), spaced.to_string_lossy());

        assert_eq!(dropped_files(&plain_text, None), Some(vec![plain.clone()]));
        assert_eq!(
            dropped_files(&format!("  {plain_text}\n"), None),
            Some(vec![plain.clone()])
        );
        // A path with spaces arrives bare, quoted, or with the other file beside it.
        assert_eq!(dropped_files(&spaced_text, None), Some(vec![spaced.clone()]));
        assert_eq!(
            dropped_files(&format!("\"{spaced_text}\" '{plain_text}'"), None),
            Some(vec![spaced.clone(), plain.clone()])
        );
        assert_eq!(
            dropped_files(&format!("{plain_text}\n\"{spaced_text}\""), None),
            Some(vec![plain.clone(), spaced.clone()])
        );
        // A file URL, with its spaces encoded.
        let url = format!(
            "file://{}{}",
            if cfg!(windows) { "/" } else { "" },
            spaced_text.replace('\\', "/").replace(' ', "%20")
        );
        assert_eq!(
            dropped_files(&url, None).map(|files| files.len()),
            Some(1),
            "{url}"
        );
        // The home directory, written the short way.
        assert_eq!(
            dropped_files("~/notes.txt", Some(dir.path())),
            Some(vec![dir.path().join("notes.txt")])
        );

        // Text is text: a missing file, a directory, a relative name, prose around a path.
        assert_eq!(dropped_files(&format!("{plain_text}.missing"), None), None);
        assert_eq!(dropped_files(&dir.path().to_string_lossy(), None), None);
        assert_eq!(dropped_files("notes.txt", None), None);
        assert_eq!(dropped_files(&format!("look at {plain_text}"), None), None);
        assert_eq!(dropped_files("", None), None);
    }

    #[test]
    fn pasted_paths_may_be_one_a_line_and_quoted() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("shot one.png");
        let second = dir.path().join("b.png");
        std::fs::write(&first, "x").unwrap();
        std::fs::write(&second, "y").unwrap();
        let (first_text, second_text) = (first.to_string_lossy(), second.to_string_lossy());
        let both = Some(vec![first.clone(), second.clone()]);

        // One a line, where a space (and on Windows a backslash) is part of the path.
        assert_eq!(
            dropped_files(&format!("{first_text}\n{second_text}\n"), None),
            both
        );
        assert_eq!(
            dropped_files(&format!("  \"{first_text}\"\r\n\n'{second_text}'"), None),
            both
        );
        // One quoted path, as "Copy as path" in Explorer writes it.
        assert_eq!(
            dropped_files(&format!("\"{first_text}\""), None),
            Some(vec![first.clone()])
        );
        // A line that is no file makes the whole paste text.
        assert_eq!(
            dropped_files(&format!("{first_text}\nand some words"), None),
            None
        );
        assert_eq!(unquoted(" 'a b' "), "a b");
        assert_eq!(unquoted("\"a b"), "\"a b");
    }

    #[test]
    fn windows_paths_are_found_under_mnt_in_wsl() {
        assert_eq!(
            wsl_path("C:\\Users\\me\\shot one.png"),
            Some(PathBuf::from("/mnt/c/Users/me/shot one.png"))
        );
        assert_eq!(
            wsl_path("d:/pics/a.png"),
            Some(PathBuf::from("/mnt/d/pics/a.png"))
        );
        for other in ["/home/me/a.png", "C:", "C:relative.png", "notes.txt", "1:\\a", ""] {
            assert_eq!(wsl_path(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_card_shows_format_size_and_file_size_and_goes_with_its_chip() {
        use base64::Engine as _;
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(40, 10)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let block = Block::Image {
            mime: "image/png".into(),
            data: base64::engine::general_purpose::STANDARD.encode(&png),
        };
        let mut editor = Editor::new();
        let first = editor.insert_atom(IMAGE);
        let second = editor.insert_atom(IMAGE);
        let attached = vec![(first, block.clone()), (second, block)];
        let cards = cards_for(&editor.atoms(), &attached);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[1].label, "Image #2");
        assert_eq!(cards[0].detail, "PNG 40x10 1 KB");
        // Deleting the first chip removes its card and renumbers the other.
        let cards = cards_for(&[second], &attached);
        assert_eq!((cards.len(), cards[0].label.as_str()), (1, "Image #1"));
    }

    fn image(name: &str) -> Block {
        Block::Image {
            mime: "image/png".to_string(),
            data: name.to_string(),
        }
    }

    #[test]
    fn the_chips_in_the_draft_say_which_images_go_and_in_which_order() {
        let mut editor = Editor::new();
        let mut attached = Vec::new();
        for name in ["one", "two", "three"] {
            attached.push((editor.insert_atom(IMAGE), image(name)));
            editor.insert_str(" ");
        }
        assert_eq!(editor.shown(), "[Image #1] [Image #2] [Image #3] ");
        assert_eq!(
            claim(&editor.atoms(), attached.clone()),
            [image("one"), image("two"), image("three")]
        );

        // The second chip is deleted, and a fourth image is put in front of the others.
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        editor.handle_key(&key(KeyCode::Home));
        for _ in 0..2 {
            editor.handle_key(&key(KeyCode::Right));
        }
        editor.handle_key(&key(KeyCode::Delete));
        editor.handle_key(&key(KeyCode::Home));
        attached.push((editor.insert_atom(IMAGE), image("four")));
        assert_eq!(editor.shown(), "[Image #1][Image #2]  [Image #3] ");
        assert_eq!(
            claim(&editor.atoms(), attached.clone()),
            [image("four"), image("one"), image("three")]
        );

        // A chip cut and pasted back twice sends its image twice; no chip, no image.
        editor.handle_key(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        editor.handle_key(&KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        editor.handle_key(&KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert_eq!(
            claim(&editor.atoms(), attached.clone()),
            [image("four"), image("four"), image("one"), image("three")]
        );
        editor.take();
        assert!(claim(&editor.atoms(), attached).is_empty());
    }

    #[test]
    fn queued_messages_go_one_at_a_time_or_all_together() {
        let queue = || {
            let mut queue = Queue::default();
            queue.push("look at [Image #1]".to_string(), vec![image("one")]);
            queue.push("then run the tests".to_string(), Vec::new());
            queue.push(
                "compare [Image #2] with [Image #1]".to_string(),
                vec![image("two"), image("three")],
            );
            queue
        };
        let mut one = queue();
        assert_eq!(
            one.next(QueueMode::One),
            Some(("look at [Image #1]".to_string(), vec![image("one")], Vec::new()))
        );
        assert_eq!(one.len(), 2);

        // Together they are one prompt, and each label still names one image.
        let mut all = queue();
        assert_eq!(
            all.next(QueueMode::All),
            Some((
                "look at [Image #1]\n\nthen run the tests\n\ncompare [Image #3] with [Image #2]".to_string(),
                vec![image("one"), image("two"), image("three")],
                Vec::new()
            ))
        );
        assert!(all.is_empty());
        assert_eq!(all.next(QueueMode::All), None);
    }

    #[test]
    fn a_queued_message_keeps_its_paste_tokens_until_it_is_sent() {
        let mut queue = Queue::default();
        queue.push_marked(
            "a [paste #1 +9 lines]".to_string(),
            Vec::new(),
            vec!["[paste #1 +9 lines]".to_string()],
        );
        queue.push_marked(
            "b [paste #1 +5 lines]".to_string(),
            Vec::new(),
            vec!["[paste #1 +5 lines]".to_string()],
        );
        let (_, _, tokens) = queue.next(QueueMode::All).unwrap();
        assert_eq!(tokens, ["[paste #1 +9 lines]", "[paste #1 +5 lines]"]);
    }

    #[test]
    fn a_draft_that_was_written_out_gets_its_images_back_by_their_labels() {
        let mut editor = Editor::new();
        let images = vec![image("one"), image("two"), image("three")];
        // As a queued message or the file of the external editor has it: the second label
        // was deleted and the other two changed places.
        let attached = reattach(&mut editor, "see [Image #3] before [Image #1]", images);
        assert_eq!(attached.len(), 2);
        // The numbers follow the places in the text; the images follow their chips.
        assert_eq!(editor.shown(), "see [Image #1] before [Image #2]");
        assert_eq!(claim(&editor.atoms(), attached), [image("three"), image("one")]);

        let attached = reattach(&mut editor, "no labels here", vec![image("one")]);
        assert!(attached.is_empty() && editor.atoms().is_empty());
        assert_eq!(editor.text(), "no labels here");
    }

    #[cfg(not(windows))]
    #[test]
    fn backslashes_escape_spaces_in_dropped_paths() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("my file.md");
        let other = dir.path().join("b.txt");
        std::fs::write(&spaced, "y").unwrap();
        std::fs::write(&other, "z").unwrap();
        let escaped = format!(
            "{} {}",
            spaced.to_string_lossy().replace(' ', "\\ "),
            other.to_string_lossy()
        );
        assert_eq!(dropped_files(&escaped, None), Some(vec![spaced, other]));
    }

    #[test]
    fn mentions_are_relative_inside_the_project_and_quoted_when_spaced() {
        let cwd = Path::new(if cfg!(windows) {
            "C:\\work\\proj"
        } else {
            "/work/proj"
        });
        assert_eq!(mention(&cwd.join("src").join("main.rs"), cwd), "@src/main.rs");
        assert_eq!(mention(&cwd.join("my notes.md"), cwd), "@\"my notes.md\"");
        let outside = Path::new(if cfg!(windows) {
            "D:\\other\\a.txt"
        } else {
            "/other/a.txt"
        });
        assert_eq!(
            mention(outside, cwd),
            format!("@{}", outside.to_string_lossy().replace('\\', "/"))
        );
    }

    #[test]
    fn thinking_steps_through_supported_levels_and_wraps() {
        use ThinkingLevel::{High, Low, Max, Medium, Minimal, Off, Xhigh};
        let supported = [Low, High];
        assert_eq!(next_thinking(Off, &supported), Low);
        assert_eq!(next_thinking(Low, &supported), High);
        assert_eq!(next_thinking(High, &supported), Off);
        // From a level the model does not have, the next one up that it has.
        assert_eq!(next_thinking(Medium, &supported), High);
        assert_eq!(next_thinking(Max, &supported), Off);
        // A model that lists nothing gets every level.
        let mut level = Off;
        let mut seen = Vec::new();
        for _ in 0..7 {
            level = next_thinking(level, &[]);
            seen.push(level);
        }
        assert_eq!(seen, [Minimal, Low, Medium, High, Xhigh, Max, Off]);
    }

    #[test]
    fn the_cycle_is_stepped_both_ways_and_entered_from_its_ends() {
        assert_eq!(step(3, Some(0), true), Some(1));
        assert_eq!(step(3, Some(2), true), Some(0));
        assert_eq!(step(3, Some(0), false), Some(2));
        assert_eq!(step(3, Some(1), false), Some(0));
        // From a model that is not in the cycle, the cycle is entered at an end.
        assert_eq!(step(3, None, true), Some(0));
        assert_eq!(step(3, None, false), Some(2));
        // One entry is where the lead already is, or is gone to.
        assert_eq!(step(1, Some(0), true), Some(0));
        assert_eq!(step(1, None, false), Some(0));
        assert_eq!(step(0, None, true), None);
    }

    #[test]
    fn a_favourite_is_added_to_what_the_file_holds_or_taken_out_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        assert_eq!(saved_favourites(&file), Vec::<String>::new());
        std::fs::write(&file, "[tui]\ntheme = \"light\"\n").unwrap();
        assert_eq!(saved_favourites(&file), Vec::<String>::new());
        std::fs::write(&file, "[tui]\nfavourites = [\"@default\", \"mock/a\"]\n").unwrap();
        let saved = saved_favourites(&file);
        assert_eq!(saved, ["@default", "mock/a"]);
        let changed = |spec: &str, change| favourites_changed(saved.clone(), spec, change);
        assert_eq!(
            changed("mock/b", FavouriteChange::Add),
            ["@default", "mock/a", "mock/b"]
        );
        assert_eq!(changed("@default", FavouriteChange::Remove), ["mock/a"]);
        // What this run alone steps through (`--models`) is not what the file holds.
        assert_eq!(changed("mock/a", FavouriteChange::Add), ["@default", "mock/a"]);
        assert_eq!(changed("mock/z", FavouriteChange::Remove), ["@default", "mock/a"]);
        // An entry moves a place at a time, and not past the ends.
        assert_eq!(
            changed("mock/a", FavouriteChange::Earlier),
            ["mock/a", "@default"]
        );
        assert_eq!(changed("mock/a", FavouriteChange::Later), ["@default", "mock/a"]);
        assert_eq!(
            changed("@default", FavouriteChange::Earlier),
            ["@default", "mock/a"]
        );
        assert_eq!(changed("mock/z", FavouriteChange::Later), ["@default", "mock/a"]);
    }

    #[test]
    fn a_burst_of_keys_is_a_paste_unless_it_reads_like_typing() {
        // A few keys that queued up, and a short line with enter at its end, were typed.
        assert!(!is_paste("ab"));
        assert!(!is_paste("yes\n"));
        assert!(!is_paste("cargo test --workspace\n"));
        // Text without enter, several lines, or a long line were pasted.
        assert!(is_paste("C:\\Users\\me\\a.png"));
        assert!(is_paste("one\ntwo\n"));
        assert!(is_paste("one\ntwo"));
        assert!(is_paste(&format!("{}\n", "x".repeat(40))));

        let press = |code, modifiers| KeyEvent::new(code, modifiers);
        assert_eq!(
            typed_char(&press(KeyCode::Char('a'), KeyModifiers::NONE)),
            Some('a')
        );
        assert_eq!(
            typed_char(&press(KeyCode::Char('A'), KeyModifiers::SHIFT)),
            Some('A')
        );
        assert_eq!(
            typed_char(&press(
                KeyCode::Char('@'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            Some('@'),
            "AltGr characters are text"
        );
        assert_eq!(typed_char(&press(KeyCode::Enter, KeyModifiers::NONE)), Some('\n'));
        assert_eq!(
            typed_char(&press(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(typed_char(&press(KeyCode::Enter, KeyModifiers::ALT)), None);
        assert_eq!(typed_char(&press(KeyCode::Up, KeyModifiers::NONE)), None);
        let release = KeyEvent::new_with_kind(KeyCode::Char('a'), KeyModifiers::NONE, KeyEventKind::Release);
        assert_eq!(typed_char(&release), None);
        assert_eq!(key_for('\n').code, KeyCode::Enter);
        assert_eq!(key_for('x').code, KeyCode::Char('x'));
    }

    #[test]
    fn a_lone_release_of_ctrl_v_is_the_paste_windows_terminal_kept() {
        use std::time::Duration;
        let ctrl_v =
            |modifiers| KeyEvent::new_with_kind(KeyCode::Char('v'), modifiers, KeyEventKind::Release);
        assert!(is_paste_key(&ctrl_v(KeyModifiers::CONTROL)));
        assert!(is_paste_key(&ctrl_v(KeyModifiers::CONTROL | KeyModifiers::SHIFT)));
        assert!(!is_paste_key(&ctrl_v(KeyModifiers::ALT)));
        assert!(!is_paste_key(&ctrl_v(KeyModifiers::CONTROL | KeyModifiers::ALT)));
        assert!(!is_paste_key(&ctrl_v(KeyModifiers::NONE)));

        // With only an image on the clipboard the terminal sends the release and nothing else.
        assert!(press_was_kept(false, None));
        assert!(press_was_kept(false, Some(Duration::from_secs(3))));
        // The release that ends a paste of text follows the pasted keys at once.
        assert!(!press_was_kept(false, Some(Duration::from_millis(5))));
        // A terminal that lets the key through sends its press first: that was the paste.
        assert!(!press_was_kept(true, None));
    }
}
