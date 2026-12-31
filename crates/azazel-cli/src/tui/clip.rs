//! Copying to the clipboard: through tmux inside tmux, else the system clipboard where there is
//! one, the terminal's own (OSC 52) over SSH or when that fails. Also `/copy`.
//!
//! On Linux a clipboard is only held for as long as a process serves it, so `wl-copy` or `xclip`
//! is preferred (each leaves a process behind that does), with fixed arguments and the text on
//! stdin. Without them this process serves it and keeps its clipboard until the UI ends.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use azazel_ai::Role as MessageRole;
use azazel_core::EntryKind;
use azazel_tui::SelectItem;
use azazel_tui::components::pager::code_blocks;
use base64::Engine;

use super::overlay::{Action, Overlay};
use super::{Tui, first_line};

/// The escape sequence that asks the terminal to put `text` on the clipboard. Inside tmux it is
/// wrapped so that tmux passes it on to the terminal outside.
pub(super) fn osc52(text: &str, tmux: bool) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    let sequence = format!("\x1b]52;c;{encoded}\x07");
    if tmux {
        // Pass-through: every escape inside is doubled.
        format!("\x1bPtmux;{}\x1b\\", sequence.replace('\x1b', "\x1b\x1b"))
    } else {
        sequence
    }
}

/// Hands `text` to tmux as its newest buffer; with `-w` tmux also passes it on to the clipboard
/// of the terminal it runs in.
fn tmux_load(text: &str) -> bool {
    let Ok(mut child) = Command::new("tmux")
        .args(["load-buffer", "-w", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|status| status.success()) && written
}

/// One way to a clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Tmux,
    WlCopy,
    Xclip,
    /// The system clipboard, reached from this process. On Linux that is the X11 one.
    System,
    /// OSC 52.
    Terminal,
}

/// The ways to try, best first, given which environment variables are set.
fn routes(set: impl Fn(&str) -> bool, linux: bool) -> Vec<Route> {
    let mut routes = Vec::new();
    if set("TMUX") {
        routes.push(Route::Tmux);
    }
    // Over SSH the system clipboard is the remote machine's, not the one the person pastes from.
    if !["SSH_CONNECTION", "SSH_TTY", "SSH_CLIENT"].into_iter().any(&set) {
        if linux && set("WAYLAND_DISPLAY") {
            routes.push(Route::WlCopy);
        }
        if linux && set("DISPLAY") {
            routes.push(Route::Xclip);
        }
        routes.push(Route::System);
    }
    routes.push(Route::Terminal);
    routes
}

/// Tries `routes` in turn with `send` and says where the text went.
fn deliver(routes: &[Route], mut send: impl FnMut(Route) -> bool) -> &'static str {
    // Under Wayland the X11 clipboard is XWayland's, which the compositor need not pass on: it
    // is filled, but the terminal is asked as well and is what the answer names.
    let wayland = routes.contains(&Route::WlCopy);
    let mut x11_filled = false;
    for &route in routes {
        let x11 = matches!(route, Route::Xclip | Route::System);
        if (x11 && x11_filled) || !send(route) {
            continue;
        }
        match route {
            Route::Tmux => return "the tmux buffer and the clipboard",
            Route::Xclip | Route::System if wayland => x11_filled = true,
            Route::WlCopy | Route::Xclip | Route::System => return "the clipboard",
            Route::Terminal => break,
        }
    }
    if wayland {
        "the terminal's clipboard (if it does not paste, install wl-clipboard)"
    } else {
        "the terminal's clipboard"
    }
}

/// How long a clipboard program has to take the text.
const PROGRAM_LIMIT: Duration = Duration::from_secs(2);

/// Runs `command` with `text` on its stdin and says whether it took it within `limit`.
///
/// `wl-copy` and `xclip` leave a child behind that serves the clipboard: it gets no pipe of ours
/// to hold open, and a process group of its own so that closing the terminal does not end it.
fn feed(mut command: Command, text: &str, limit: Duration) -> bool {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let Some(mut stdin) = child.stdin.take() else {
        return false;
    };
    // Written from a thread: a program that does not read must not hold up the UI.
    let text = text.as_bytes().to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&text).is_ok());
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if writer.is_finished() => {
                return status.success() && writer.join().unwrap_or(false);
            }
            Err(_) => return false,
            _ if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn program(name: &str, args: &[&str], text: &str) -> bool {
    let mut command = Command::new(name);
    command.args(args);
    feed(command, text, PROGRAM_LIMIT)
}

/// The clipboard this process serves on Linux, where dropping it gives the text up.
static HELD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

fn system(text: &str) -> bool {
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text))
            .is_ok();
    }
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    if held.is_none() {
        *held = arboard::Clipboard::new().ok();
    }
    held.as_mut()
        .is_some_and(|clipboard| clipboard.set_text(text).is_ok())
}

