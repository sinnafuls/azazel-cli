//! What goes to GitHub and what stays: a session shared as a secret gist, and `azazel bug`,
//! which writes its zip on this machine and opens an issue only with the summary. GitHub is
//! `fake-gh`, a stand-in that keeps what it is given.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::Output;
use std::sync::LazyLock;

use crate::common::fixture_program;
use assert_cmd::Command;
use azazel_cli::share::{self, Shared};
use azazel_core::SessionStore;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static FIXTURE: LazyLock<PathBuf> = LazyLock::new(|| fixture_program("fake-gh"));

/// A key as a provider gives one out; it must not leave the machine.
const KEY: &str = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
const PROMPT: &str =
    "why does deploy fail with ANTHROPIC_API_KEY=sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 ?";

struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    /// A project, a home with a provider key written into its config and a log, and `gh` in a
    /// directory put first on `PATH`; `signed_in` is whether that `gh` has an account.
    fn new(signed_in: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["project/.git", "home/logs", "bin/gh-data"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        std::fs::copy(
            &*FIXTURE,
            dir.path()
                .join("bin")
                .join(format!("gh{}", std::env::consts::EXE_SUFFIX)),
        )
        .unwrap();
        if signed_in {
            std::fs::write(dir.path().join("bin/gh-data/signed-in"), "").unwrap();
        }
        std::fs::write(
            dir.path().join("home/config.toml"),
            "[providers.corp]\napi = \"openai-chat\"\nbase_url = \"https://llm.corp.example/v1\"\n\
             api_key = \"corp-key-in-plain-text\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("home/logs/azazel.log"),
            format!("WARN request failed, key was {KEY}\n"),
        )
        .unwrap();
        Sandbox { dir }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn gh(&self) -> PathBuf {
        self.path("bin")
            .join(format!("gh{}", std::env::consts::EXE_SUFFIX))
    }

    /// `azazel` in this sandbox, with the stand-in `gh` first on `PATH`.
    fn command(&self) -> Command {
        let mut path = vec![self.path("bin")];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut command = Command::cargo_bin("azazel").unwrap();
        command
            .env("AZAZEL_HOME", self.path("home"))
            .env("PATH", std::env::join_paths(path).unwrap())
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .arg("--cwd")
            .arg(self.path("project"));
        command
    }

    /// One prompt answered by the scripted lead: the session the tests share and report.
    fn converse(&self) -> SessionStore {
        let script = json!({ "lead": [{ "reply": { "text": "The key is not valid." } }] });
        std::fs::write(self.path("script.json"), script.to_string()).unwrap();
        let output = self
            .command()
            .env("AZAZEL_MOCK_SCRIPT", self.path("script.json"))
            .args(["--model", "mock/lead", "--mode", "auto"])
            .args(["--set", "memory.auto_extract=false"])
            .args(["--set", "memory.auto_index=false"])
            .args(["--set", "session.auto_name=false"])
            .args(["-p", PROMPT])
            .write_stdin("")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let paths =
            azazel_core::Paths::discover(&self.path("project"), Some(&self.path("home").to_string_lossy()));
        let latest = SessionStore::list(&paths.sessions_dir()).remove(0);
        SessionStore::open(&latest.path).unwrap()
    }

    fn bug(&self, args: &[&str]) -> Output {
        self.command()
            .arg("bug")
            .args(args)
            .write_stdin("")
            .output()
            .unwrap()
    }

    /// The reports written so far, oldest first, each as its files by name.
    fn reports(&self) -> Vec<BTreeMap<String, String>> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.path("home/reports"))
            .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default();
        files.sort();
        files
            .iter()
            .map(|file| {
                let mut archive = zip::ZipArchive::new(std::fs::File::open(file).unwrap()).unwrap();
                let mut out = BTreeMap::new();
                for index in 0..archive.len() {
                    let mut entry = archive.by_index(index).unwrap();
                    let mut text = String::new();
                    entry.read_to_string(&mut text).unwrap();
                    out.insert(entry.name().unwrap().to_string(), text);
                }
                out
            })
            .collect()
    }

    /// What the stand-in `gh` was run with, one call per line.
    fn gh_calls(&self) -> String {
        std::fs::read_to_string(self.path("bin/gh-data/calls.log")).unwrap_or_default()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_shared_as_a_secret_gist_without_its_secrets() {
    let sandbox = Sandbox::new(true);
    let session = tokio::task::block_in_place(|| sandbox.converse());
    let shared = Shared::of(&session).unwrap();
    let link = shared.upload(&sandbox.gh()).await.unwrap();
    assert_eq!(
        link,
        "https://gist.github.com/tester/0123456789abcdef0123456789abcdef"
    );

    // One call, and nothing in it that would make the gist public.
    let calls = sandbox.gh_calls();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(
        calls.starts_with("gist\tcreate\t--desc\t") && !calls.contains("--public"),
        "{calls}"
    );
    let gist = sandbox.path("bin/gh-data/gist");
    let markdown = std::fs::read_to_string(gist.join(format!("azazel-session-{}.md", session.id()))).unwrap();
    let page =
        std::fs::read_to_string(gist.join(format!("azazel-session-{}.view.html", session.id()))).unwrap();
    for file in [&markdown, &page] {
        assert!(file.contains("why does deploy fail") && file.contains("The key is not valid."));
        assert!(!file.contains("abcdefghij"), "the key was uploaded");
    }
    assert_eq!(
        std::fs::read_to_string(gist.join(".description")).unwrap(),
        format!("azazel session {}", session.id())
    );

    // Not signed in: nothing is uploaded and `gh` says what to do.
    let nobody = Sandbox::new(false);
    let why = shared.upload(&nobody.gh()).await.unwrap_err();
    assert!(
        why.starts_with("`gh gist create` failed: ") && why.contains("gh auth login"),
        "{why}"
    );
    assert!(!nobody.path("bin/gh-data/gist").exists());

    // An issue goes to the repository it is told, with the text it is given.
    let issue = share::open_issue(&sandbox.gh(), "owner/project", "It broke", "This is how.\n")
        .await
        .unwrap();
    assert_eq!(issue, "https://github.com/owner/project/issues/7");
    assert_eq!(
        std::fs::read_to_string(sandbox.path("bin/gh-data/issue.md")).unwrap(),
        "It broke\n\nThis is how.\n"
    );
}

#[test]
fn a_bug_report_stays_on_the_machine_and_its_issue_carries_the_summary() {
    let sandbox = Sandbox::new(true);
    sandbox.converse();

    // Not at a terminal and without flags: the report is written, nothing is asked, nothing
    // leaves, and the conversation is not in it.
    let output = sandbox.bug(&["the", "status line flickers"]);
    assert!(output.status.success(), "{output:?}");
    let said = text(&output.stdout);
    assert!(said.starts_with("bug report written to "), "{said}");
    assert!(said.contains("azazel bug --issue"), "{said}");
    assert_eq!(sandbox.gh_calls(), "");
    let reports = sandbox.reports();
    let names: Vec<&str> = reports[0].keys().map(String::as_str).collect();
    assert_eq!(names, ["config.toml", "doctor.txt", "log.txt", "report.md"]);
    let report = &reports[0];
    assert!(report["report.md"].starts_with("# azazel bug report\n\nthe status line flickers\n"));
    assert!(report["report.md"].contains(&format!("- azazel: {}", env!("CARGO_PKG_VERSION"))));
    assert!(report["report.md"].contains(&format!("- system: {}", std::env::consts::OS)));
    assert!(report["doctor.txt"].contains("config: loaded"));
    // The settings without the key in them, the log without the key it printed.
    let config: toml::Table = report["config.toml"].parse().unwrap();
    assert_eq!(config["providers"]["corp"]["api_key"].as_str(), Some("[removed]"));
    assert_eq!(
        config["providers"]["corp"]["base_url"].as_str(),
        Some("https://llm.corp.example/v1")
    );
    assert!(report["log.txt"].starts_with("WARN request failed, key was [redacted:"));
    for (name, file) in report {
        assert!(
            !file.contains("corp-key-in-plain-text") && !file.contains("abcdefghij"),
            "{name}"
        );
    }

    // With the conversation, and an issue: the zip gains the page, the issue gets the summary
    // and none of the files.
    let output = sandbox.bug(&["--transcript", "--issue", "deploy fails"]);
    assert!(output.status.success(), "{output:?}");
    let said = text(&output.stdout);
    assert!(
        said.trim_end()
            .ends_with("issue opened: https://github.com/sinnafuls/azazel-cli/issues/7"),
        "{said}"
    );
    let reports = sandbox.reports();
    assert_eq!(reports.len(), 2);
    let page = &reports[1]["transcript.html"];
    assert!(page.contains("why does deploy fail") && page.contains("The key is not valid."));
    assert!(!page.contains("abcdefghij"));
    let calls = sandbox.gh_calls();
    assert!(
        calls
            .starts_with("issue\tcreate\t--repo\tsinnafuls/azazel-cli\t--title\tdeploy fails\t--body-file\t"),
        "{calls}"
    );
    let issue = std::fs::read_to_string(sandbox.path("bin/gh-data/issue.md")).unwrap();
    assert!(
        issue.starts_with("deploy fails\n\ndeploy fails\n\n- azazel: "),
        "{issue}"
    );
    assert!(issue.contains("`azazel doctor` found"));
    assert!(!issue.contains("why does deploy fail") && !issue.contains("WARN request failed"));
}

#[test]
fn an_issue_that_cannot_be_opened_leaves_the_report_and_says_why() {
    let sandbox = Sandbox::new(false);
    let output = sandbox.bug(&["--issue", "it broke"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(text(&output.stdout).starts_with("bug report written to "));
    let why = text(&output.stderr);
    assert!(
        why.starts_with("azazel: no issue was opened: `gh issue create` failed: ")
            && why.contains("gh auth login"),
        "{why}"
    );
    assert_eq!(sandbox.reports().len(), 1);

    // A session that was asked for and is not there is an error before anything is written.
    let output = sandbox.bug(&["--session", "no-such-session"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(sandbox.reports().len(), 1);
}

/// `azazel` with the one provider `corp` at `server`, and nothing of this machine's
/// environment that could name a real one.
fn doctor(server: &MockServer, args: &[&str]) -> Output {
    let provider = format!("base_url = \"{}/v1\"\napi_key = \"{KEY}\"\n", server.uri());
    doctor_with(&provider, None, args).0
}

/// `azazel doctor` with `corp` configured by the lines `provider` and `auth` in `auth.json`:
/// what it printed, and what it logged.
fn doctor_with(provider: &str, auth: Option<serde_json::Value>, args: &[&str]) -> (Output, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project/.git")).unwrap();
    std::fs::create_dir_all(dir.path().join("home")).unwrap();
    std::fs::write(
        dir.path().join("home/config.toml"),
        format!(
            "[roles]\ndefault = [\"corp/corp-small\"]\n[providers.corp]\napi = \"openai-chat\"\n{provider}"
        ),
    )
    .unwrap();
    if let Some(auth) = auth {
        std::fs::write(dir.path().join("home/auth.json"), auth.to_string()).unwrap();
    }
    let mut command = Command::cargo_bin("azazel").unwrap();
    command.env_clear();
    for name in ["PATH", "SystemRoot", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let output = command
        .env("AZAZEL_HOME", dir.path().join("home"))
        .env("HOME", dir.path())
        .env("USERPROFILE", dir.path())
        .arg("--cwd")
        .arg(dir.path().join("project"))
        .args(["--debug", "doctor"])
        .args(args)
        .write_stdin("")
        .output()
        .unwrap();
    let log = std::fs::read_to_string(dir.path().join("home/logs/azazel.log")).unwrap_or_default();
    (output, log)
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_live_reports_a_rejected_key_without_printing_it() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": { "message": format!("bad key {KEY}, request body-marker") }
        })))
        .mount(&server)
        .await;

    let provider = format!("base_url = \"{}/v1\"\napi_key = \"{KEY}\"\n", server.uri());
    let (output, log) = doctor_with(&provider, None, &["--live", "--spend"]);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert_eq!(output.status.code(), Some(1), "{out}{err}");
    assert!(out.contains("FAIL  provider corp: credential rejected"), "{out}");
    for hidden in [KEY, "body-marker"] {
        assert!(!out.contains(hidden) && !err.contains(hidden), "{out}{err}");
        assert!(!log.contains(hidden), "{log}");
    }
    // A provider that rejects the credential is not sent a request that would be paid for.
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_sends_nothing_by_default() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [{ "id": "corp-small" }] })))
        .mount(&server)
        .await;
    let reply = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\n\
                 data: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(reply, "text/event-stream"))
        .mount(&server)
        .await;
    let sent = async || server.received_requests().await.unwrap();

    let offline = doctor(&server, &[]);
    assert!(offline.status.success(), "{offline:?}");
    assert!(!doctor(&server, &["--spend"]).status.success());
    assert!(sent().await.is_empty());

    let live = doctor(&server, &["--live"]);
    let out = text(&live.stdout);
    assert!(live.status.success(), "{live:?}");
    assert!(out.contains("provider corp: works, 1 models listed"), "{out}");
    assert!(
        sent()
            .await
            .iter()
            .all(|request| request.method.as_str() == "GET")
    );

    let spent = doctor(&server, &["--live", "--spend"]);
    let out = text(&spent.stdout);
    assert!(spent.status.success(), "{spent:?}");
    assert!(out.contains("uses your accounts"), "{out}");
    assert!(out.contains("works, corp-small answered a request"), "{out}");
    let posts: Vec<_> = sent()
        .await
        .into_iter()
        .filter(|request| request.method.as_str() == "POST")
        .collect();
    assert_eq!(posts.len(), 1);
    let body: serde_json::Value = posts[0].body_json().unwrap();
    let cap = body
        .get("max_tokens")
        .or_else(|| body.get("max_completion_tokens"));
    assert_eq!(cap, Some(&json!(16)), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_live_only_warns_about_a_rate_limit_or_an_unreachable_server() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let limited = doctor(&server, &["--live"]);
    let out = text(&limited.stdout);
    assert!(limited.status.success(), "{limited:?}");
    assert!(
        out.contains("warn  provider corp: answered with an error: rate limited"),
        "{out}"
    );

    // A port nothing listens on any more.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let provider = format!("base_url = \"http://{closed}/v1\"\napi_key = \"{KEY}\"\n");
    let (gone, _) = doctor_with(&provider, None, &["--live"]);
    let out = text(&gone.stdout);
    assert!(gone.status.success(), "{gone:?}");
    assert!(out.contains("warn  provider corp: could not be reached"), "{out}");
}

