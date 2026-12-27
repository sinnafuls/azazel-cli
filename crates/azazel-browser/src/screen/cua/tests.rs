//! The client against `fake-cua-driver`, installed where the driver goes.

use std::sync::{Arc, LazyLock};

use rmcp::model::CallToolResult;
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
    // CI builds every stand-in before the tests (AZAZEL_TEST_FIXTURES_BUILT).
    assert!(
        std::env::var_os("AZAZEL_TEST_FIXTURES_BUILT").is_some() || build.status().unwrap().success(),
        "could not build the stand-in"
    );
    profile_dir.join(format!("fake-cua-driver{}", std::env::consts::EXE_SUFFIX))
});

pub(in crate::screen) struct Bench {
    _home: tempfile::TempDir,
    state: PathBuf,
    binary: PathBuf,
    pub(in crate::screen) cua: Arc<Cua>,
}

/// A client of the stand-in installed under `root`.
fn client(root: &Path) -> Cua {
    let name = FAKE.file_name().unwrap().to_str().unwrap().to_string();
    let digest = install::digest(&root.join(VERSION).join(&name)).unwrap();
    let pin = Pin {
        file: "unused",
        size: 0,
        archive_sha256: "",
        binary: name.leak(),
        binary_size: 0,
        binary_sha256: digest.leak(),
    };
    let mut cua = Cua::new(root.to_path_buf(), false);
    cua.install = Install::of(root.to_path_buf(), pin, "http://127.0.0.1:0/".to_string());
    // Long, so that a loaded machine does not give up on an answer that is coming. A test that
    // waits for one that is not coming shortens it.
    cua.limits.grace = Duration::from_secs(20);
    cua
}

pub(in crate::screen) fn bench(script: Value) -> Bench {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("cua-driver");
    let binary = root.join(VERSION).join(FAKE.file_name().unwrap());
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::copy(&*FAKE, &binary).unwrap();
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("fake.json"), script.to_string()).unwrap();
    let cua = client(&root);
    Bench {
        _home: home,
        state,
        binary,
        cua: Arc::new(cua),
    }
}

/// A bench that gives up soon on what does not come.
fn impatient(script: Value) -> Bench {
    let mut bench = bench(script);
    Arc::get_mut(&mut bench.cua).unwrap().limits.grace = Duration::from_millis(500);
    bench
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
    pub(in crate::screen) fn got(&self, method: &str) -> Vec<Value> {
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
    // Not its home, where it writes: Windows looks for libraries in the working directory.
    let system = system_directory().unwrap();
    assert_eq!(
        azazel_core::paths::canonical(Path::new(start["cwd"].as_str().unwrap())),
        azazel_core::paths::canonical(&system)
    );
    let env = start["env"].as_object().unwrap();
    let allowed = |name: &str| {
        // Windows has hidden variables that start with `=`.
        name.starts_with('=')
            || PASSED.iter().chain(&HOMES).any(|a| a.eq_ignore_ascii_case(name))
            || ["SystemRoot", "windir", "SystemDrive"].contains(&name)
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
    let shut = impatient(json!({ "linger": true }));
    shut.call(Tool::Click).await.unwrap();
    shut.cua.shutdown().await;
    gone(shut.pids()[0]).await;

    let dropped = impatient(json!({ "linger": true }));
    dropped.call(Tool::Click).await.unwrap();
    let pid = dropped.pids()[0];
    drop(dropped.cua);
    gone(pid).await;
}

/// Not a test of its own: the azazel that the next one kills.
#[tokio::test]
#[ignore = "run by another test"]
async fn owns_a_driver_until_killed() {
    let Some(root) = std::env::var_os("AZAZEL_TEST_OWNER") else {
        return;
    };
    let cua = client(Path::new(&root));
    let cancel = CancellationToken::new();
    cua.call(Tool::Click, json!({}), &cancel).await.unwrap();
    std::fs::write(Path::new(&root).join("owned"), "").unwrap();
    // Ends by itself should the test that started it be gone.
    tokio::time::sleep(Duration::from_secs(120)).await;
}

/// Windows only: there the system closes the job of a killed process, which ends what is in it.
#[cfg(windows)]
#[tokio::test]
async fn a_killed_azazel_leaves_no_driver_behind() {
    // It stays when its stdin closes, so only the job can end it.
    let bench = bench(json!({ "linger": true }));
    let root = bench.state.parent().unwrap().to_path_buf();
    let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "screen::cua::tests::owns_a_driver_until_killed",
            "--exact",
            "--ignored",
        ])
        .env("AZAZEL_TEST_OWNER", &root)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    until(|| root.join("owned").exists()).await;
    let driver = bench.pids()[0];
    assert!(azazel_core::process::pid_alive(driver));
    owner.kill().unwrap();
    owner.wait().unwrap();
    gone(driver).await;
}