/// Lets go of the held clipboard as the UI ends, which is when a clipboard manager, where one
/// runs, is asked to take the text over.
pub(super) fn release() {
    HELD.lock().unwrap_or_else(PoisonError::into_inner).take();
}

/// Puts `text` on the clipboard and says which one: tmux's (which passes it on), the system's,
/// or the terminal's.
pub(super) fn copy(text: &str, out: &mut impl Write) -> &'static str {
    let routes = routes(
        |name| std::env::var_os(name).is_some(),
        cfg!(all(unix, not(target_os = "macos"))),
    );
    deliver(&routes, |route| match route {
        Route::Tmux => tmux_load(text),
        Route::WlCopy => program("wl-copy", &["--type", "text/plain"], text),
        Route::Xclip => program("xclip", &["-selection", "clipboard", "-in"], text),
        Route::System => system(text),
        Route::Terminal => {
            let _ = out.write_all(osc52(text, routes.contains(&Route::Tmux)).as_bytes());
            let _ = out.flush();
            true
        }
    })
}

/// How much was copied, for the confirmation.
pub(super) fn size(text: &str) -> String {
    match text.lines().count() {
        0 | 1 => format!("{} characters", text.chars().count()),
        lines => format!("{lines} lines"),
    }
}

/// The last `count` of `sections` as one text, a blank line between them; `None` when there is
/// none.
fn last_sections(sections: &[String], count: usize) -> Option<String> {
    let from = sections.len().saturating_sub(count);
    let text = sections[from..].join("\n");
    (!text.is_empty()).then(|| text.trim_end().to_string())
}

impl Tui {
    pub(super) fn copy_text(&mut self, text: &str, what: &str) {
        let how = copy(text, self.renderer.get_mut());
        self.info(&format!("copied {what} ({}) to {how}", size(text)));
    }