#[test]
fn doctor_live_does_not_print_what_a_failing_key_command_wrote() {
    // The marker is put together by the shell, so that it is not in the command itself.
    let command = if cfg!(windows) {
        "echo leak^ed-marker 1>&2 & exit 1"
    } else {
        "printf 'leak%s' ed-marker >&2; exit 1"
    };
    let provider = format!("base_url = \"http://127.0.0.1:9/v1\"\napi_key_command = \"{command}\"\n");
    let (output, log) = doctor_with(&provider, None, &["--live"]);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{out}{err}");
    assert!(
        out.contains("warn  provider corp: could not get the credential"),
        "{out}{err}"
    );
    for shown in [&out, &err, &log] {
        assert!(!shown.contains("leaked-marker"), "{shown}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_live_tries_a_failing_renewal_once_and_skips_the_provider() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let provider = format!(
        "base_url = \"{0}/v1\"\n[providers.corp.oauth]\nflow = \"pkce\"\nclient_id = \"c\"\n\
         authorize_url = \"{0}/authorize\"\ntoken_url = \"{0}/token\"\n",
        server.uri()
    );
    // Due, and still good for a minute: a request's own renewal would fall back on it and try
    // again.
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 60_000;
    let auth = json!({ "corp": { "type": "oauth", "access": "a1", "refresh": "r1", "expires": expires } });

    let (output, _) = doctor_with(&provider, Some(auth), &["--live", "--spend"]);
    let out = text(&output.stdout);
    assert!(out.contains("warn  provider corp:"), "{out}");
    let paths: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_string())
        .collect();
    assert_eq!(paths, ["/token"], "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_live_warns_when_listing_is_refused_and_still_sends_the_request() {
    let reply = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\n\
                 data: [DONE]\n\n";
    let quota =
        json!({ "error": { "code": "insufficient_quota", "message": "You exceeded your current quota" } });
    for (status, body) in [(403, json!({})), (402, json!({})), (429, quota)] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(reply, "text/event-stream"))
            .mount(&server)
            .await;
        // Nothing was listed, so the model has to be one the configuration knows.
        let provider = format!(
            "base_url = \"{}/v1\"\napi_key = \"{KEY}\"\n\
             [models.\"corp/corp-small\"]\ncontext_window = 8000\nmax_output = 100\n",
            server.uri()
        );
        let (output, _) = doctor_with(&provider, None, &["--live", "--spend"]);
        let out = text(&output.stdout);
        assert!(output.status.success(), "{status}: {out}");
        assert!(
            out.contains(&format!("warn  provider corp: refused, HTTP {status}")),
            "{out}"
        );
        assert!(out.contains("works, corp-small answered a request"), "{out}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_live_fails_a_refused_renewal() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })))
        .mount(&server)
        .await;
    let provider = format!(
        "base_url = \"{0}/v1\"\n[providers.corp.oauth]\nflow = \"pkce\"\nclient_id = \"c\"\n\
         authorize_url = \"{0}/authorize\"\ntoken_url = \"{0}/token\"\n",
        server.uri()
    );
    let auth = json!({ "corp": { "type": "oauth", "access": "a1", "refresh": "r1", "expires": 1 } });
    let (output, _) = doctor_with(&provider, Some(auth), &["--live"]);
    let out = text(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{out}");
    assert!(out.contains("FAIL  provider corp: sign-in refused"), "{out}");
}
