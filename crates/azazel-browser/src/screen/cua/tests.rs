//! The client against `fake-cua-driver`, installed where the driver goes.

use std::sync::{Arc, LazyLock};

use serde_json::json;

use super::pin::Pin;
use super::*;

/// The stand-in, built on first use into the directory this test runs from.
static FAKE: LazyLock<PathBuf> = LazyLock::new(|| {
    // <target>/<profile>/deps/<this test>
    let test = std::env::current_exe().unwrap();
    let profile_dir = test.parent().unwrap().parent().unwrap();
    let mut build = std::process::Command::new(env!("CARGO"));
    build.args(["build", "--quiet", "--package", "fake-cua-driver", "--target-dir"]);
    build.arg(profile_dir.parent().unwrap());
    if profile_dir.file_name().unwrap() == "release" {
        build.arg("--release");
    }
    build.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    assert!(build.status().unwrap().success(), "could not build the stand-in");
    profile_dir.join(format!("fake-cua-driver{}", std::env::consts::EXE_SUFFIX))
});

struct Bench {
    _home: tempfile::TempDir,
    state: PathBuf,
    binary: PathBuf,
    cua: Arc<Cua>,
}

fn bench(script: Value) -> Bench {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("cua-driver");
    let name = FAKE.file_name().unwrap().to_str().unwrap().to_string();
    let binary = root.join(VERSION).join(&name);
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::copy(&*FAKE, &binary).unwrap();
    let digest = install::digest(&binary).unwrap();
    let pin = Pin {
        file: "unused",
        size: 0,
        archive_sha256: "",
        binary: name.leak(),
        binary_size: 0,
        binary_sha256: digest.leak(),
    };
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("fake.json"), script.to_string()).unwrap();
    let mut cua = Cua::new(root.clone(), false);
    cua.install = Install::of(root, pin);
    cua.limits.grace = Duration::from_millis(500);
    Bench {
        _home: home,
        state,
        binary,
        cua: Arc::new(cua),
    }
}

impl Bench {
    async fn call(&self, tool: Tool) -> Result<Reply, Failure> {
        self.cua.call(tool, json!({}), &CancellationToken::new()).await
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.state.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The messages the stand-in got with this method.
    fn got(&self, method: &str) -> Vec<Value> {
        self.lines("messages.jsonl")
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|message| message["method"] == method)
            .collect()
    }

    fn pids(&self) -> Vec<u32> {
        self.lines("starts")
            .iter()
            .map(|pid| pid.parse().unwrap())
            .collect()
    }
}

