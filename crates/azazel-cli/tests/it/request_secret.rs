//! `request_secret`: what the user types into the form reaches the dotenv file and nothing else,
//! against the real binary and the scripted provider.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::common::{call, git, lines_of, stop_background_hosts, text};

const LIMIT: Duration = Duration::from_secs(60);

/// A value made at run time, so that nothing that looks like a secret is written down and no
/// detector knows it by its shape.
fn marker(name: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("marker-{name}-{nanos:x}")
}

fn form(path: &str) -> Value {
    json!({
        "path": path,
        "purpose": "Call the billing API",
        "secrets": [{ "name": "FIXTURE_A", "description": "the first" }, { "name": "FIXTURE_B" }]
    })
}

struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new(lead: Vec<Value>) -> Sandbox {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        std::fs::create_dir_all(dir.path().join("project")).unwrap();
        git(&dir.path().join("project"), &["init", "--quiet"]);
        std::fs::write(
            dir.path().join("script.json"),
            json!({ "lead": lead }).to_string(),
        )
        .unwrap();
        Sandbox { dir }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join("project").join(name)
    }

    fn azazel(&self, args: &[&str]) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("azazel"));
        command
            .env("AZAZEL_HOME", self.dir.path().join("home"))
            .env("AZAZEL_MOCK_SCRIPT", self.dir.path().join("script.json"))
            .env("AZAZEL_MOCK_REQUESTS", self.dir.path().join("requests.jsonl"))
            .args(["--set", "session.auto_name=false", "--no-memory"])
            .args(["--set", "notify.desktop=\"off\""])
            // Only the values of the form are hidden, not what the detector would find anyway.
            .args(["--set", "tools.redact_output=false"])
            .arg("--cwd")
            .arg(self.dir.path().join("project"))
            .args(args);
        command
    }

    /// Every file of the sandbox that holds one of `values`, the objects of the git
    /// repositories (checkpoints among them) inflated.
    fn holding(&self, values: &[&str]) -> Vec<String> {
        fn walk(dir: &Path, values: &[&str], found: &mut Vec<String>) {
            if dir.join("objects").is_dir() && dir.join("HEAD").is_file() {
                let objects = Command::new("git")
                    .arg("--git-dir")
                    .arg(dir)
                    .args(["cat-file", "--batch-all-objects", "--batch"])
                    .output()
                    .unwrap();
                assert!(objects.status.success(), "{}", dir.display());
                let objects = String::from_utf8_lossy(&objects.stdout);
                if values.iter().any(|value| objects.contains(value)) {
                    found.push(format!("git objects of {}", dir.display()));
                }
            }
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, values, found);
                } else if let Ok(bytes) = std::fs::read(&path) {
                    let content = String::from_utf8_lossy(&bytes);
                    if values.iter().any(|value| content.contains(value)) {
                        found.push(path.file_name().unwrap().to_string_lossy().into_owned());
                    }
                }
            }
        }
        let mut found = Vec::new();
        walk(self.dir.path(), values, &mut found);
        found
    }

    fn requests(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("requests.jsonl")).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        stop_background_hosts(&self.dir.path().join("home"));
    }
}

/// A client of `azazel rpc`, keeping every line it was sent.
struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: String,
}

impl Client {
    fn start(sandbox: &Sandbox, args: &[&str]) -> Client {
        let mut child = sandbox
            .azazel(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        Client {
            stdin: child.stdin.take(),
            lines: lines_of(child.stdout.take().unwrap()),
            child,
            seen: String::new(),
        }
    }

    fn send(&mut self, command: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{command}").unwrap();
    }

    fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let line = self.lines.recv_timeout(LIMIT).unwrap_or_else(|_| {
                panic!("the awaited line never came; so far:\n{}", self.seen);
            });
            self.seen.push_str(&line);
            self.seen.push('\n');
            let line: Value = serde_json::from_str(&line).unwrap();
            if wanted(&line) {
                return line;
            }
        }
    }

    fn asked(&mut self) -> Value {
        self.until(|line| line["type"] == "ui_request" && line["kind"] == "secrets")
    }

    fn answer(&mut self, request: &Value, value: Value) {
        self.send(json!({ "type": "ui_response", "request_id": request["request_id"], "value": value }));
    }

    fn result_of(&mut self, call: &str) -> Value {
        self.until(|line| line["type"] == "tool_end" && line["call_id"] == call)["output"].clone()
    }

    fn idle(&mut self) {
        self.until(|line| line["type"] == "idle");
    }

    fn finish(mut self) -> String {
        drop(self.stdin.take());
        assert!(self.child.wait().unwrap().success());
        while let Ok(line) = self.lines.recv_timeout(LIMIT) {
            self.seen.push_str(&line);
        }
        self.seen
    }
}

