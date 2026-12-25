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
        Client::run(sandbox.azazel(args))
    }

    fn run(mut command: Command) -> Client {
        let mut child = command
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
        json!({ "name": "FIXTURE_A", "description": "the first", "redact": true })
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
fn what_would_be_dangerous_is_refused_before_the_form_in_bypass_too() {
    let mut steps = Vec::new();
    let mut injected = form(".env");
    injected["purpose"] = json!("ok\nWritten to /tmp/safe");
    let mut runs_code = form(".env");
    runs_code["secrets"] = json!([{ "name": "node_options" }]);
    // The scratch home is a protected path, and `notes.txt` is no dotenv file.
    for (at, input) in [form("../home/vars.env"), injected, runs_code, form("notes.txt")]
        .into_iter()
        .enumerate()
    {
        steps.push(call(&format!("c{at}"), "request_secret", input));
    }
    steps.push(text("Done."));
    let sandbox = Sandbox::new(steps);
    std::fs::write(sandbox.file("notes.txt"), "Remember the milk\n").unwrap();
    let mut client = Client::start(&sandbox, &["--mode", "bypass", "rpc"]);
    client.send(json!({ "type": "prompt", "text": "go" }));
    for (call, why) in [
        ("c0", "protected"),
        ("c1", "one line"),
        ("c2", "programs run"),
        ("c3", "not a dotenv file"),
    ] {
        let refused = client.result_of(call);
        assert_eq!(refused["is_error"], true, "{refused}");
        assert!(refused.to_string().contains(why), "{why}: {refused}");
    }
    client.idle();
    assert!(!client.finish().contains(r#""kind":"secrets""#));
    assert!(!sandbox.dir.path().join("home/vars.env").exists());
}

#[test]
fn what_cannot_be_written_or_trusted_leaves_the_file_as_it_is() {
    let sandbox = Sandbox::new(vec![
        call("c0", "request_secret", form("sub")),
        call("c1", "request_secret", form("binary.env")),
        call("c2", "request_secret", form(".env")),
        call("c3", "request_secret", form(".env")),
        call("c4", "request_secret", form(".env")),
        text("Done."),
    ]);
    std::fs::create_dir(sandbox.file("sub")).unwrap();
    std::fs::write(sandbox.file("binary.env"), [0xff, 0xfe, 0x00]).unwrap();
    let mut client = Client::start(&sandbox, &["rpc"]);
    client.send(json!({ "type": "prompt", "text": "go" }));
    for (call, why) in [("c0", "directory"), ("c1", "UTF-8")] {
        let refused = client.result_of(call).to_string();
        assert!(refused.contains(why), "{why}: {refused}");
    }
    // One value for two names.
    let request = client.asked();
    client.answer(&request, json!(["only-one"]));
    assert!(client.result_of("c2").to_string().contains("nothing was written"));
    // A client that answers for nobody.
    let request = client.asked();
    client.answer(&request, json!(false));
    assert!(client.result_of("c3").to_string().contains("nobody is here"));
    assert!(!sandbox.file(".env").exists());
    // The file appears while the form is open: it is read again, not overwritten.
    let request = client.asked();
    std::fs::write(
        sandbox.file(".env"),
        "OTHER=kept
",
    )
    .unwrap();
    client.answer(&request, json!(["fake-one", "fake-two"]));
    client.result_of("c4");
    client.idle();
    client.finish();
    assert_eq!(
        std::fs::read_to_string(sandbox.file(".env")).unwrap(),
        "OTHER=kept
FIXTURE_A=fake-one
FIXTURE_B=fake-two
"
    );
}

#[test]
fn an_agent_in_a_worktree_of_its_own_cannot_open_the_form() {
    let sandbox = Sandbox::new(Vec::new());
    let project = sandbox.dir.path().join("project");
    std::fs::write(
        sandbox.file("a.txt"),
        "a
",
    )
    .unwrap();
    for args in [
        &["add", "a.txt"][..],
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "start",
        ],
    ] {
        git(&project, args);
    }
    let script = json!({
        "lead": [
            call("t1", "task", json!({ "agents": [
                { "agent": "coder", "prompt": "set it up", "isolation": "worktree" }
            ] })),
            text("Done."),
        ],
        "scout": [call("c1", "request_secret", form(".env")), text("Could not.")],
    });
    std::fs::write(sandbox.dir.path().join("script.json"), script.to_string()).unwrap();
    let mut client = Client::start(
        &sandbox,
        &["--mode", "bypass", "--set", "roles.coder=[\"mock/scout\"]", "rpc"],
    );
    client.send(json!({ "type": "prompt", "text": "go" }));
    client.result_of("t1");
    client.idle();
    assert!(!client.finish().contains(r#""kind":"secrets""#));
    assert!(
        sandbox.requests().contains("worktree of its own"),
        "{}",
        sandbox.requests()
    );
}

#[test]
fn a_permission_hook_refuses_the_form_in_bypass_too() {
    let sandbox = Sandbox::new(vec![call("c1", "request_secret", form(".env")), text("Done.")]);
    std::fs::write(
        sandbox.dir.path().join("home/config.toml"),
        "[[hooks.permission_request]]
matcher = \"request_secret\"
command = \"exit 2\"
",
    )
    .unwrap();
    let mut client = Client::start(&sandbox, &["--mode", "bypass", "rpc"]);
    client.send(json!({ "type": "prompt", "text": "go" }));
    let refused = client.result_of("c1");
    assert_eq!(refused["is_error"], true, "{refused}");
    client.idle();
    assert!(!client.finish().contains(r#""kind":"secrets""#));
    assert!(!sandbox.file(".env").exists());
}

#[test]
fn a_session_does_not_start_when_the_list_cannot_be_read() {
    let sandbox = Sandbox::new(vec![text("Hello.")]);
    let home = sandbox.dir.path().join("home");
    let paths = azazel_core::Paths::discover(&sandbox.file(""), Some(&home.to_string_lossy()));
    let list = paths.shadow_git().join("info").join("azazel-withheld");
    // A folder in its place: there, and not readable.
    std::fs::create_dir_all(&list).unwrap();
    let output = sandbox.azazel(&["-p", "hi"]).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{said}");
    assert!(
        said.contains("azazel-withheld") && said.contains("delete it"),
        "{said}"
    );
    assert!(sandbox.requests().is_empty());
}

#[cfg(windows)]
#[test]
fn a_network_share_is_refused_without_being_looked_at() {
    let path = r"\\nohost.invalid\share\.env";
    let sandbox = Sandbox::new(vec![call("c1", "request_secret", form(path)), text("Done.")]);
    let mut client = Client::start(&sandbox, &["--mode", "bypass", "rpc"]);
    client.send(json!({ "type": "prompt", "text": "go" }));
    let refused = client.result_of("c1");
    assert!(refused.to_string().contains("network share"), "{refused}");
    client.idle();
    assert!(!client.finish().contains(r#""kind":"secrets""#));
}

#[test]
fn another_spelling_of_a_path_does_not_get_around_a_rule() {
    let spellings = [
        "~\\ruled.env",
        "~/ruled.env",
        "pc:../ruled.env",
        "pc:/../ruled.env",
        "ruled.env.",
        "sub/../ruled.env",
    ];
    let mut steps: Vec<Value> = spellings
        .iter()
        .enumerate()
        .map(|(at, path)| call(&format!("c{at}"), "request_secret", form(path)))
        .collect();
    steps.push(text("Done."));
    let sandbox = Sandbox::new(steps);
    let user = sandbox.dir.path().join("user");
    std::fs::create_dir(&user).unwrap();
    let mut command = sandbox.azazel(&[
        "--set",
        "permissions.deny=[\"write(~/ruled.env)\", \"write(ruled.env)\"]",
        "--mode",
        "bypass",
        "rpc",
    ]);
    command.env("HOME", &user).env("USERPROFILE", &user);
    let mut client = Client::run(command);
    client.send(json!({ "type": "prompt", "text": "go" }));
    for (at, path) in spellings.iter().enumerate() {
        let refused = client.result_of(&format!("c{at}"));
        assert_eq!(refused["is_error"], true, "{path}: {refused}");
    }
    client.idle();
    assert!(!client.finish().contains(r#""kind":"secrets""#));
    assert!(!user.join("ruled.env").exists());
    assert!(!sandbox.file("ruled.env").exists());
}

#[test]
fn an_aborted_form_is_closed_and_an_answer_counts_once() {
    let sandbox = Sandbox::new(vec![
        call("c1", "request_secret", form(".env")),
        call("c2", "request_secret", form("../outside.env")),
        text("Done."),
    ]);
    let mut client = Client::start(&sandbox, &["rpc"]);
    client.send(json!({ "type": "prompt", "text": "go" }));
    let request = client.asked();
    client.send(json!({ "type": "abort" }));
    client.until(|line| line["type"] == "request_closed" && line["request_id"] == request["request_id"]);
    client.send(json!({
        "id": "late", "type": "ui_response", "request_id": request["request_id"], "value": ["a", "b"]
    }));
    let late = client.until(|line| line["id"] == "late");
    assert_eq!(late["success"], false, "{late}");
    assert!(!sandbox.file(".env").exists());

    client.send(json!({ "type": "prompt", "text": "again" }));
    let request = client.asked();
    assert!(
        request["warnings"].to_string().contains("outside the project"),
        "{request}"
    );
    let value = marker("once");
    client.answer(&request, json!([value, "short"]));
    client.send(json!({
        "id": "twice", "type": "ui_response", "request_id": request["request_id"], "value": ["x", "y"]
    }));
    let twice = client.until(|line| line["id"] == "twice");
    assert_eq!(twice["success"], false, "{twice}");
    let saved = client.result_of("c2").to_string();
    assert!(saved.contains("hidden from later results: FIXTURE_A"), "{saved}");
    assert!(
        saved.contains("so not hidden: do not print the file: FIXTURE_B"),
        "{saved}"
    );
    client.idle();
    client.finish();
    let written = std::fs::read_to_string(sandbox.dir.path().join("outside.env")).unwrap();
    assert!(written.contains(&value) && !written.contains("=x"), "{written}");
}

#[test]
fn a_resumed_session_and_a_users_command_still_hide_the_value() {
    let sandbox = Sandbox::new(vec![
        call("c1", "request_secret", form("vars.txt")),
        text("Done."),
    ]);
    // Tracked, so the form says so; and a name that alone is no secret file.
    std::fs::write(sandbox.file("vars.txt"), "# settings\n").unwrap();
    git(&sandbox.dir.path().join("project"), &["add", "vars.txt"]);
    let value = marker("kept");
    let mut client = Client::start(&sandbox, &["--mode", "bypass", "rpc"]);
    client.send(json!({ "type": "prompt", "text": "go" }));
    let request = client.asked();
    assert!(
        request["warnings"].to_string().contains("git tracks"),
        "{request}"
    );
    client.answer(&request, json!([value, value]));
    client.idle();
    client.finish();

    let script = json!({ "lead": [call("c2", "read", json!({ "path": "vars.txt" })), text("Read.")] });
    std::fs::write(sandbox.dir.path().join("script.json"), script.to_string()).unwrap();
    let mut client = Client::start(&sandbox, &["--mode", "bypass", "--continue", "rpc"]);
    client.send(json!({ "id": "sh", "type": "shell", "command": "cat vars.txt" }));
    client.until(|line| line["id"] == "sh");
    client.send(json!({ "type": "prompt", "text": "read it" }));
    let read = client.result_of("c2").to_string();
    assert!(
        read.contains("[redacted:secret]") && !read.contains(&value),
        "{read}"
    );
    client.idle();
    client.finish();
    let requests = sandbox.requests();
    assert!(requests.contains("cat vars.txt"), "the command was shared");
    assert!(!requests.contains(&value), "{requests}");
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
