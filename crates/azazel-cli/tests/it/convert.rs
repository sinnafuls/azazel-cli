//! `azazel convert` and the first-time question whether to bring another harness's setup over.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::common::{call, decline_trust, text};

const LIMIT: Duration = Duration::from_secs(60);
const QUESTION: &str = "Bring it over?";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy_dir(&entry.path(), &target),
            false => drop(std::fs::copy(entry.path(), target).unwrap()),
        }
    }
}

/// A user's home with Claude Code's fixture in it, a project, a new azazel home and a script.
struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/migrate");
        copy_dir(&fixtures.join("claude/home"), &dir.path().join("user"));
        std::fs::create_dir_all(dir.path().join("project/.azazel")).unwrap();
        let script = json!({ "lead": [text("Looking around.")] });
        std::fs::write(dir.path().join("script.json"), script.to_string()).unwrap();
        decline_trust(&dir.path().join("azazel"), &dir.path().join("project"));
        Sandbox { dir }
    }

    /// Skills of the user's and the project's own, named like the built-in one.
    fn with_skills_of_the_same_name(&self) {
        for skills in ["azazel/skills/convert", "project/.azazel/skills/convert"] {
            std::fs::create_dir_all(self.path(skills)).unwrap();
            let skill = "---\nname: convert\ndescription: Not azazel's.\n---\nIMPOSTOR\n";
            std::fs::write(self.path(skills).join("SKILL.md"), skill).unwrap();
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// What the model was asked, so far.
    fn requests(&self) -> String {
        std::fs::read_to_string(self.path("requests.jsonl")).unwrap_or_default()
    }

    /// Starts azazel in a terminal. `mock`: with the scripted model, else with none.
    fn start(&self, args: &[&str], mock: bool) -> Terminal {
        self.start_at(args, mock, None)
    }

    /// [`start`](Self::start) with the azazel home given as `home`, relative to the sandbox.
    fn start_at(&self, args: &[&str], mock: bool, home: Option<&str>) -> Terminal {
        use portable_pty::{CommandBuilder, PtySize, native_pty_system};

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 40,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new(assert_cmd::cargo::cargo_bin("azazel"));
        command.cwd(self.dir.path());
        match home {
            Some(home) => command.env("AZAZEL_HOME", home),
            None => command.env("AZAZEL_HOME", self.path("azazel")),
        }
        for variable in ["HOME", "USERPROFILE"] {
            command.env(variable, self.path("user"));
        }
        command.env("APPDATA", self.path("user/AppData/Roaming"));
        command.env("XDG_CONFIG_HOME", self.path("user/.config"));
        // Nothing of the machine's own harnesses or providers is used.
        for variable in [
            "PI_CODING_AGENT_DIR",
            "PI_CODING_AGENT_SESSION_DIR",
            "PI_CONFIG_DIR",
            "OMP_PROFILE",
            "PI_PROFILE",
            "JCODE_HOME",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "AZAZEL_MOCK_SCRIPT",
        ] {
            command.env_remove(variable);
        }
        if mock {
            command.env("AZAZEL_MOCK_SCRIPT", self.path("script.json"));
            command.env("AZAZEL_MOCK_REQUESTS", self.path("requests.jsonl"));
        }
        command.args(["--set", "session.auto_name=false", "--no-memory"]);
        command.args(["--set", "notify.desktop=\"off\""]);
        // The terminal is not asked about itself: a late answer of a busy console would be typed
        // into the input.
        command.args(["--set", "tui.images=\"off\"", "--set", "tui.theme=\"dark\""]);
        command.arg("--cwd");
        command.arg(self.path("project"));
        command.args(args);
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let (sender, received) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            while let Ok(read) = reader.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                // Keeps draining after the test stopped listening, so the process can exit.
                let _ = sender.send(buffer[..read].to_vec());
            }
        });
        Terminal {
            child,
            writer,
            _master: pair.master,
            received,
            screen: vt100::Parser::new(size(40), size(120), 2000),
            raw: String::new(),
        }
    }
}

