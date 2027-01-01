use std::path::PathBuf;

use crate::common::{json_lines, script_fixture as fixture};
use assert_cmd::Command;

struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("project")).unwrap();
        Sandbox { dir }
    }

    fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    /// `azazel` pointed at this sandbox, with no ambient configuration or credentials.
    fn azazel(&self) -> Command {
        let mut command = Command::cargo_bin("azazel").unwrap();
        command
            .env("AZAZEL_HOME", self.dir.path().join("home"))
            .env_remove("AZAZEL_MOCK_SCRIPT")
            .arg("--cwd")
            .arg(self.project());
        command
    }

    fn script(&self, json: &str) -> PathBuf {
        let path = self.dir.path().join("script.json");
        std::fs::write(&path, json).unwrap();
        path
    }

    fn session_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let projects = self.dir.path().join("home/projects");
        for project in std::fs::read_dir(projects).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(project.path().join("sessions"))
                .into_iter()
                .flatten()
                .flatten()
            {
                if file.path().extension().is_some_and(|e| e == "jsonl") {
                    files.push(file.path());
                }
            }
        }
        files
    }
}

#[test]
fn json_output_streams_events_from_agent_start_to_idle() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .azazel()
        .env("AZAZEL_MOCK_SCRIPT", fixture("write_read.json"))
        .args(["-p", "go", "--output", "json", "--mode", "auto"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let events = json_lines(&output.stdout);
    assert_eq!(events.first().unwrap()["type"], "agent_start");
    assert_eq!(events.last().unwrap()["type"], "idle");
    assert_eq!(events.last().unwrap()["stop"], "stop");
    assert!(events.iter().all(|e| e["agent"] == "lead"));
    let tools: Vec<&str> = events
        .iter()
        .filter(|e| e["type"] == "tool_start")
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools, ["write", "read"]);
    let read_result = events.iter().rfind(|e| e["type"] == "tool_end").unwrap();
    assert_eq!(
        read_result["output"]["content"][0]["text"],
        "1\thello from azazel"
    );

    assert_eq!(
        std::fs::read_to_string(sandbox.project().join("hello.txt")).unwrap(),
        "hello from azazel\n"
    );
    let sessions = sandbox.session_files();
    assert_eq!(sessions.len(), 1);
    let entries = json_lines(std::fs::read(&sessions[0]).unwrap().as_slice());
    let mut kinds: Vec<&str> = entries.iter().map(|e| e["type"].as_str().unwrap()).collect();
    // The snapshot finishes in the background, so where its result lands in the file varies.
    let results: Vec<usize> = (0..kinds.len())
        .filter(|i| kinds[*i] == "checkpoint_result")
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(entries[results[0]]["of"], entries[1]["id"]);
    assert_eq!(entries[results[0]]["commit"].as_str().unwrap().len(), 40);
    kinds.remove(results[0]);
    // The tree is checkpointed before the prompt; then user, (assistant, tool) twice, assistant,
    // with the journal of the run between them: each request and each call as it starts.
    assert_eq!(
        kinds,
        [
            "session",
            "checkpoint",
            "message",
            "run_started",
            "request_started",
            "message",
            "tool_started",
            "message",
            "request_started",
            "message",
            "tool_started",
            "message",
            "request_started",
            "message",
            "run_ended"
        ]
    );
    assert_eq!(entries[1]["commit"], "");
}

#[test]
fn text_output_is_the_final_answer_and_piped_stdin_joins_the_prompt() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .azazel()
        .env(
            "AZAZEL_MOCK_SCRIPT",
            sandbox.script(r#"{"lead": [{"reply": {"text": "All done."}}]}"#),
        )
        .args(["-p", "summarise this"])
        .write_stdin("piped context")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim_end(), "All done.");

    let entries = json_lines(std::fs::read(&sandbox.session_files()[0]).unwrap().as_slice());
    let prompt = entries.iter().find(|e| e["type"] == "message").unwrap();
    assert_eq!(
        prompt["message"]["content"][0]["text"],
        "summarise this\n\npiped context"
    );
}

