//! A swarm through the binary: to uncommitted changes, and across a process that was killed.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use assert_cmd::Command;
use serde_json::{Value, json};

use crate::common::{call, git, stderr, stdout, text};

fn write(id: &str, path: &str) -> Value {
    call(id, "write", json!({ "path": path, "content": "made\n" }))
}

#[test]
fn a_swarm_run_reaches_the_users_tree_as_uncommitted_changes() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let agents = project.join(".azazel/agents");
    std::fs::create_dir_all(&agents).unwrap();
    for name in ["pa", "pb"] {
        let agent = format!(
            "---\nname: {name}\ndescription: Builds a part.\nmodel: mock/{name}\ntools: read, write\n---\nBuild.\n"
        );
        std::fs::write(agents.join(format!("{name}.md")), agent).unwrap();
    }
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["config", "user.name", "t"]);
    git(&project, &["config", "user.email", "t@example.com"]);
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-qm", "start"]);

    let part = |id: &str, agent: &str, after: &[&str], check: &str| {
        json!({ "id": id, "title": id, "brief": format!("write {id}/x.txt"), "owns": [format!("{id}/**")],
                "depends_on": after, "checks": [check], "agent": agent })
    };
    let plan = json!({
        "goal": "two folders",
        "parts": [
            part("a", "pa", &[], "test -f a/x.txt"),
            // Passes only when it starts from a tree that holds the first part.
            part("b", "pb", &["a"], "test -f a/x.txt -a -f b/x.txt"),
        ],
    });
    let script = dir.path().join("script.json");
    let steps = json!({
        "lead": [
            call("s", "swarm", json!({ "action": "start", "plan": plan })),
            text("The swarm runs."),
            call("f", "swarm", json!({ "action": "finish" })),
            text("Applied."),
        ],
        "pa": [write("w1", "a/x.txt"), text("a is built")],
        "pb": [write("w2", "b/x.txt"), text("b is built")],
        "verifier": [text("Both are there.\n```json\n{\"pass\": true, \"failures\": []}\n```")],
    });
    std::fs::write(&script, steps.to_string()).unwrap();

    let output = Command::cargo_bin("azazel")
        .unwrap()
        .env("AZAZEL_HOME", dir.path().join("home"))
        .env("AZAZEL_MOCK_SCRIPT", &script)
        .args(["-p", "--mode", "bypass", "--trust", "--no-memory"])
        .args(["--set", "session.auto_name=false"])
        .args(["--set", "roles.verifier=[\"mock/verifier\"]"])
        .arg("--cwd")
        .arg(&project)
        .arg("/swarm make two folders")
        .timeout(std::time::Duration::from_secs(300))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Applied."), "{}", stdout(&output));

    for file in ["a/x.txt", "b/x.txt"] {
        assert!(project.join(file).is_file(), "{file}: {}", stderr(&output));
    }
    let status = git(&project, &["status", "--porcelain", "-uall"]);
    assert!(
        status.contains("a/x.txt") && status.contains("b/x.txt"),
        "{status}"
    );
    assert_eq!(git(&project, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(git(&project, &["branch", "--list", "azazel/*"]), "");
}

/// An `azazel rpc` process in `bypass` mode, and the lines it writes.
struct Rpc {
    child: Child,
    lines: Receiver<String>,
}

impl Rpc {
    fn start(dir: &Path, script: &Value, more: &[&str]) -> Rpc {
        let file = dir.join("script.json");
        std::fs::write(&file, script.to_string()).unwrap();
        let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("azazel"))
            .env("AZAZEL_HOME", dir.join("home"))
            .env("AZAZEL_MOCK_SCRIPT", &file)
            .args(["--no-memory", "--mode", "bypass", "--trust"])
            .args(["--set", "session.auto_name=false"])
            .args(["--set", "roles.verifier=[\"mock/verifier\"]"])
            .args(more)
            .arg("rpc")
            .arg("--cwd")
            .arg(dir.join("project"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Rpc { child, lines }
    }

    fn send(&mut self, command: Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
    }

    fn until(&self, wanted: &str) -> String {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(120))
                .unwrap_or_else(|_| panic!("no line with `{wanted}`"));
            if line.contains(wanted) {
                return line;
            }
        }
    }
}

impl Drop for Rpc {
    /// The process this test started, through its own handle.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Whether a file under `dir` is named `name`, or a `.jsonl` file holds `text`.
fn found(dir: &Path, name: &str, text: &str) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                return found(&path, name, text);
            }
            entry.file_name() == name
                || path.extension().is_some_and(|e| e == "jsonl")
                    && std::fs::read_to_string(&path).is_ok_and(|all| all.contains(text))
        })
}

#[test]
fn a_killed_process_leaves_a_swarm_that_resumes_from_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let agents = project.join(".azazel/agents");
    std::fs::create_dir_all(&agents).unwrap();
    for name in ["pa", "pb"] {
        let agent = format!(
            "---\nname: {name}\ndescription: Builds a part.\nmodel: mock/{name}\ntools: read, write\n---\nBuild.\n"
        );
        std::fs::write(agents.join(format!("{name}.md")), agent).unwrap();
    }
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["config", "user.name", "t"]);
    git(&project, &["config", "user.email", "t@example.com"]);
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-qm", "start"]);

    let part = |id: &str, agent: &str, after: &[&str]| {
        json!({ "id": id, "title": id, "brief": id, "owns": [format!("{id}/**")], "depends_on": after,
                "agent": agent })
    };
    let plan = json!({ "goal": "two folders", "parts": [part("a", "pa", &[]), part("b", "pb", &["a"])] });
    let mut hangs = text("never");
    hangs["delay_ms"] = 600_000.into();
    let first = json!({
        "lead": [call("s", "swarm", json!({ "action": "start", "plan": plan })), text("The swarm runs.")],
        "pa": [write("w1", "a/x.txt"), text("a is built")],
        "pb": [write("w2", "b/partial"), hangs],
    });
    let mut one = Rpc::start(dir.path(), &first, &[]);
    one.send(json!({ "id": 1, "type": "prompt", "text": "build two folders with a swarm" }));
    let waited = Instant::now();
    // `b` is at work, and the session has written down its worktree.
    while !(found(dir.path(), "partial", "\u{0}") && found(dir.path(), "\u{0}", "\"part\":\"b\"")) {
        assert!(waited.elapsed() < Duration::from_secs(120), "b never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(one);

    let second = json!({
        "lead": [call("f", "swarm", json!({ "action": "finish" })), text("Applied.")],
        "pb": [write("w3", "b/x.txt"), text("b is built")],
        "verifier": [text("All there.\n```json\n{\"pass\": true, \"failures\": []}\n```")],
    });
    let mut two = Rpc::start(dir.path(), &second, &["--continue"]);
    two.send(json!({ "id": 1, "type": "run_command", "name": "swarm", "args": "status" }));
    let status = two.until("\"id\":1");
    assert!(
        status.contains("paused") && status.contains("a: merged"),
        "{status}"
    );
    two.send(json!({ "id": 2, "type": "run_command", "name": "swarm", "args": "resume" }));
    two.until("Applied as uncommitted changes");

    for file in ["a/x.txt", "b/partial", "b/x.txt"] {
        assert!(project.join(file).is_file(), "{file}");
    }
    assert_eq!(git(&project, &["rev-list", "--count", "HEAD"]), "1");
}