/// Waits for the process to be gone; the test fails by its own time limit if it never is.
async fn gone(pid: u32) {
    let ended = async {
        while azazel_core::process::pid_alive(pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(20), ended)
        .await
        .unwrap_or_else(|_| panic!("process {pid} is still running"));
}

async fn until(what: impl Fn() -> bool) {
    let met = async {
        while !what() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    // Fails with `Elapsed` when it never happens.
    timeout(Duration::from_secs(20), met).await.unwrap();
}

#[tokio::test]
async fn it_starts_on_the_first_call_with_nothing_of_ours_and_ends_on_shutdown() {
    let bench = bench(json!({}));
    assert_eq!(bench.pids(), [0u32; 0], "nothing runs before a call");

    let reply = bench.call(Tool::Click).await.unwrap();
    assert_eq!((reply.effect, reply.text.as_str()), (Effect::Confirmed, "done"));
    bench
        .cua
        .call(
            Tool::ListWindows,
            json!({"session": "forged"}),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(bench.pids().len(), 1, "one driver for both");

    let start: Value =
        serde_json::from_slice(&std::fs::read(bench.state.join("start.json")).unwrap()).unwrap();
    assert_eq!(start["args"], json!(ARGS));
    let env = start["env"].as_object().unwrap();
    let allowed = |name: &str| {
        // Windows has hidden variables that start with `=`.
        name.starts_with('=')
            || PASSED.iter().chain(&HOMES).any(|a| a.eq_ignore_ascii_case(name))
            || OFF.iter().any(|(off, _)| *off == name)
            || name == "CUA_DRIVER_POLICY_FILE"
    };
    let others: Vec<&String> = env.keys().filter(|name| !allowed(name)).collect();
    assert!(others.is_empty(), "{others:?}");
    for (name, value) in OFF {
        assert_eq!(env[name], value);
    }
    let policy = std::fs::read_to_string(env["CUA_DRIVER_POLICY_FILE"].as_str().unwrap()).unwrap();
    assert!(
        policy.contains("tool: click") && !policy.contains("run_script"),
        "{policy}"
    );

    // The session name goes to the tools that take one, and only ours.
    let calls = bench.got("tools/call");
    assert_eq!(
        calls[0]["params"]["arguments"]["session"],
        bench.cua.session.as_str()
    );
    assert_eq!(calls[1]["params"]["arguments"], json!({}));

    bench.cua.shutdown().await;
    gone(bench.pids()[0]).await;
    let last = bench.got("tools/call").pop().unwrap();
    assert_eq!(last["params"]["name"], "end_session");
    assert!(bench.state.join("eof").exists(), "its stdin was closed");
}

#[tokio::test]
async fn a_driver_that_stays_after_its_stdin_closed_is_ended_with_the_handle() {
    let shut = bench(json!({ "linger": true }));
    shut.call(Tool::Click).await.unwrap();
    shut.cua.shutdown().await;
    gone(shut.pids()[0]).await;

    // Without a shutdown, as when azazel ends and the system closes its handles.
    let dropped = bench(json!({ "linger": true }));
    dropped.call(Tool::Click).await.unwrap();
    let pid = dropped.pids()[0];
    drop(dropped.cua);
    gone(pid).await;
}

#[tokio::test]
async fn a_changed_binary_and_another_version_are_not_used() {
    let changed = bench(json!({}));
    std::fs::write(&changed.binary, b"changed").unwrap();
    let failure = changed.call(Tool::ListWindows).await.unwrap_err();
    assert!(
        failure.to_string().contains("not the file azazel installed"),
        "{failure}"
    );
    assert_eq!(changed.pids(), [0u32; 0]);

    let other = bench(json!({ "version": "0.86.0" }));
    let failure = other.call(Tool::ListWindows).await.unwrap_err();
    assert!(failure.to_string().contains("0.86.0"), "{failure}");
    gone(other.pids()[0]).await;
    assert!(other.got("tools/call").is_empty());
}

#[tokio::test]
async fn a_driver_that_is_not_installed_is_used_as_soon_as_it_is() {
    let bench = bench(json!({}));
    let aside = bench.binary.with_extension("aside");
    std::fs::rename(&bench.binary, &aside).unwrap();
    for _ in 0..=MAX_FAILURES {
        let failure = bench.call(Tool::Click).await.unwrap_err();
        assert!(failure.to_string().contains("is not installed"), "{failure}");
    }
    std::fs::rename(&aside, &bench.binary).unwrap();
    bench.call(Tool::Click).await.unwrap();
}

#[tokio::test]
async fn a_driver_that_does_not_start_is_given_up_on() {
    let mut bench = bench(json!({ "start": "hang" }));
    Arc::get_mut(&mut bench.cua).unwrap().limits.start = Duration::from_secs(1);
    for _ in 0..MAX_FAILURES {
        let failure = bench.call(Tool::Click).await.unwrap_err();
        assert!(failure.to_string().contains("in time"), "{failure}");
    }
    let started = bench.pids().len();
    let failure = bench.call(Tool::Click).await.unwrap_err();
    assert!(failure.to_string().contains("not started again"), "{failure}");
    assert_eq!(bench.pids().len(), started);
    for pid in bench.pids() {
        gone(pid).await;
    }
}

#[tokio::test]
async fn a_driver_that_keeps_crashing_is_not_started_again() {
    let bench = bench(json!({ "calls": { "click": "die" } }));
    for _ in 0..MAX_FAILURES {
        assert_eq!(bench.call(Tool::Click).await.unwrap_err(), Failure::Lost);
    }
    let failure = bench.call(Tool::Click).await.unwrap_err();
    assert!(failure.to_string().contains("not started again"), "{failure}");
    assert_eq!(bench.pids().len(), MAX_FAILURES);
}

#[tokio::test]
async fn a_lost_read_is_made_once_more_and_a_lost_action_is_not() {
    let read = bench(json!({ "calls": { "list_windows": "die_once" } }));
    read.call(Tool::ListWindows).await.unwrap();
    assert_eq!(read.pids().len(), 2);

    for fault in ["die", "huge"] {
        let action = bench(json!({ "calls": { "click": fault } }));
        let failure = action.call(Tool::Click).await.unwrap_err();
        assert_eq!(failure, Failure::Lost, "{fault}");
        assert_eq!(action.got("tools/call").len(), 1, "{fault}");
        gone(action.pids()[0]).await;
        // The next call has a driver again.
        action.call(Tool::ListWindows).await.unwrap();
        assert_eq!(action.pids().len(), 2, "{fault}");
    }
}

/// A line that is not JSON is skipped, so the call it should have answered runs out of time.
#[tokio::test]
async fn a_malformed_answer_is_not_taken_for_one() {
    let mut bench = bench(json!({ "calls": { "click": "garbage" } }));
    Arc::get_mut(&mut bench.cua).unwrap().limits.call = Duration::from_secs(1);
    let failure = bench.call(Tool::Click).await.unwrap_err();
    assert!(failure.to_string().contains("did not answer"), "{failure}");
    assert_eq!(bench.got("tools/call").len(), 1, "an action is not made again");
    bench.call(Tool::ListWindows).await.unwrap();
    assert_eq!(bench.pids().len(), 1, "a driver that still answers is kept");
}

#[tokio::test]
async fn a_call_that_is_not_answered_times_out_and_the_driver_is_replaced() {
    let mut bench = bench(json!({ "calls": { "click": "hang" } }));
    Arc::get_mut(&mut bench.cua).unwrap().limits.call = Duration::from_secs(1);
    let failure = bench.call(Tool::Click).await.unwrap_err();
    assert!(failure.to_string().contains("did not answer"), "{failure}");
    assert_eq!(bench.got("notifications/cancelled").len(), 1);
    gone(bench.pids()[0]).await;
}

#[tokio::test]
async fn a_cancelled_call_stops_at_once_and_keeps_a_driver_that_answers() {
    for (fault, kept) in [("cancellable", true), ("hang", false)] {
        let bench = bench(json!({ "calls": { "click": fault } }));
        let cancel = CancellationToken::new();
        let asked = async {
            until(|| !bench.got("tools/call").is_empty()).await;
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(bench.cua.call(Tool::Click, json!({}), &cancel), asked);
        assert_eq!(result.unwrap_err(), Failure::Stopped, "{fault}");
        assert_eq!(bench.got("notifications/cancelled").len(), 1, "{fault}");
        bench.call(Tool::ListWindows).await.unwrap();
        assert_eq!(bench.pids().len() == 1, kept, "{fault}");
    }
}

#[tokio::test]
async fn shutdown_ends_a_call_under_way() {
    let bench = bench(json!({ "calls": { "click": "hang" } }));
    let cancel = CancellationToken::new();
    let asked = async {
        until(|| !bench.got("tools/call").is_empty()).await;
        bench.cua.shutdown().await;
    };
    let (result, ()) = tokio::join!(bench.cua.call(Tool::Click, json!({}), &cancel), asked);
    assert_eq!(result.unwrap_err(), Failure::Stopped);
    gone(bench.pids()[0]).await;
}

#[tokio::test]
async fn the_drivers_refusals_have_names() {
    for (code, expected) in [
        ("stale_element_token", Failure::Stale),
        ("background_unavailable", Failure::Unavailable("done".to_string())),
        ("background_uipi_blocked", Failure::Elevated),
        ("user_busy", Failure::UserBusy),
        ("something_else", Failure::Other("done".to_string())),
    ] {
        let bench = bench(json!({ "calls": { "click": format!("refuse:{code}") } }));
        assert_eq!(bench.call(Tool::Click).await.unwrap_err(), expected, "{code}");
    }
}

#[tokio::test]
async fn stderr_is_logged_cut_and_redacted() {
    let secret = "Authorization: Bearer sk-ant-REDACTED";
    let text = format!("{secret}\n{}\nlast\n", "x".repeat(5000));
    let mut lines = Vec::new();
    log(text.as_bytes(), |line| lines.push(line)).await;
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(!lines[0].contains("abcdefghij"), "{}", lines[0]);
    assert_eq!(lines[1].len(), MAX_LOG_LINE);
    assert_eq!(lines[2], "last");
}