#[test]
fn continue_reuses_the_latest_session() {
    let sandbox = Sandbox::new();
    let first = sandbox.script(r#"{"lead": [{"reply": {"text": "first answer"}}]}"#);
    sandbox
        .azazel()
        .env("AZAZEL_MOCK_SCRIPT", &first)
        .args(["-p", "one"])
        .assert()
        .success();
    let second = sandbox.script(r#"{"lead": [{"reply": {"text": "second answer"}}]}"#);
    sandbox
        .azazel()
        .env("AZAZEL_MOCK_SCRIPT", &second)
        .args(["-p", "two", "-c"])
        .assert()
        .success();

    let sessions = sandbox.session_files();
    assert_eq!(
        sessions.len(),
        1,
        "the second run must append to the first session"
    );
    let transcript = std::fs::read_to_string(&sessions[0]).unwrap();
    for text in ["one", "first answer", "two", "second answer"] {
        assert!(transcript.contains(text), "missing `{text}`");
    }
}

#[test]
fn failures_exit_non_zero_with_a_message() {
    let sandbox = Sandbox::new();
    let no_model = sandbox.azazel().args(["-p", "hi"]).output().unwrap();
    assert_eq!(no_model.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&no_model.stderr)
            .contains("no model configured: run \"azazel init\" or pass --model provider/id")
    );

    let exhausted = sandbox
        .azazel()
        .env("AZAZEL_MOCK_SCRIPT", sandbox.script(r#"{"lead": []}"#))
        .args(["-p", "hi"])
        .output()
        .unwrap();
    assert_eq!(exhausted.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&exhausted.stderr).contains("mock script exhausted for lead"));

    let bad_mode = sandbox
        .azazel()
        .args(["-p", "hi", "--mode", "yolo"])
        .output()
        .unwrap();
    assert_eq!(bad_mode.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_mode.stderr).contains("unknown mode `yolo`"));
}

/// A command does not outlive an azazel that was killed and could not clean up.
#[cfg(target_os = "linux")]
#[test]
fn a_killed_azazel_takes_its_commands_with_it() {
    use std::time::{Duration, Instant};
    let sandbox = Sandbox::new();
    let script = sandbox.script(
        r#"{"lead": [{"reply": {"tool_calls": [{"id": "c1", "name": "shell",
            "input": {"command": "echo $$ > pid.tmp && mv pid.tmp pid && exec sleep 60"}}]}}]}"#,
    );
    let mut azazel = std::process::Command::new(env!("CARGO_BIN_EXE_azazel"))
        .env("AZAZEL_HOME", sandbox.dir.path().join("home"))
        .env("AZAZEL_MOCK_SCRIPT", script)
        .arg("--cwd")
        .arg(sandbox.project())
        .args(["-p", "go", "--mode", "auto", "--no-memory"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let until = |what: &str, done: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let file = sandbox.project().join("pid");
    until("the command did not start", &mut || file.exists());
    let pid = std::fs::read_to_string(&file).unwrap().trim().to_string();
    azazel.kill().unwrap();
    azazel.wait().unwrap();
    // A zombie nobody has reaped yet has ended too.
    until("the command outlived azazel", &mut || {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| stat.contains(") Z "))
    });
}