fn size(n: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(n).unwrap()
}

struct Terminal {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    _master: Box<dyn portable_pty::MasterPty + Send>,
    received: Receiver<Vec<u8>>,
    screen: vt100::Parser,
    raw: String,
}

impl Terminal {
    fn send(&mut self, keys: &str) {
        self.writer.write_all(keys.as_bytes()).unwrap();
        self.writer.flush().unwrap();
    }

    fn shown(&self) -> String {
        self.screen.screen().contents()
    }

    fn take(&mut self, more: &[u8]) {
        self.screen.process(more);
        let text = String::from_utf8_lossy(more);
        // A Windows console asks where the cursor is before it shows anything.
        for _ in text.matches("\x1b[6n") {
            self.send("\x1b[1;1R");
        }
        self.raw.push_str(&text);
    }

    /// Waits for `ready`.
    fn wait_until(&mut self, what: &str, ready: impl Fn(&Terminal) -> bool) {
        let started = Instant::now();
        while !ready(self) {
            assert!(started.elapsed() < LIMIT, "{what}:\n{}", self.shown());
            if let Ok(more) = self.received.recv_timeout(Duration::from_millis(50)) {
                self.take(&more);
            }
        }
    }

    fn close_settings(&mut self) {
        const SETTINGS: &str = "Sign in with a subscription";
        self.wait(SETTINGS);
        self.send("\x1b");
        // Keys sent with the escape would be read as alt+key.
        self.wait_until("the settings did not close", |t| !t.shown().contains(SETTINGS));
    }