    /// The agent's replies on the current branch, newest first, as Markdown.
    fn replies(&self) -> Vec<String> {
        self.session.with_branch(|branch| {
            branch
                .iter()
                .rev()
                .filter_map(|entry| match &entry.kind {
                    EntryKind::Message { message } if message.role == MessageRole::Assistant => {
                        Some(message.text().trim().to_string()).filter(|text| !text.is_empty())
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// `/copy last <n>`: the last `n` messages of the conversation, yours and the agent's, as
    /// the Markdown `/export` writes.
    fn copy_last(&mut self, count: &str) {
        let Some(count) = count.trim().parse::<usize>().ok().filter(|count| *count >= 1) else {
            return self.fail("usage: /copy last <n> for the last n messages, yours and the agent's");
        };
        let sections = crate::export::sections(&self.session);
        let Some(text) = last_sections(&sections, count) else {
            return self.info("there is no message to copy yet");
        };
        let what = match count.min(sections.len()) {
            1 => "the last message".to_string(),
            taken => format!("the last {taken} messages"),
        };
        self.copy_text(&text, &what);
    }

    /// `/copy`: the last reply; `/copy <n>`: the n-th reply from the end; `/copy code`: one of
    /// the last reply's code blocks; `/copy last <n>`: the last n messages.
    pub(super) fn copy_command(&mut self, args: &str) {
        if let Some(count) = args.strip_prefix("last") {
            return self.copy_last(count);
        }
        let replies = self.replies();
        let Some(last) = replies.first() else {
            return self.info("there is no reply to copy yet");
        };
        match args {
            "" => {
                let text = last.clone();
                self.copy_text(&text, "the last reply");
            }
            "code" => {
                let mut blocks = code_blocks(last);
                match blocks.len() {
                    0 => self.info("the last reply has no code block"),
                    1 => {
                        let block = blocks.remove(0);
                        self.copy_text(&block, "the code block");
                    }
                    _ => {
                        let items = blocks
                            .iter()
                            .map(|block| SelectItem::new(first_line(block), size(block)))
                            .collect();
                        self.overlay = Some(Overlay::select(
                            "Copy which code block?",
                            Vec::new(),
                            items,
                            false,
                            Action::CopyCode(blocks),
                        ));
                    }
                }
            }
            number => match number.parse::<usize>() {
                Ok(n) if n >= 1 => match replies.get(n - 1) {
                    Some(reply) => {
                        let text = reply.clone();
                        self.copy_text(&text, &format!("reply {n} from the end"));
                    }
                    None => self.fail(&format!("this conversation has {} replies", replies.len())),
                },
                _ => self.fail(
                    "usage: /copy, /copy code, /copy <n> for the n-th reply from the end, or /copy last <n> for \
                     the last n messages",
                ),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_routes_follow_the_environment() {
        use Route::*;
        let on = |names: &[&str], linux| routes(|name| names.contains(&name), linux);
        assert_eq!(
            on(&["WAYLAND_DISPLAY", "DISPLAY"], true),
            [WlCopy, Xclip, System, Terminal]
        );
        assert_eq!(on(&["DISPLAY"], true), [Xclip, System, Terminal]);
        assert_eq!(on(&[], true), [System, Terminal]);
        assert_eq!(on(&["DISPLAY", "SSH_TTY"], true), [Terminal]);
        assert_eq!(on(&["TMUX", "SSH_CONNECTION"], true), [Tmux, Terminal]);
        // Windows and macOS have no use for the Linux programs, whatever is set.
        assert_eq!(on(&["WAYLAND_DISPLAY", "DISPLAY"], false), [System, Terminal]);
    }

    #[test]
    fn the_x11_clipboard_alone_is_not_claimed_under_wayland() {
        use Route::*;
        let wayland = [WlCopy, Xclip, System, Terminal];
        let run = |routes: &[Route], works: &[Route]| {
            let mut tried = Vec::new();
            let how = deliver(routes, |route| {
                tried.push(route);
                works.contains(&route)
            });
            (how, tried)
        };
        assert_eq!(run(&wayland, &[WlCopy]), ("the clipboard", vec![WlCopy]));
        let (how, tried) = run(&wayland, &[Xclip, System, Terminal]);
        assert!(how.starts_with("the terminal's clipboard"), "{how}");
        assert_eq!(tried, [WlCopy, Xclip, Terminal]);
        assert_eq!(
            run(&[Xclip, System, Terminal], &[System]),
            ("the clipboard", vec![Xclip, System])
        );
    }

    /// The stand-in `wl-copy`, found through `PATH`, leaves a child behind as the real one does.
    #[cfg(unix)]
    #[test]
    fn a_clipboard_program_gets_the_text_on_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let taken = dir.path().join("taken");
        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fake-clip");
        let path = std::env::join_paths([fixtures.as_path(), "/usr/bin".as_ref(), "/bin".as_ref()]).unwrap();
        let fake = |out: &std::path::Path| {
            let mut command = Command::new("wl-copy");
            command.env("PATH", &path).env("FAKE_CLIP_OUT", out);
            command
        };
        // More than a pipe holds, and nothing a shell may read into.
        let text = "$(touch never) `x` -- \n\u{e9}\n".repeat(10_000);
        assert!(feed(fake(&taken), &text, Duration::from_secs(10)));
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), text);
        // One that fails, one that hangs without reading, and one that is not there.
        assert!(!feed(fake(dir.path()), "text", Duration::from_secs(10)));
        let mut hangs = fake(&taken);
        hangs.env("FAKE_CLIP_HANG", "1");
        assert!(!feed(hangs, &text, Duration::from_millis(200)));
        assert!(!feed(
            Command::new(dir.path().join("missing")),
            "text",
            Duration::from_secs(1)
        ));
    }

    #[test]
    fn the_last_messages_are_copied_as_the_export_writes_them() {
        use azazel_ai::{Block, Message};
        let dir = tempfile::tempdir().unwrap();
        let store = azazel_core::SessionStore::create(dir.path(), dir.path(), None).unwrap();
        let say = |message: Message| drop(store.append(EntryKind::Message { message }));
        let assistant = |text: &str| Message {
            role: MessageRole::Assistant,
            content: vec![Block::text(text)],
            meta: None,
        };
        say(Message::user("first question"));
        let mut reply = assistant("Looking.");
        reply.content.push(Block::ToolCall {
            id: "c1".into(),
            name: "read".into(),
            input: serde_json::json!({ "path": "a.txt" }),
            signature: None,
        });
        say(reply);
        say(Message::tool(vec![Block::tool_result("c1", "contents", false)]));
        say(assistant("It says hello."));
        say(Message::user("thanks"));

        let sections = crate::export::sections(&store);
        // A tool result is no message of its own: the two before it and the two after count.
        assert_eq!(sections.len(), 4);
        assert_eq!(
            last_sections(&sections, 2).unwrap(),
            "## Assistant\n\nIt says hello.\n\n## You\n\nthanks"
        );
        assert_eq!(
            last_sections(&sections, 3).unwrap(),
            "## Assistant\n\nLooking.\n- `read` a.txt\n\n## Assistant\n\nIt says hello.\n\n## You\n\nthanks"
        );
        // Asking for more than there is gives everything.
        assert!(
            last_sections(&sections, 99)
                .unwrap()
                .starts_with("## You\n\nfirst question")
        );
        assert_eq!(last_sections(&[], 3), None);
    }
}