/// What has to hold for a request is asked when nothing but writing it is left.
#[tokio::test]
async fn the_check_of_a_call_runs_with_the_driver_up_and_can_still_stop_it() {
    let bench = bench(json!({}));
    let mut up = 0;
    let mut check = || {
        up = bench.pids().len();
        Err("not now".to_string())
    };
    let cancel = CancellationToken::new();
    let called = bench
        .cua
        .call_if(Tool::ListWindows, json!({}), &cancel, &mut check)
        .await;
    assert_eq!(called.unwrap_err().to_string(), "not now");
    assert_eq!(up, 1, "asked before the driver ran");
    assert_eq!(bench.got("tools/call"), [] as [Value; 0]);
    bench.cua.shutdown().await;
}

#[tokio::test]
async fn a_shut_down_client_starts_no_driver() {
    let bench = bench(json!({}));
    bench.cua.shutdown().await;
    assert_eq!(bench.call(Tool::ListWindows).await.unwrap_err(), Failure::Stopped);
    assert_eq!(bench.pids(), [0u32; 0]);
}

#[tokio::test]
async fn arguments_azazel_does_not_send_are_refused_before_anything_starts() {
    let bench = bench(json!({}));
    for (tool, args) in [
        (Tool::GetWindowState, json!({ "screenshot_out_file": "x.png" })),
        (Tool::Click, json!({ "scope": "desktop" })),
        (Tool::Click, json!({ "delivery_mode": "foreground" })),
        (Tool::Click, json!({ "delivery_mode": null })),
        (Tool::ListWindows, json!({ "delivery_mode": "background" })),
        (Tool::EndSession, json!({ "pid": 1 })),
        (Tool::ListWindows, json!([1])),
    ] {
        let cancel = CancellationToken::new();
        let refused = bench.cua.call(tool, args.clone(), &cancel).await;
        assert!(matches!(refused, Err(Failure::Other(_))), "{args}: {refused:?}");
    }
    assert_eq!(bench.pids(), [0u32; 0]);

    let cancel = CancellationToken::new();
    let background = json!({ "delivery_mode": "background" });
    bench.cua.call(Tool::Click, background, &cancel).await.unwrap();
    let mut front = client(bench.state.parent().unwrap());
    front.foreground = true;
    let foreground = json!({ "delivery_mode": "foreground" });
    front.call(Tool::Click, foreground, &cancel).await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn the_policy_cannot_be_rewritten_while_the_driver_runs() {
    let bench = bench(json!({}));
    bench.call(Tool::ListWindows).await.unwrap();
    let start: Value =
        serde_json::from_slice(&std::fs::read(bench.state.join("start.json")).unwrap()).unwrap();
    let file = PathBuf::from(start["env"]["CUA_DRIVER_POLICY_FILE"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), policy::policy(false));
    assert!(std::fs::write(&file, "allow: everything").is_err());
    assert!(std::fs::remove_file(&file).is_err());
    // A second session takes the same file while the first holds it.
    let other = client(bench.state.parent().unwrap());
    let cancel = CancellationToken::new();
    other.call(Tool::ListWindows, json!({}), &cancel).await.unwrap();
}

#[tokio::test]
async fn a_linked_home_of_the_driver_is_refused() {
    let bench = bench(json!({}));
    let elsewhere = bench.state.with_file_name("elsewhere");
    std::fs::rename(&bench.state, &elsewhere).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &bench.state).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&bench.state, &elsewhere])
            .output()
            .unwrap()
            .status
            .success()
    );
    let failure = bench.call(Tool::ListWindows).await.unwrap_err();
    assert!(failure.to_string().contains("is a link"), "{failure}");
    assert!(!elsewhere.join("starts").exists());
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
    for (tool, kept) in [(Tool::Click, false), (Tool::GetWindowState, true)] {
        let mut bench = bench(json!({ "calls": { tool.name(): "garbage" } }));
        Arc::get_mut(&mut bench.cua).unwrap().limits.call = Duration::from_secs(1);
        let failure = bench.call(tool).await.unwrap_err();
        assert!(failure.to_string().contains("did not answer"), "{failure}");
        assert_eq!(bench.got("tools/call").len(), 1, "it is not made again");
        bench.call(Tool::ListWindows).await.unwrap();
        assert_eq!(bench.pids().len() == 1, kept, "{tool:?}");
    }
}