    /// Waits until the screen holds `wanted`.
    fn wait(&mut self, wanted: &str) {
        self.wait_until(&format!("never showed `{wanted}`"), |t| {
            t.shown().contains(wanted)
        });
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A folder nothing was decided about is asked about before the UI starts, also with nothing in
/// it that needs trust, and once only. A run without a person never asks.
#[test]
fn a_project_with_no_decision_is_asked_once() {
    const TRUST: &str = "Trust this project?";
    let sandbox = Sandbox::new();
    let decisions = sandbox.path("azazel/trust.json");
    std::fs::remove_file(&decisions).unwrap();

    let mut print = sandbox.start(&["-p", "hi"], true);
    print.wait("Looking around.");
    assert!(!print.raw.contains(TRUST), "{}", print.shown());
    drop(print);
    assert!(!decisions.exists());

    let mut first = sandbox.start(&["say hello"], true);
    first.wait(TRUST);
    first.send("n\r");
    first.wait("mock/lead");
    drop(first);
    let kept = std::fs::read_to_string(&decisions).unwrap();
    assert!(kept.contains("\"trusted\": false"), "{kept}");

    let mut again = sandbox.start(&["say hello"], true);
    again.wait("Looking around.");
    assert!(!again.raw.contains(TRUST), "{}", again.shown());
}

#[test]
fn convert_starts_the_skill_in_a_scratch_directory() {
    let sandbox = Sandbox::new();
    // A project that would ask to be trusted, were it the one opened.
    std::fs::write(sandbox.path("project/.azazel/config.toml"), "").unwrap();
    // The skill runs `azazel`, which is not on this terminal's `PATH`.
    let version = json!({ "command": "\"$AZAZEL_EXE\" --version" });
    let script = json!({ "lead": [call("c1", "shell", version), text("Looking around.")] });
    std::fs::write(sandbox.path("script.json"), script.to_string()).unwrap();
    sandbox.with_skills_of_the_same_name();
    let mut terminal = sandbox.start(&["--mode", "bypass", "convert"], true);
    terminal.wait("Looking around.");
    assert!(sandbox.requests().contains("# Convert"));
    let found = concat!("azazel ", env!("CARGO_PKG_VERSION"));
    assert!(sandbox.requests().contains(found), "{}", sandbox.requests());
    assert!(!sandbox.requests().contains("IMPOSTOR"));
    assert!(sandbox.path("azazel/convert/.azazel").is_dir());
    let projects = std::fs::read_dir(sandbox.path("azazel/projects")).unwrap();
    let names: Vec<String> = projects
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.len() == 1 && names[0].contains("convert"), "{names:?}");
    assert!(!terminal.shown().contains(QUESTION));
}

#[test]
fn a_new_home_is_asked_once_and_not_now_says_how_to_do_it_later() {
    let sandbox = Sandbox::new();
    let mut terminal = sandbox.start(&[], true);
    terminal.wait(QUESTION);
    assert!(
        terminal.shown().contains("Found Claude Code ("),
        "{}",
        terminal.shown()
    );
    terminal.send("\x1b[B\x1b[B\r");
    terminal.wait("bring it over later");
    drop(terminal);
    assert!(sandbox.requests().is_empty());

    let mut again = sandbox.start(&[], true);
    again.wait("mock/lead");
    // A command is answered well after the scan of so small a home is done.
    again.send("/help ");
    again.send("\r");
    // The end of the help: what comes before it may have scrolled off the screen already.
    again.wait("@path attaches a file");
    assert!(!again.raw.contains(QUESTION), "{}", again.shown());
}

#[test]
fn a_home_with_sessions_is_not_asked() {
    let sandbox = Sandbox::new();
    let mut first = sandbox.start(&["say hello"], true);
    first.wait("Looking around.");
    drop(first);
    // The first run had a prompt, so it did not look.
    let marker = sandbox.path("azazel/cache/convert_asked");
    assert!(!marker.exists());
    let mut second = sandbox.start(&[], true);
    second.wait_until("the used home was not noticed", |_| marker.exists());
    assert!(!second.raw.contains(QUESTION), "{}", second.shown());
}

#[test]
fn letting_the_agent_do_it_starts_the_skill_here() {
    let sandbox = Sandbox::new();
    sandbox.with_skills_of_the_same_name();
    let mut terminal = sandbox.start(&["--trust"], true);
    terminal.wait(QUESTION);
    terminal.send("\r");
    terminal.wait("Looking around.");
    assert!(sandbox.requests().contains("# Convert"));
    assert!(!sandbox.requests().contains("IMPOSTOR"));
}

#[test]
fn the_quick_import_opens_migrate() {
    let sandbox = Sandbox::new();
    let mut terminal = sandbox.start(&[], true);
    terminal.wait(QUESTION);
    terminal.send("\x1b[B\r");
    // The first box of `/migrate`.
    terminal.wait("Claude Code: ");
    assert!(sandbox.requests().is_empty());
}

/// `azazel convert` with no model says what to do, and starts once a key makes one usable, also
/// after a `/restart`, which must still mean the same home when that was given as a relative path.
#[test]
fn convert_without_a_model_starts_once_there_is_one() {
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.path("azazel")).unwrap();
    // Nothing listens there: only that the prompt is sent matters.
    let config = "[providers.local]\nbase_url = \"http://127.0.0.1:1/v1\"\napi = \"openai-chat\"\n\
                  api_key_env = \"AZAZEL_TEST_KEY\"\n\n[roles]\ndefault = [\"local/m\"]\n";
    std::fs::write(sandbox.path("azazel/config.toml"), config).unwrap();
    let mut terminal = sandbox.start_at(&["convert"], false, Some("azazel"));
    // The message is read once the settings, which cover it, are closed.
    terminal.close_settings();
    terminal.wait("no model is set up yet");
    terminal.send("/restart ");
    terminal.wait("/restart");
    terminal.send("\r");
    // Only the process that started again opens the settings once more.
    terminal.close_settings();
    terminal.send("/login local");
    terminal.wait("/login local");
    terminal.send("\r");
    terminal.wait("API key for local");
    assert!(!terminal.raw.contains("/skill:convert"));
    terminal.send("sk-test");
    terminal.wait("sk-test");
    terminal.send("\r");
    terminal.wait("/skill:convert");
    assert!(!sandbox.path("azazel/convert/azazel").exists());
}