#[test]
fn a_value_reaches_the_dotenv_file_and_nothing_else_even_when_a_tool_repeats_it() {
    let sandbox = Sandbox::new(vec![
        call("c1", "request_secret", form(".env")),
        call("c2", "shell", json!({ "command": "cat .env" })),
        call("c3", "read", json!({ "path": ".env" })),
        text("Done."),
        text("Again."),
    ]);
    let (first, second) = (marker("a"), format!("{} with spaces", marker("b")));
    let control = marker("control");
    std::fs::write(sandbox.file("notes.txt"), &control).unwrap();
    // Bypass shows the form all the same.
    let mut client = Client::start(&sandbox, &["--mode", "bypass", "rpc"]);
    client.send(json!({ "type": "prompt", "text": "set up billing" }));

    let request = client.asked();
    let path = PathBuf::from(request["path"].as_str().unwrap());
    assert!(path.is_absolute() && path.ends_with("project/.env"), "{request}");
    assert_eq!(request["purpose"], "Call the billing API");
    assert_eq!(
        request["fields"][0],
        json!({ "name": "FIXTURE_A", "description": "the first" })
    );
    assert!(
        request["warnings"][0]
            .as_str()
            .unwrap()
            .contains("does not ignore"),
        "{request}"
    );
    client.answer(&request, json!([first, second]));

    let saved = client.result_of("c1");
    assert_eq!(saved["is_error"], false, "{saved}");
    assert!(
        saved.to_string().contains("added: FIXTURE_A, FIXTURE_B"),
        "{saved}"
    );
    for repeated in ["c2", "c3"] {
        let output = client.result_of(repeated).to_string();
        assert!(output.contains("FIXTURE_A=[redacted:secret]"), "{output}");
    }
    client.idle();
    // A later prompt takes another checkpoint, with the file there.
    client.send(json!({ "type": "prompt", "text": "once more" }));
    client.idle();
    let frames = client.finish();

    assert_eq!(
        std::fs::read_to_string(sandbox.file(".env")).unwrap(),
        format!("FIXTURE_A={first}\nFIXTURE_B='{second}'\n")
    );
    for value in [&first, &second] {
        assert!(!frames.contains(value.as_str()), "in a frame:\n{frames}");
        assert!(!sandbox.requests().contains(value.as_str()));
    }
    assert!(
        sandbox.requests().contains("FIXTURE_A"),
        "the requests were recorded"
    );
    assert_eq!(sandbox.holding(&[&first, &second]), [".env"]);
    // The search does look inside the checkpoints: they hold the other file.
    let snapshots = sandbox.holding(&[&control]);
    assert!(
        snapshots.iter().any(|found| found.starts_with("git objects of")),
        "{snapshots:?}"
    );
}