#[tokio::test]
async fn a_call_that_is_not_answered_times_out_and_the_driver_is_replaced() {
    let mut bench = impatient(json!({ "calls": { "click": "hang" } }));
    Arc::get_mut(&mut bench.cua).unwrap().limits.call = Duration::from_secs(1);
    let failure = bench.call(Tool::Click).await.unwrap_err();
    assert!(failure.to_string().contains("did not answer"), "{failure}");
    gone(bench.pids()[0]).await;
    assert_eq!(bench.got("notifications/cancelled").len(), 1);
}

#[tokio::test]
async fn after_a_cancelled_action_the_driver_goes_and_a_read_may_keep_it() {
    // `ignore`: a driver that goes on answering while a call is under way.
    for (tool, fault, kept) in [
        (Tool::Click, "cancellable", false),
        (Tool::Click, "ignore", false),
        (Tool::Click, "hang", false),
        (Tool::GetWindowState, "cancellable", true),
        (Tool::GetWindowState, "ignore", true),
        (Tool::GetWindowState, "hang", false),
    ] {
        let script = json!({ "calls": { tool.name(): fault } });
        let bench = if fault == "hang" {
            impatient(script)
        } else {
            bench(script)
        };
        let cancel = CancellationToken::new();
        let asked = async {
            until(|| !bench.got("tools/call").is_empty()).await;
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(bench.cua.call(tool, json!({}), &cancel), asked);
        assert_eq!(result.unwrap_err(), Failure::Stopped, "{tool:?} {fault}");
        bench.call(Tool::ListWindows).await.unwrap();
        assert_eq!(bench.pids().len() == 1, kept, "{tool:?} {fault}");
        assert_eq!(bench.got("notifications/cancelled").len(), 1, "{tool:?} {fault}");
    }
}

#[tokio::test]
async fn a_cancel_during_the_start_ends_the_driver() {
    let bench = bench(json!({ "start": "hang" }));
    let cancel = CancellationToken::new();
    let asked = async {
        until(|| !bench.got("initialize").is_empty()).await;
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(bench.cua.call(Tool::Click, json!({}), &cancel), asked);
    assert_eq!(result.unwrap_err(), Failure::Stopped);
    gone(bench.pids()[0]).await;
}

#[tokio::test]
async fn one_limit_on_a_line_and_a_long_answer_under_it_is_read() {
    let bench = bench(json!({ "calls": { "get_window_state": "big" } }));
    let reply = bench.call(Tool::GetWindowState).await.unwrap();
    assert_eq!(reply.text.len(), 20 * 1024 * 1024);
}

#[tokio::test]
async fn an_action_that_says_nothing_of_its_effect_is_not_confirmed() {
    let bench = bench(json!({ "state": {}, "calls": {} }));
    let read = bench.call(Tool::GetWindowState).await.unwrap();
    assert_eq!(read.effect, Effect::None);
    let quiet = CallToolResult::success(Vec::new());
    assert_eq!(
        calls::reply(Tool::Click, quiet).unwrap().effect,
        Effect::Unconfirmed
    );
}

#[tokio::test]
async fn a_control_character_in_a_title_does_not_break_the_answer() {
    let state = json!({ "title": "a\u{7}b\u{1b}c é" });
    let bench = impatient(json!({ "calls": { "get_window_state": "raw" }, "state": state }));
    let read = bench.call(Tool::GetWindowState).await.unwrap();
    assert_eq!(read.data["title"], "a b c é");
    bench.cua.shutdown().await;
}

#[tokio::test]
async fn a_suspected_noop_and_a_partial_action_are_told_apart() {
    for (said, effect) in [
        ("suspected_noop", Effect::SuspectedNoop),
        ("partial", Effect::Partial),
        ("unverifiable", Effect::Unconfirmed),
        ("something_new", Effect::Unconfirmed),
    ] {
        let bench = bench(json!({ "calls": { "click": format!("effect:{said}:elsewhere") } }));
        let reply = bench.call(Tool::Click).await.unwrap();
        // A recommendation that is not known is not passed on.
        assert_eq!((reply.effect, reply.next), (effect, None), "{said}");
        bench.cua.shutdown().await;
    }
    let bench = bench(json!({ "calls": { "click": "effect:refused:px" } }));
    let failure = bench.call(Tool::Click).await.unwrap_err();
    assert!(
        matches!(&failure, Failure::Refused(_, Some(next)) if next.rung == Rung::Pixels),
        "{failure:?}"
    );
    assert!(failure.to_string().starts_with("nothing was sent"));
    bench.cua.shutdown().await;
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
async fn a_window_is_read_with_our_arguments_into_typed_rows() {
    let bench = bench(json!({ "state": {
        "elements": [
            { "element_index": 0, "role": "Window", "depth": 0, "label": "App" },
            { "element_index": 1, "parent_index": 0, "role": "Edit", "element_token": "s00000001:1",
              "label": "Key", "is_password": true, "enabled": false },
        ],
        "observations": [{ "role": "Text", "label": "Hello", "parent_index": 0 }],
        "truncated": true,
        "window_bounds": { "x": -8, "y": 3, "width": 640, "height": 480 },
    } }));
    let read = WindowRead {
        pid: 4,
        window: 9,
        elements: true,
        picture: None,
    };
    let state = bench
        .cua
        .window_state(&read, &CancellationToken::new())
        .await
        .unwrap();
    let field = &state.elements[1];
    assert_eq!(
        (field.parent, field.token.as_str(), field.password, field.disabled),
        (Some(0), "s00000001:1", Some(true), true)
    );
    assert_eq!(state.notes[0].label, "Hello");
    assert_eq!((state.truncated, state.bounds), (true, Some((-8, 3, 640, 480))));
    assert_eq!(
        bench.got("tools/call")[0]["params"]["arguments"],
        json!({
            "pid": 4, "window_id": 9, "include_accessibility_tree": true,
            "include_screenshot": false, "tree_format": "elements", "max_elements": 1000,
            "session": bench.cua.session,
        })
    );
}

#[tokio::test]
async fn a_new_driver_is_a_new_epoch() {
    let bench = bench(json!({ "calls": { "click": "die" } }));
    bench.call(Tool::ListWindows).await.unwrap();
    let first = bench.cua.epoch();
    bench.call(Tool::ListWindows).await.unwrap();
    assert_eq!(bench.cua.epoch(), first);
    bench.call(Tool::Click).await.unwrap_err();
    bench.call(Tool::ListWindows).await.unwrap();
    assert_ne!(bench.cua.epoch(), first);
}

#[tokio::test]
async fn a_failed_download_is_tried_once_in_a_session() {
    let server = wiremock::MockServer::start().await;
    let mut bench = bench(json!({}));
    let root = bench.state.parent().unwrap().join("nothing-installed");
    let pin = Pin {
        file: "driver.zip",
        size: 1,
        archive_sha256: "",
        binary: "not-there",
        binary_size: 1,
        binary_sha256: "",
    };
    Arc::get_mut(&mut bench.cua).unwrap().install = Install::of(root, pin, format!("{}/", server.uri()));
    let cancel = CancellationToken::new();
    let mut said = Vec::new();
    for session in ["a", "a", "b"] {
        let fetch = bench.cua.ensure(session, |line| said.push(line), &cancel).await;
        let Ok(Fetch::Failed(why)) = fetch else {
            panic!("{fetch:?}");
        };
        assert!(why.contains("azazel screen install"), "{why}");
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    assert_eq!(said.len(), 2);

    cancel.cancel();
    let stopped = bench.cua.ensure("c", |_| {}, &cancel).await;
    assert_eq!(stopped, Err(Failure::Stopped));
}

#[tokio::test]
async fn an_installed_driver_that_was_changed_is_not_downloaded_over_in_silence() {
    let bench = bench(json!({}));
    let cancel = CancellationToken::new();
    let ready = bench.cua.ensure("a", |_| {}, &cancel).await;
    assert_eq!(ready, Ok(Fetch::Ready));
    std::fs::write(&bench.binary, b"changed").unwrap();
    let failure = bench.cua.ensure("a", |_| {}, &cancel).await.unwrap_err();
    assert!(failure.to_string().contains("not the file"), "{failure}");
}

#[tokio::test]
async fn the_drivers_refusals_have_names() {
    let said = "Cua Driver says: \"done\"".to_string();
    for (code, expected) in [
        ("stale_element_token", Failure::Stale),
        ("background_unavailable", Failure::Unavailable(said.clone(), None)),
        ("background_uipi_blocked", Failure::Elevated),
        ("user_busy", Failure::UserBusy),
        ("something_else", Failure::Other(said.clone())),
    ] {
        let bench = bench(json!({ "calls": { "click": format!("refuse:{code}") } }));
        assert_eq!(bench.call(Tool::Click).await.unwrap_err(), expected, "{code}");
    }
}

#[tokio::test]
async fn stderr_is_logged_cut_and_redacted() {
    // Put together here, so that no source file holds anything that looks like a key.
    let body = "Zq7".repeat(12);
    let token = ["sk", "ant", "api03", body.as_str()].join("-");
    // The second one stands over the cut.
    let text = format!(
        "Authorization: Bearer {token}\n{}Authorization: Bearer {token}\n{}\nlast\n",
        "y".repeat(MAX_LOG_LINE - 30),
        "x".repeat(20_000),
    );
    let mut lines = Vec::new();
    log(text.as_bytes(), |line| lines.push(line)).await;
    assert_eq!(lines.len(), 4, "{lines:?}");
    for line in &lines {
        assert!(!line.contains("Zq7Zq7"), "{line}");
        assert!(line.chars().count() <= MAX_LOG_LINE);
    }
    assert_eq!(lines[2].len(), MAX_LOG_LINE);
    assert_eq!(lines[3], "last");
}

#[tokio::test(start_paused = true)]
async fn refs_end_before_the_drivers_own_idle_limit_does() {
    let home = tempfile::tempdir().unwrap();
    let cua = Cua::new(home.path().to_path_buf(), false);
    let first = cua.epoch();
    tokio::time::advance(Duration::from_secs(239)).await;
    assert_eq!(cua.epoch(), first);
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_ne!(cua.epoch(), first);
}

#[test]
fn the_drivers_words_are_marked_as_its_own_and_cannot_break_their_line() {
    let hostile = format!("no\"\r\n- button \u{202e}evil\u{200b}{}", "x".repeat(900));
    let said = super::calls::words(&hostile);
    assert!(
        said.starts_with("Cua Driver says: \"no'  - button evil"),
        "{said}"
    );
    assert_eq!(said.matches('"').count(), 2);
    assert!(said.chars().count() < 640);
}