/// The watcher of a command is not seen by it: exit codes and signals come through, and a
/// command that waits for all of its children does not wait for the watcher.
#[cfg(unix)]
#[test]
fn a_watched_command_ends_as_it_would_alone() {
    let sandbox = Sandbox::new();
    let call = |id: &str, command: &str| {
        crate::common::call(
            id,
            "shell",
            serde_json::json!({"command": command, "timeout_secs": 20}),
        )
    };
    let script = serde_json::json!({"lead": [
        call("c1", "echo one; sleep 0.1 & wait; echo waited; exit 3"),
        call("c2", "kill -9 $$"),
        crate::common::text("done"),
    ]});
    let output = sandbox
        .azazel()
        .env("AZAZEL_MOCK_SCRIPT", sandbox.script(&script.to_string()))
        .args(["-p", "go", "--output", "json", "--mode", "auto", "--no-memory"])
        .output()
        .unwrap();
    let results: Vec<String> = json_lines(&output.stdout)
        .iter()
        .filter(|event| event["type"] == "tool_end")
        .map(|event| {
            event["output"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        results,
        ["one\nwaited\nexit code: 3", "(no output)\nkilled by a signal"]
    );
}

/// The watcher of a command does not carry its text: `pgrep -f` and `pkill -f` for what the
/// command says find the command alone.
#[cfg(target_os = "linux")]
#[test]
fn the_watcher_of_a_command_does_not_carry_its_text() {
    let sandbox = Sandbox::new();
    // Every command line in the shell's process group but the shell's own.
    let others = "sleep 0.3; for p in /proc/[0-9]*; do \
                  [ \"$(ps -o pgid= -p ${p#/proc/} | tr -d ' ')\" = $$ ] && [ ${p#/proc/} != $$ ] && \
                  tr '\\0' ' ' < $p/cmdline 2>/dev/null && echo; done; : NEEDLE";
    let script = serde_json::json!({"lead": [
        crate::common::call("c1", "shell", serde_json::json!({"command": others})),
        crate::common::text("done"),
    ]});
    let output = sandbox
        .azazel()
        .env("AZAZEL_MOCK_SCRIPT", sandbox.script(&script.to_string()))
        .args(["-p", "go", "--output", "json", "--mode", "auto", "--no-memory"])
        .output()
        .unwrap();
    let events = json_lines(&output.stdout);
    let result = events
        .iter()
        .find(|event| event["type"] == "tool_end")
        .and_then(|event| event["output"]["content"][0]["text"].as_str())
        .unwrap();
    let watcher: Vec<&str> = result.lines().filter(|l| l.contains("azazel-watch")).collect();
    assert_eq!(watcher.len(), 1, "{result}");
    assert!(!watcher[0].contains("NEEDLE"), "{result}");
}

/// A program in a terminal is watched like any other command: one that ignores the hangup does
/// not outlive azazel, and the watcher changes nothing about the terminal it runs in.
#[cfg(target_os = "linux")]
#[test]
fn a_program_in_a_terminal_does_not_outlive_azazel() {
    use std::time::{Duration, Instant};
    let sandbox = Sandbox::new();
    let call = |id: &str, tool: &str, input: serde_json::Value| crate::common::call(id, tool, input);
    let start = |id: &str, command: &str| {
        call(
            id,
            "shell",
            serde_json::json!({"command": command, "interactive": true}),
        )
    };
    let script = serde_json::json!({"lead": [
        start("c1", "trap '' HUP INT; echo $$ > pid; echo ready; sleep 60; sleep 60"),
        // Ctrl+C reaches the whole foreground group, the watcher in it too.
        call("c2", "pty", serde_json::json!({"action": "send", "id": "pty-1", "keys": ["ctrl+c"]})),
        start("c3", "set -m; sleep 0.1 & fg; echo leads $(ps -o pgid= -p $$) $$; exit 3"),
        call("c4", "pty", serde_json::json!({"action": "read", "id": "pty-2", "wait": "exit"})),
        crate::common::text("done"),
    ]});
    let output = sandbox
        .azazel()
        .env("AZAZEL_MOCK_SCRIPT", sandbox.script(&script.to_string()))
        .args(["-p", "go", "--output", "json", "--mode", "auto", "--no-memory"])
        .output()
        .unwrap();
    let events = json_lines(&output.stdout);
    let read = events
        .iter()
        .filter(|event| event["type"] == "tool_end")
        .filter_map(|event| event["output"]["content"][0]["text"].as_str())
        .next_back()
        .unwrap();
    let leads = read.lines().find_map(|line| line.strip_prefix("leads ")).unwrap();
    let ids: Vec<&str> = leads.split_whitespace().collect();
    assert_eq!(ids[0], ids[1], "{read}");
    assert!(read.contains("exited with code 3"), "{read}");

    let pid = std::fs::read_to_string(sandbox.project().join("pid")).unwrap();
    let stat = format!("/proc/{}/stat", pid.trim());
    let deadline = Instant::now() + Duration::from_secs(20);
    // A zombie nobody has reaped yet has ended too.
    while !std::fs::read_to_string(&stat).map_or(true, |stat| stat.contains(") Z ")) {
        assert!(Instant::now() < deadline, "the program outlived azazel");
        std::thread::sleep(Duration::from_millis(20));
    }
}