#[test]
fn a_cancelled_form_writes_nothing_and_a_file_it_cannot_edit_opens_none() {
    let sandbox = Sandbox::new(vec![
        call("c1", "request_secret", form(".env")),
        call("c2", "request_secret", form("twice.env")),
        text("Done."),
    ]);
    std::fs::write(sandbox.file("twice.env"), "FIXTURE_A=1\nFIXTURE_A=2\n").unwrap();
    let mut client = Client::start(&sandbox, &["rpc"]);
    client.send(json!({ "type": "prompt", "text": "go" }));
    // No approval comes first, although the mode is `manual`.
    let request = client.until(|line| line["type"] == "ui_request" || line["type"] == "approval_request");
    assert_eq!(request["kind"], "secrets", "{request}");
    client.answer(&request, Value::Null);
    let cancelled = client.result_of("c1");
    assert_eq!(cancelled["is_error"], false);
    assert!(cancelled.to_string().contains("cancelled"), "{cancelled}");
    let refused = client.result_of("c2");
    assert!(refused.to_string().contains("more than once"), "{refused}");
    client.idle();
    let frames = client.finish();
    assert_eq!(frames.matches(r#""kind":"secrets""#).count(), 1, "{frames}");
    assert!(!sandbox.file(".env").exists());
}

#[test]
fn a_deny_rule_and_plan_mode_refuse_before_the_form() {
    for args in [
        &["--set", "permissions.deny=[\"write(.env)\"]", "--mode", "bypass"][..],
        &["--set", "permissions.deny=[\"read(.env)\"]"][..],
        &["--mode", "plan"][..],
    ] {
        let sandbox = Sandbox::new(vec![call("c1", "request_secret", form(".env")), text("Done.")]);
        let mut args = args.to_vec();
        args.push("rpc");
        let mut client = Client::start(&sandbox, &args);
        client.send(json!({ "type": "prompt", "text": "go" }));
        let refused = client.result_of("c1");
        assert_eq!(refused["is_error"], true, "{args:?}: {refused}");
        client.idle();
        assert!(!client.finish().contains(r#""kind":"secrets""#), "{args:?}");
        assert!(!sandbox.file(".env").exists());
    }
}

#[test]
fn a_read_only_sub_agent_cannot_open_the_form() {
    let sandbox = Sandbox::new(Vec::new());
    let script = json!({
        "lead": [
            call("t1", "task", json!({ "agents": [{ "agent": "scout", "prompt": "set it up" }] })),
            text("Done."),
        ],
        "scout": [call("c1", "request_secret", form(".env")), text("Could not.")],
    });
    std::fs::write(sandbox.dir.path().join("script.json"), script.to_string()).unwrap();
    let mut client = Client::start(
        &sandbox,
        &["--mode", "bypass", "--set", "roles.smol=[\"mock/scout\"]", "rpc"],
    );
    client.send(json!({ "type": "prompt", "text": "go" }));
    client.result_of("t1");
    client.idle();
    assert!(!client.finish().contains(r#""kind":"secrets""#));
    assert!(!sandbox.file(".env").exists());
    // It did try: a later request of the sub-agent carries the refusal of that call.
    let refused = sandbox.requests().lines().any(|line| {
        let request: Value = serde_json::from_str(line).unwrap();
        request.to_string().contains("\"c1\"") && request.to_string().contains("\"is_error\":true")
    });
    assert!(refused, "{}", sandbox.requests());
}

#[test]
fn with_nobody_there_the_call_fails_and_does_not_wait() {
    let sandbox = Sandbox::new(vec![call("c1", "request_secret", form(".env")), text("Done.")]);
    let output = sandbox
        .azazel(&["--mode", "bypass", "-p", "go"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", crate::common::stderr(&output));
    assert!(
        sandbox.requests().contains("nobody is here"),
        "{}",
        sandbox.requests()
    );
    assert!(!sandbox.file(".env").exists());
}

#[cfg(feature = "detach")]
#[test]
fn a_background_session_waits_for_the_form_and_no_other_client_or_log_gets_the_values() {
    let sandbox = Sandbox::new(vec![call("c1", "request_secret", form(".env")), text("Done.")]);
    let started = sandbox
        .azazel(&["bg", "go"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(started.status.success(), "{}", crate::common::stderr(&started));
    let id = crate::common::trimmed(&started.stdout);
    let began = Instant::now();
    loop {
        let ps = sandbox.azazel(&["ps", "--json"]).output().unwrap();
        if crate::common::stdout(&ps).contains("waiting for you") {
            break;
        }
        assert!(began.elapsed() < LIMIT, "{}", crate::common::stdout(&ps));
        std::thread::sleep(Duration::from_millis(50));
    }

    let attach = |name: &str| {
        let mut client = Client::start(&sandbox, &["rpc", "--attach", &id]);
        client.send(json!({ "id": name, "type": "attach", "replay": "all" }));
        client.until(|line| line["id"] == name);
        client
    };
    let mut one = attach("one");
    let mut two = attach("two");
    let request = one.asked();
    let value = marker("bg");
    one.answer(&request, json!([value, value]));
    for client in [&mut one, &mut two] {
        client.result_of("c1");
        client.idle();
    }
    // One that comes later is replayed all of it.
    let mut late = attach("late");
    late.idle();
    for client in [one, two, late] {
        let frames = client.finish();
        assert!(!frames.contains(&value), "{frames}");
    }
    assert!(
        std::fs::read_to_string(sandbox.file(".env"))
            .unwrap()
            .contains(&value)
    );
    assert!(!sandbox.requests().contains(&value));
    assert_eq!(sandbox.holding(&[&value]), [".env"]);
}
