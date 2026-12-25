#![cfg(feature = "serve")]

//! `azazel serve` as a program: which binds it accepts, where the first account comes from, and what
//! `azazel serve password` and `azazel serve sessions` do to a server that is running. The server's
//! own rules (limits, origins, proxies) are tested in `azazel-remote`.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::common::lines_of;

const LIMIT: Duration = Duration::from_secs(60);
const USER: &str = "owner";
const PASSWORD: &str = "correct horse battery";

/// A home and a folder for workspaces of its own, nothing of the real one.
struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("project/.azazel")).unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        Sandbox { dir }
    }

    /// `azazel serve …` with no account variables set.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("azazel"));
        command
            .env("AZAZEL_HOME", self.dir.path().join("home"))
            .env_remove("AZAZEL_ADMIN_USER")
            .env_remove("AZAZEL_ADMIN_PASSWORD")
            .env_remove("AZAZEL_ADMIN_PASSWORD_FILE")
            .env_remove("OPENAI_API_KEY")
            .env_remove("ANTHROPIC_API_KEY")
            .arg("--cwd")
            .arg(self.dir.path().join("project"))
            .args(["--set", "session.auto_name=false", "--no-memory"])
            .arg("--set")
            .arg(format!(
                "serve.workspaces={}",
                toml_string(&self.dir.path().join("workspaces"))
            ))
            .arg("serve")
            .args(args)
            .stdin(Stdio::null());
        command
    }

    fn server(&self, args: &[&str], user: &str, password: &str) -> Server {
        let mut command = self.command(args);
        command
            .env("AZAZEL_ADMIN_USER", user)
            .env("AZAZEL_ADMIN_PASSWORD", password);
        Server::start(command)
    }

    fn run(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        crate::common::stop_background_hosts(&self.dir.path().join("home"));
    }
}

fn toml_string(path: &Path) -> String {
    format!("\"{}\"", path.display().to_string().replace('\\', "/"))
}

/// A running `azazel serve --port 0`, stopped when it goes.
struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn start(mut command: Command) -> Server {
        let mut child = command
            .args(["--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = lines_of(child.stdout.take().unwrap());
        let errors = lines_of(child.stderr.take().unwrap());
        let line = lines.recv_timeout(LIMIT).unwrap_or_else(|_| {
            let _ = child.kill();
            panic!(
                "azazel serve printed nothing: {:?}",
                errors.try_iter().collect::<Vec<_>>()
            )
        });
        let port = line
            .strip_prefix("listening on http://127.0.0.1:")
            .unwrap_or_else(|| panic!("unexpected first line {line:?}"))
            .parse()
            .unwrap();
        std::thread::spawn(move || for _ in lines {});
        std::thread::spawn(move || for _ in errors {});
        Server { child, port }
    }

    /// One request with `Connection: close`; the status and the body.
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.port,
            body.len()
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let status = raw.split_whitespace().nth(1).unwrap().parse().unwrap();
        let body = raw
            .split_once("\r\n\r\n")
            .map(|(_, body)| body)
            .unwrap_or_default();
        (status, body.to_string())
    }

    /// Signs in with a bearer token asked for; the status and the token when it worked.
    fn login(&self, user: &str, password: &str) -> (u16, Option<String>) {
        let origin = format!("http://127.0.0.1:{}", self.port);
        let body = serde_json::json!({ "user": user, "password": password, "bearer": true }).to_string();
        let (status, text) = self.request(
            "POST",
            "/api/login",
            &[("X-Azazel", "1"), ("Origin", &origin)],
            &body,
        );
        let token = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|json| json["token"].as_str().map(str::to_string));
        (status, token)
    }

    fn status_with(&self, token: &str) -> u16 {
        self.request(
            "GET",
            "/api/account",
            &[("Authorization", &format!("Bearer {token}"))],
            "",
        )
        .0
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Waits until `check` holds.
fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(started.elapsed() < LIMIT, "{what} never happened");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_server_starts_with_the_account_of_the_environment_and_says_where_it_listens() {
    let sandbox = Sandbox::new();
    let server = sandbox.server(&[], USER, PASSWORD);
    let (status, token) = server.login(USER, PASSWORD);
    assert_eq!(status, 200);
    assert_eq!(server.status_with(&token.unwrap()), 200);
    assert_eq!(server.request("GET", "/health", &[], "").0, 200);
}

#[test]
fn a_server_without_an_account_does_not_start() {
    let sandbox = Sandbox::new();
    let output = sandbox.command(&["--port", "0"]).output().unwrap();
    assert!(!output.status.success());
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("AZAZEL_ADMIN_USER"), "{text}");
}

#[test]
fn a_public_address_over_plain_http_is_refused_unless_asked_for() {
    let sandbox = Sandbox::new();
    let mut command = sandbox.command(&["--bind", "0.0.0.0", "--port", "0"]);
    command
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD);
    let refused = command.output().unwrap();
    assert!(!refused.status.success());
    let text = String::from_utf8_lossy(&refused.stderr);
    assert!(text.contains("--insecure-http"), "{text}");

    // With the flag it gets past that check and then asks for a public address: it stops before it
    // binds, so no test opens a port on every interface.
    let mut allowed = sandbox.command(&["--bind", "0.0.0.0", "--insecure-http", "--port", "0"]);
    allowed
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD);
    let needs = allowed.output().unwrap();
    assert!(!needs.status.success());
    let text = String::from_utf8_lossy(&needs.stderr);
    assert!(
        text.contains("public_url") && !text.contains("--insecure-http"),
        "{text}"
    );
}

#[test]
fn an_https_public_address_with_no_certificate_needs_the_proxy_named() {
    let sandbox = Sandbox::new();
    let mut command = sandbox.command(&[
        "--set",
        "serve.public_url=https://azazel.example.com",
        "--port",
        "0",
    ]);
    command
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .stderr(Stdio::piped())
        .stdout(Stdio::null());
    let mut child = command.spawn().unwrap();
    // Every client would be the proxy, so a guesser could lock the owner out: it must not start.
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if started.elapsed() > Duration::from_secs(30) {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if status.is_none() {
        let _ = child.kill();
    }
    let mut text = String::new();
    let _ = child.stderr.take().unwrap().read_to_string(&mut text);
    let _ = child.wait();
    assert!(
        status.is_some_and(|status| !status.success()),
        "the server started: {text}"
    );
    assert!(text.contains("trusted_proxies"), "{text}");
}

#[test]
fn both_a_password_and_a_password_file_are_refused() {
    let sandbox = Sandbox::new();
    let file = sandbox.dir.path().join("password");
    std::fs::write(&file, PASSWORD).unwrap();
    let mut command = sandbox.command(&["--port", "0"]);
    command
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("AZAZEL_ADMIN_PASSWORD_FILE", &file);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("both set"), "{text}");
}

#[test]
fn there_are_no_pairing_routes_on_the_real_server() {
    let sandbox = Sandbox::new();
    let server = sandbox.server(&[], USER, PASSWORD);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let headers = [("X-Azazel", "1"), ("Origin", origin.as_str())];
    for path in ["/api/pair", "/api/links"] {
        assert_eq!(server.request("POST", path, &headers, "{}").0, 404, "{path}");
    }
}

/// Revoking every session from the command line closes the socket a browser has open, and a
/// session started by a request outside the workspaces is refused.
#[tokio::test]
async fn revoking_all_sessions_closes_an_open_socket_and_other_folders_are_refused() {
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::Message;

    let sandbox = Sandbox::new();
    std::fs::copy(
        crate::common::script_fixture("web_session.json"),
        sandbox.dir.path().join("script.json"),
    )
    .unwrap();
    // A background session of the same home, for the socket to attach to.
    let created = Command::new(assert_cmd::cargo::cargo_bin("azazel"))
        .env("AZAZEL_HOME", sandbox.dir.path().join("home"))
        .env("AZAZEL_MOCK_SCRIPT", sandbox.dir.path().join("script.json"))
        .args(["--set", "session.auto_name=false", "--no-memory", "--cwd"])
        .arg(sandbox.dir.path().join("project"))
        .args(["--mode", "auto", "bg", "create hello"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let id = String::from_utf8(created.stdout).unwrap().trim().to_string();

    let server = sandbox.server(&[], USER, PASSWORD);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let origin = format!("http://127.0.0.1:{}", server.port);
    let elsewhere = sandbox.dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let (status, body) = server.request(
        "POST",
        "/api/sessions",
        &[
            ("X-Azazel", "1"),
            ("Origin", &origin),
            ("Authorization", &format!("Bearer {token}")),
        ],
        &serde_json::json!({ "cwd": elsewhere, "trust": true }).to_string(),
    );
    assert_eq!(status, 403, "{body}");

    let mut upgrade = format!("ws://127.0.0.1:{}/api/ws/{id}", server.port)
        .into_client_request()
        .unwrap();
    upgrade.headers_mut().insert("origin", origin.parse().unwrap());
    upgrade
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(upgrade).await.unwrap();
    let hello = tokio::time::timeout(LIMIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(hello, Message::Text(_)), "{hello:?}");

    let revoked = sandbox.run(&["sessions", "--revoke-all"], "");
    assert!(revoked.status.success());
    let code = tokio::time::timeout(LIMIT, async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(Some(frame)))) => return u16::from(frame.code),
                Some(Ok(_)) => {}
                other => panic!("expected a close, got {other:?}"),
            }
        }
    })
    .await
    .expect("the socket was never closed");
    assert_eq!(code, 4401);
    let _ = std::process::Command::new(assert_cmd::cargo::cargo_bin("azazel"))
        .env("AZAZEL_HOME", sandbox.dir.path().join("home"))
        .args(["stop", &id])
        .output();
}

#[test]
fn the_environment_makes_the_account_only_once() {
    let sandbox = Sandbox::new();
    sandbox.server(&[], USER, PASSWORD).stop();
    // The variables now name somebody else: the account that exists is not touched.
    let server = sandbox.server(&[], "intruder", "another long password");
    assert_eq!(server.login("intruder", "another long password").0, 401);
    assert_eq!(server.login(USER, PASSWORD).0, 200);
}

#[test]
fn password_resets_it_and_signs_every_session_out() {
    let sandbox = Sandbox::new();
    let server = sandbox.server(&[], USER, PASSWORD);
    let token = server.login(USER, PASSWORD).1.unwrap();
    assert_eq!(server.status_with(&token), 200);

    let short = sandbox.run(&["password"], "short\n");
    assert!(!short.status.success());
    assert_eq!(
        server.status_with(&token),
        200,
        "a refused password must not sign anybody out"
    );

    let reset = sandbox.run(&["password"], "a brand new password\n");
    assert!(
        reset.status.success(),
        "{}",
        String::from_utf8_lossy(&reset.stderr)
    );
    // The running server notices within a few seconds.
    eventually("the old session being signed out", || {
        server.status_with(&token) == 401
    });
    assert_eq!(server.login(USER, PASSWORD).0, 401);
    assert_eq!(server.login(USER, "a brand new password").0, 200);
}

#[test]
fn sessions_lists_and_revokes_them_from_outside() {
    let sandbox = Sandbox::new();
    let server = sandbox.server(&[], USER, PASSWORD);
    let token = server.login(USER, PASSWORD).1.unwrap();

    let listed = sandbox.run(&["sessions"], "");
    assert!(listed.status.success());
    let text = String::from_utf8_lossy(&listed.stdout);
    assert!(text.contains("127.0.0.1"), "{text}");

    let revoked = sandbox.run(&["sessions", "--revoke-all"], "");
    assert!(revoked.status.success());
    eventually("the session being signed out", || {
        server.status_with(&token) == 401
    });
    let after = sandbox.run(&["sessions"], "");
    assert!(String::from_utf8_lossy(&after.stdout).contains("nobody is signed in"));
}

/// A folder of the workspaces that is not trusted is refused with `needs_trust` until the request
/// says `trust: true`; the session then runs, and what its shell sees of the server's environment
/// has no account variable in it.
#[test]
fn an_untrusted_workspace_needs_trust_and_its_session_does_not_inherit_the_admin_variables() {
    let sandbox = Sandbox::new();
    let project = sandbox.dir.path().join("workspaces/app");
    std::fs::create_dir_all(project.join(".azazel")).unwrap();
    let script = serde_json::json!({ "lead": [
        { "reply": { "tool_calls": [{ "id": "c1", "name": "shell", "input": { "command": "env > seen-env.tmp && mv seen-env.tmp seen-env.txt" } }] } },
        { "reply": { "text": "done" } },
    ] });
    let script_file = sandbox.dir.path().join("script.json");
    std::fs::write(&script_file, script.to_string()).unwrap();
    // The password file variable cannot be set beside the password; the unit test of `clean_env`
    // covers it.
    let mut command = sandbox.command(&[]);
    command
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("AZAZEL_MOCK_SCRIPT", &script_file);
    let server = Server::start(command);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let origin = format!("http://127.0.0.1:{}", server.port);
    let bearer = format!("Bearer {token}");
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", bearer.as_str()),
    ];
    let mut wanted = serde_json::json!({ "cwd": project, "prompt": "show the environment", "mode": "auto" });
    let (status, body) = server.request("POST", "/api/sessions", &headers, &wanted.to_string());
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["needs_trust"],
        true
    );
    wanted["trust"] = true.into();
    let (status, body) = server.request("POST", "/api/sessions", &headers, &wanted.to_string());
    assert_eq!(status, 200, "{body}");
    let dump = project.join("seen-env.txt");
    eventually("the session's shell writing its environment", || {
        std::fs::metadata(&dump).is_ok_and(|meta| meta.len() > 0)
    });
    let seen = std::fs::read_to_string(&dump).unwrap();
    assert!(
        seen.contains("AZAZEL_HOME="),
        "the dump is not an environment: {seen}"
    );
    for name in ["AZAZEL_ADMIN_USER", "AZAZEL_ADMIN_PASSWORD"] {
        assert!(!seen.contains(name), "{name} reached the session:\n{seen}");
    }
    assert!(!seen.contains(PASSWORD));
}

/// A key set through the route lands in `auth.json` and in no response; the list shows it; a
/// code-paste sign-in against a stand-in authorisation server works; delete forgets both.
#[tokio::test(flavor = "multi_thread")]
async fn providers_take_a_key_and_a_pasted_code_and_never_echo_them() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "at-secret", "refresh_token": "rt-secret", "expires_in": 3600
        })))
        .mount(&auth)
        .await;
    let sandbox = Sandbox::new();
    let uri = auth.uri();
    let home = sandbox.dir.path().join("home");
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[providers.gateway]\napi = \"openai-chat\"\nbase_url = \"{uri}/v1\"\n\n\
             [providers.gateway.oauth]\nflow = \"pkce\"\nclient_id = \"app-1\"\n\
             authorize_url = \"{uri}/authorize\"\ntoken_url = \"{uri}/token\"
"
        ),
    )
    .unwrap();
    let server = sandbox.server(&[], USER, PASSWORD);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let (status, token) = server.login(USER, PASSWORD);
    assert_eq!(status, 200);
    let bearer = format!("Bearer {}", token.unwrap());
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", bearer.as_str()),
    ];
    let signed = [("Authorization", bearer.as_str())];
    let auth_file = home.join("auth.json");
    let stored = || -> serde_json::Value {
        std::fs::read(&auth_file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    };
    let row = |text: &str, id: &str| -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(text).unwrap()["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };

    // Not signed in, or without the header: refused.
    assert_eq!(server.request("GET", "/api/providers", &[], "").0, 401);
    let no_header = [("Origin", origin.as_str()), ("Authorization", bearer.as_str())];
    let body = r#"{"key":"sk-very-secret"}"#;
    assert_eq!(
        server
            .request("PUT", "/api/providers/openai/key", &no_header, body)
            .0,
        403
    );

    let (status, text) = server.request("GET", "/api/providers", &signed, "");
    assert_eq!(status, 200, "{text}");
    assert_eq!(row(&text, "openai")["signed_in"], false);

    let (status, text) = server.request("PUT", "/api/providers/openai/key", &headers, body);
    assert_eq!((status, text.as_str()), (204, ""));
    assert_eq!(stored()["openai"]["key"], "sk-very-secret");
    let (_, text) = server.request("GET", "/api/providers", &signed, "");
    assert_eq!(row(&text, "openai")["signed_in"], true);
    assert!(!text.contains("sk-very-secret"));
    assert_eq!(
        server.request("PUT", "/api/providers/nope/key", &headers, body).0,
        400
    );

    // Sign in with a pasted code.
    let (status, text) = server.request("POST", "/api/providers/gateway/login", &headers, "");
    assert_eq!(status, 200, "{text}");
    let begun: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        begun["url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{uri}/authorize"))
    );
    let finish = serde_json::json!({ "login_id": begun["id"], "code_or_url": "the-code" }).to_string();
    let (status, text) = server.request("POST", "/api/providers/gateway/login/finish", &headers, &finish);
    assert_eq!(status, 200, "{text}");
    assert!(!text.contains("secret"), "{text}");
    assert_eq!(stored()["gateway"]["refresh"], "rt-secret");
    // Finished once.
    assert_eq!(
        server
            .request("POST", "/api/providers/gateway/login/finish", &headers, &finish)
            .0,
        400
    );
    let (_, text) = server.request("GET", "/api/providers", &signed, "");
    assert_eq!(row(&text, "gateway")["signed_in"], true);
    assert!(!text.contains("secret"));

    for id in ["openai", "gateway"] {
        let (status, _) = server.request("DELETE", &format!("/api/providers/{id}"), &headers, "");
        assert_eq!(status, 204, "{id}");
        assert!(stored().get(id).is_none(), "{id}");
    }
    let (_, text) = server.request("GET", "/api/providers", &signed, "");
    assert_eq!(row(&text, "openai")["signed_in"], false);
}

/// What an authorisation server answers to a bad code never reaches the browser: not its error text
/// and not the tokens of a form-encoded success.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_sign_in_shows_fixed_text_not_the_servers_answer() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_string("MARKER-BODY-400"))
        .up_to_n_times(1)
        .mount(&auth)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            "access_token=TOKEN-MARKER&refresh_token=R",
            "application/x-www-form-urlencoded",
        ))
        .mount(&auth)
        .await;
    let sandbox = Sandbox::new();
    let uri = auth.uri();
    let home = sandbox.dir.path().join("home");
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[providers.gateway]
api = \"openai-chat\"
base_url = \"{uri}/v1\"

             [providers.gateway.oauth]
flow = \"pkce\"
client_id = \"app-1\"
             authorize_url = \"{uri}/authorize\"
token_url = \"{uri}/token\"
"
        ),
    )
    .unwrap();
    let server = sandbox.server(&[], USER, PASSWORD);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let bearer = format!("Bearer {}", server.login(USER, PASSWORD).1.unwrap());
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", bearer.as_str()),
    ];
    let (_, text) = server.request("POST", "/api/providers/gateway/login", &headers, "");
    let begun: serde_json::Value = serde_json::from_str(&text).unwrap();
    let finish = serde_json::json!({ "login_id": begun["id"], "code_or_url": "c" }).to_string();
    for _ in 0..2 {
        let (status, text) = server.request("POST", "/api/providers/gateway/login/finish", &headers, &finish);
        assert!(status == 400 || status == 500, "{status} {text}");
        assert!(!text.contains("MARKER") && !text.contains("TOKEN"), "{text}");
    }
    // A sign-in begun for one provider is not finished as another.
    let (status, _) = server.request("POST", "/api/providers/openai/login/finish", &headers, &finish);
    assert_eq!(status, 400);
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn github_and_projects_sign_in_clone_edit_commit_send_and_open_a_pull_request() {
    use serde_json::{Value, json};
    let sandbox = Sandbox::new();
    let root = sandbox.dir.path();
    // A bare repository GitHub would hold, and the clone `fake-gh` hands out for it.
    let bare = root.join("remote.git");
    git_in(root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    let data = root.join("bin/gh-data");
    std::fs::create_dir_all(data.join("api")).unwrap();
    let seed = data.join("clone/octo-hello");
    git_in(
        root,
        &["clone", "-q", bare.to_str().unwrap(), seed.to_str().unwrap()],
    );
    git_in(&seed, &["checkout", "-q", "-b", "main"]);
    std::fs::write(seed.join("a.txt"), "one\n").unwrap();
    git_in(&seed, &["add", "."]);
    git_in(
        &seed,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "-m",
            "first",
        ],
    );
    git_in(&seed, &["push", "-q", "origin", "main"]);
    std::fs::copy(
        crate::common::fixture_program("fake-gh"),
        root.join("bin")
            .join(format!("gh{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    std::fs::write(data.join("api/user.json"), r#"{"login":"octo"}"#).unwrap();
    std::fs::write(
        data.join("api/user_repos.json"),
        r#"[{"full_name":"octo/hello","private":true,"description":"d","pushed_at":"2026-01-01T00:00:00Z"},{"full_name":"octo/other","private":false,"description":null,"pushed_at":null}]"#,
    )
    .unwrap();
    std::fs::write(data.join("repo.json"), r#"{"defaultBranchRef":{"name":"main"}}"#).unwrap();

    let mut command = sandbox.command(&[]);
    let path = std::env::join_paths(std::iter::once(root.join("bin")).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    command
        .env("PATH", path)
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("HOME", root.join("fakehome"))
        .env("USERPROFILE", root.join("fakehome"))
        .env("XDG_CONFIG_HOME", root.join("fakehome/.config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", format!("url.{}.insteadOf", bare.display()))
        .env("GIT_CONFIG_VALUE_0", "https://github.com/octo/hello.git")
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid");
    let server = Server::start(command);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let bearer = format!("Bearer {}", server.login(USER, PASSWORD).1.unwrap());
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", bearer.as_str()),
    ];
    let call = |method: &str, path: &str, body: Value| -> (u16, Value, String) {
        let (status, text) = server.request(method, path, &headers, &body.to_string());
        (status, serde_json::from_str(&text).unwrap_or(Value::Null), text)
    };

    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    assert_eq!(call("GET", "/api/github", json!({})).1["signed_in"], false);
    let (status, state, text) = call("PUT", "/api/github/token", json!({ "token": token }));
    assert_eq!(status, 200, "{text}");
    assert_eq!(state["login"], "octo");
    assert!(!text.contains(token));
    assert_eq!(std::fs::read_to_string(data.join("token")).unwrap(), token);
    let (_, bad, text) = call("PUT", "/api/github/token", json!({ "token": "no spaces ok?" }));
    assert!(bad["error"].is_string() && !text.contains("no spaces"), "{text}");

    let (_, repos, text) = call("GET", "/api/github/repos?query=HEL", json!({}));
    assert_eq!(repos["repos"].as_array().unwrap().len(), 1, "{text}");
    assert!(!text.contains(token));

    for name in [
        "../x",
        "file:///x",
        "https://github.com/a/b",
        "a/b/c",
        "-o/x",
        "a/..",
    ] {
        let (status, _, text) = call("POST", "/api/projects/clone", json!({ "repo": name }));
        assert_eq!(status, 400, "{name}: {text}");
    }
    assert_eq!(
        call("POST", "/api/projects/mkdir", json!({ "name": "../up" })).0,
        400
    );
    assert_eq!(
        call("POST", "/api/projects/mkdir", json!({ "name": "scratch" })).0,
        200
    );

    // A clone that fails leaves no folder behind, not even a temporary one.
    let (status, _, text) = call("POST", "/api/projects/clone", json!({ "repo": "octo/nothing" }));
    assert_eq!(status, 400, "{text}");
    let left: Vec<_> = std::fs::read_dir(root.join("workspaces/octo"))
        .unwrap()
        .flatten()
        .collect();
    assert!(left.is_empty(), "{left:?}");

    let (status, project, text) = call("POST", "/api/projects/clone", json!({ "repo": "octo/hello" }));
    assert_eq!(status, 200, "{text}");
    let id = project["id"].as_str().unwrap().to_string();
    assert!(call("GET", "/api/projects", json!({})).2.contains("octo/hello"));

    let clone = root.join("workspaces/octo/hello");
    std::fs::write(clone.join("a.txt"), "two\n").unwrap();
    let git = |op: &str| format!("/api/projects/{id}/git/{op}");
    let (_, branch, text) = call("POST", &git("branch"), json!({ "name": "feature" }));
    assert_eq!(branch["branch"], "feature", "{text}");
    let (_, status, text) = call("GET", &git("status"), json!({}));
    assert_eq!(status["files"][0]["path"], "a.txt", "{text}");
    assert!(!status["remote"].as_str().unwrap_or_default().contains('@'));
    for name in ["-x", "--orphan", "@{-1}"] {
        assert_eq!(
            call("POST", &git("switch"), json!({ "name": name })).0,
            400,
            "{name}"
        );
        assert_eq!(
            call("POST", &git("branch"), json!({ "name": name })).0,
            400,
            "{name}"
        );
    }
    assert_eq!(call("GET", &git("diff?path=--output=x"), json!({})).0, 400);
    assert!(!clone.join("x").exists());
    // A credentialed origin that cannot be reached shows no password.
    git_in(
        &clone,
        &[
            "remote",
            "set-url",
            "origin",
            "https://bob:s3cretpw@127.0.0.1:1/x.git",
        ],
    );
    let (code, _, text) = call("POST", &git("fetch"), json!({}));
    assert_ne!(code, 200);
    assert!(!text.contains("s3cretpw"), "{text}");
    git_in(&clone, &["remote", "set-url", "origin", bare.to_str().unwrap()]);
    assert_eq!(
        call("POST", &git("stage"), json!({ "paths": ["../../etc/passwd"] })).0,
        400
    );
    assert_eq!(call("POST", &git("stage"), json!({ "paths": ["a.txt"] })).0, 200);
    let (code, _, text) = call("POST", &git("commit"), json!({ "message": "change a" }));
    assert_eq!(code, 200, "{text}");
    let (code, _, text) = call("POST", &git("push"), json!({}));
    assert_eq!(code, 200, "{text}");
    assert_eq!(
        git_in(&bare, &["log", "-1", "--format=%s", "feature"]),
        "change a"
    );
    let (code, pr, text) = call("POST", &git("pr"), json!({ "title": "Change a", "body": "why" }));
    assert_eq!(code, 200, "{text}");
    assert_eq!(pr["url"], "https://github.com/tester/repo/pull/9");
    assert!(
        std::fs::read_to_string(data.join("pr.md"))
            .unwrap()
            .starts_with("Change a")
    );

    assert_eq!(call("DELETE", "/api/github", json!({})).0, 204);
    assert_eq!(call("GET", "/api/github", json!({})).1["signed_in"], false);
    // The sign-in lived in azazel's home: the (fake) user's gh and git configuration stayed untouched.
    let fake = root.join("fakehome");
    assert!(!fake.join(".gitconfig").exists() && !fake.join(".config/gh").exists());
    let log = std::fs::read_to_string(data.join("calls.log")).unwrap();
    assert!(!log.contains("setup-git"));
    assert!(!log.contains(token), "the token reached an argument");
}

/// A project's terminal runs in its folder, is replayed on reconnect, and the project's files
/// refuse `..`, binary files and secrets.
#[tokio::test]
async fn a_project_has_a_terminal_that_replays_and_files_confined_to_it() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::Message;

    let sandbox = Sandbox::new();
    let project = sandbox.dir.path().join("workspaces/app");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("a.txt"), "hello\n").unwrap();
    std::fs::write(project.join("b.bin"), [0u8, 1, 2]).unwrap();
    std::fs::write(project.join(".env"), "KEY=secret\n").unwrap();
    std::fs::write(
        project.join("key.txt"),
        "token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789\n",
    )
    .unwrap();
    std::fs::write(project.join("big.txt"), vec![b'a'; 1024 * 1024 + 1]).unwrap();
    std::fs::write(sandbox.dir.path().join("workspaces/outside.txt"), "x").unwrap();
    let server = sandbox.server(&[], USER, PASSWORD);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let origin = format!("http://127.0.0.1:{}", server.port);
    let auth = format!("Bearer {token}");
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", auth.as_str()),
    ];
    let (status, body) = server.request("GET", "/api/projects", &headers, "");
    assert_eq!(status, 200, "{body}");
    let listed: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    let id = listed["projects"][0]["id"].as_str().unwrap().to_string();

    let get = |path: &str| {
        server
            .request("GET", &format!("/api/projects/{id}/{path}"), &headers, "")
            .0
    };
    assert_eq!(get("files?path="), 200);
    assert_eq!(get("file?path=a.txt"), 200);
    assert_eq!(get("file?path=..%2Foutside.txt"), 400);
    assert_eq!(get("file?path=b.bin"), 400);
    assert_eq!(get("file?path=.env"), 400);
    assert_eq!(get("file?path=big.txt"), 400);
    assert_eq!(get("file?path=%2Fetc%2Fpasswd"), 400);
    assert_eq!(get("file?path=C%3A%5CWindows%5Cwin.ini"), 400);
    assert_eq!(get("file?path=%5C%5Cserver%5Cshare%5Cx"), 400);
    assert_eq!(get("files?path=..%2F"), 400);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            project.parent().unwrap().join("outside.txt"),
            project.join("link.txt"),
        )
        .unwrap();
        assert_eq!(get("file?path=link.txt"), 400);
    }
    let many = project.join("many");
    std::fs::create_dir_all(&many).unwrap();
    for n in 0..1100 {
        std::fs::write(many.join(format!("f{n}")), "").unwrap();
    }
    let (status, body) = server.request(
        "GET",
        &format!("/api/projects/{id}/files?path=many"),
        &headers,
        "",
    );
    assert_eq!(status, 200);
    let listing: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(listing["entries"].as_array().unwrap().len(), 1000);
    assert_eq!(listing["truncated"], true);
    let (status, body) = server.request(
        "GET",
        &format!("/api/projects/{id}/file?path=key.txt"),
        &headers,
        "",
    );
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("abcdefghijklmnopqrstuvwxyz"), "{body}");

    let connect = || async {
        let mut upgrade = format!("ws://127.0.0.1:{}/api/projects/{id}/terminal", server.port)
            .into_client_request()
            .unwrap();
        upgrade.headers_mut().insert("origin", origin.parse().unwrap());
        upgrade
            .headers_mut()
            .insert("authorization", auth.parse().unwrap());
        tokio_tungstenite::connect_async(upgrade).await.unwrap().0
    };
    async fn until<S>(socket: &mut S, wanted: &str) -> String
    where
        S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
            + futures::Sink<Message>
            + Unpin,
    {
        let mut seen = String::new();
        tokio::time::timeout(LIMIT, async {
            while !seen.contains(wanted) {
                if let Some(Ok(Message::Binary(bytes))) = socket.next().await {
                    let text = String::from_utf8_lossy(&bytes);
                    // The shell asks where the cursor is and waits, as xterm.js answers it.
                    if text.contains("[6n") {
                        let _ = socket.send(Message::binary(b"[1;1R".to_vec())).await;
                    }
                    seen.push_str(&text);
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("never saw {wanted:?} in {seen:?}"));
        seen
    }
    let mut socket = connect().await;
    // Typed in pieces so that the echo of the command line is not the answer.
    socket
        .send(Message::binary(b"echo h$((0+1))i\r".to_vec()))
        .await
        .unwrap();
    until(&mut socket, "h1i").await;
    // The server's own sign-in is not in the shell, and the shell starts in the project.
    socket
        .send(Message::binary(
            b"echo s${AZAZEL_ADMIN_PASSWORD:-none}${AZAZEL_ADMIN_USER:-none}e\r".to_vec(),
        ))
        .await
        .unwrap();
    until(&mut socket, "snonenonee").await;
    socket
        .send(Message::binary(b"echo w$(basename \"$PWD\")z\r".to_vec()))
        .await
        .unwrap();
    until(&mut socket, "wappz").await;
    drop(socket);
    // Another device gets a shell of its own, not this one.
    let other = server.login(USER, PASSWORD).1.unwrap();
    let mut theirs = {
        let mut upgrade = format!("ws://127.0.0.1:{}/api/projects/{id}/terminal", server.port)
            .into_client_request()
            .unwrap();
        upgrade.headers_mut().insert("origin", origin.parse().unwrap());
        upgrade
            .headers_mut()
            .insert("authorization", format!("Bearer {other}").parse().unwrap());
        tokio_tungstenite::connect_async(upgrade).await.unwrap().0
    };
    theirs
        .send(Message::binary(b"echo q$((1+1))q\r".to_vec()))
        .await
        .unwrap();
    let seen = until(&mut theirs, "q2q").await;
    assert!(!seen.contains("h1i"), "{seen}");
    let mut again = connect().await;
    until(&mut again, "h1i").await;
}

/// With `max_sessions = 1` the second session a browser starts is refused with a 429 and a text that
/// names the setting.
#[test]
fn a_server_at_max_sessions_refuses_another_session() {
    let sandbox = Sandbox::new();
    for name in ["a", "b"] {
        std::fs::create_dir_all(sandbox.dir.path().join("workspaces").join(name).join(".azazel")).unwrap();
    }
    let script_file = sandbox.dir.path().join("script.json");
    // The first session waits in a tool call, so it is still running when the second is asked for.
    std::fs::write(
        &script_file,
        r#"{ "lead": [ { "reply": { "tool_calls": [{ "id": "c1", "name": "test_wait", "input": { "ms": 600000 } }] } } ] }"#,
    )
    .unwrap();
    std::fs::write(
        sandbox.dir.path().join("home/config.toml"),
        "[serve]
max_sessions = 1
",
    )
    .unwrap();
    let mut command = sandbox.command(&[]);
    command
        .env("AZAZEL_MOCK_TOOLS", "1")
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("AZAZEL_MOCK_SCRIPT", &script_file);
    let server = Server::start(command);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let origin = format!("http://127.0.0.1:{}", server.port);
    let bearer = format!("Bearer {token}");
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", bearer.as_str()),
    ];
    let start = |name: &str| {
        let cwd = sandbox.dir.path().join("workspaces").join(name);
        let wanted = serde_json::json!({ "cwd": cwd, "prompt": "hi", "mode": "auto", "trust": true });
        server.request("POST", "/api/sessions", &headers, &wanted.to_string())
    };
    let (status, body) = start("a");
    assert_eq!(status, 200, "{body}");
    let (status, body) = start("b");
    assert_eq!(status, 429, "{body}");
    assert!(
        body.contains("1 sessions are running; stop one or raise [serve] max_sessions"),
        "{body}"
    );
}

/// Parallel starts with `max_sessions = 1`: exactly one gets through.
#[test]
fn parallel_starts_at_max_sessions_let_exactly_one_through() {
    let sandbox = Sandbox::new();
    for n in 0..4 {
        std::fs::create_dir_all(sandbox.dir.path().join(format!("workspaces/p{n}/.azazel"))).unwrap();
    }
    let script_file = sandbox.dir.path().join("script.json");
    std::fs::write(
        &script_file,
        r#"{ "lead": [ { "reply": { "tool_calls": [{ "id": "c1", "name": "test_wait", "input": { "ms": 600000 } }] } } ] }"#,
    )
    .unwrap();
    std::fs::write(
        sandbox.dir.path().join("home/config.toml"),
        "[serve]
max_sessions = 1
",
    )
    .unwrap();
    let mut command = sandbox.command(&[]);
    command
        .env("AZAZEL_MOCK_TOOLS", "1")
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("AZAZEL_MOCK_SCRIPT", &script_file);
    let server = Server::start(command);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let origin = format!("http://127.0.0.1:{}", server.port);
    let bearer = format!("Bearer {token}");
    let statuses: Vec<u16> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|n| {
                let (server, origin, bearer) = (&server, &origin, &bearer);
                let cwd = sandbox.dir.path().join(format!("workspaces/p{n}"));
                scope.spawn(move || {
                    let headers = [
                        ("X-Azazel", "1"),
                        ("Origin", origin.as_str()),
                        ("Authorization", bearer.as_str()),
                    ];
                    let wanted =
                        serde_json::json!({ "cwd": cwd, "prompt": "hi", "mode": "auto", "trust": true });
                    server
                        .request("POST", "/api/sessions", &headers, &wanted.to_string())
                        .0
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(statuses.iter().filter(|s| **s == 200).count(), 1, "{statuses:?}");
    assert_eq!(statuses.iter().filter(|s| **s == 429).count(), 3, "{statuses:?}");
}

/// The git panel's "Write message": the `smol` role is asked once, with the changes in the request,
/// and its reply comes back as the message; a clean tree and a failing model are plain errors.
#[test]
fn a_commit_message_is_written_by_the_small_model_from_the_changes() {
    use serde_json::{Value, json};
    let sandbox = Sandbox::new();
    let root = sandbox.dir.path();
    let app = root.join("workspaces/app");
    std::fs::create_dir_all(&app).unwrap();
    git_in(&app, &["init", "-q", "-b", "main"]);
    std::fs::write(app.join("a.txt"), "one\n").unwrap();
    git_in(&app, &["add", "."]);
    git_in(
        &app,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "-m",
            "first",
        ],
    );
    std::fs::write(app.join("a.txt"), "one\nneedle-line\n").unwrap();
    std::fs::write(
        root.join("home/config.toml"),
        "[roles]\ndefault = [\"mock/lead\"]\nsmol = [\"mock/scout\"]\n",
    )
    .unwrap();
    let script = root.join("script.json");
    std::fs::write(
        &script,
        json!({ "scout": [
            { "reply": { "text": "```\nChange a.txt\n\nAdd a line.\n```" } },
            { "events": [{ "type": "error", "error": { "kind": "overloaded" } }] },
            { "events": [{ "type": "error", "error": { "kind": "overloaded" } }] },
            { "events": [{ "type": "error", "error": { "kind": "overloaded" } }] },
        ] })
        .to_string(),
    )
    .unwrap();
    let requests = root.join("requests.jsonl");
    let mut command = sandbox.command(&[]);
    command
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("AZAZEL_MOCK_SCRIPT", &script)
        .env("AZAZEL_MOCK_REQUESTS", &requests);
    let server = Server::start(command);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let bearer = format!("Bearer {}", server.login(USER, PASSWORD).1.unwrap());
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", bearer.as_str()),
    ];
    let call = |method: &str, path: &str, body: Value| -> (u16, Value, String) {
        let (status, text) = server.request(method, path, &headers, &body.to_string());
        (status, serde_json::from_str(&text).unwrap_or(Value::Null), text)
    };
    let (_, rows, text) = call("GET", "/api/projects", json!({}));
    let id = rows["projects"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|r| r["name"].as_str().is_some_and(|n| n.contains("app")))
        })
        .and_then(|r| r["id"].as_str())
        .unwrap_or_else(|| panic!("no project: {text}"))
        .to_string();
    let url = format!("/api/projects/{id}/git/message");

    let (code, done, text) = call("POST", &url, json!({ "hint": "tiny change" }));
    assert_eq!(code, 200, "{text}");
    assert_eq!(done["message"], "Change a.txt\n\nAdd a line.");
    let recorded = std::fs::read_to_string(&requests).unwrap();
    assert!(
        recorded.contains("needle-line") && recorded.contains("tiny change"),
        "{recorded}"
    );
    assert_eq!(call("GET", &url, json!({})).0, 404);

    // The server reads the script afresh for every request: a script of errors fails the next one.
    // `usage_limit` is not retried, so the failure is quick.
    std::fs::write(
        &script,
        json!({ "scout": [{ "usage_limit": { "resets_in_secs": 7200 } }] }).to_string(),
    )
    .unwrap();
    let (code, _, text) = call("POST", &url, json!({}));
    assert_ne!(code, 200, "{text}");
    assert!(!text.is_empty(), "{text}");

    git_in(&app, &["checkout", "--", "a.txt"]);
    let (code, _, text) = call("POST", &url, json!({}));
    assert_eq!(code, 400, "{text}");
    assert!(text.contains("nothing to commit"), "{text}");
}

fn bearer_headers(server: &Server, token: &str) -> Vec<(String, String)> {
    vec![
        ("X-Azazel".into(), "1".into()),
        ("Origin".into(), format!("http://127.0.0.1:{}", server.port)),
        ("Authorization".into(), format!("Bearer {token}")),
    ]
}

fn call(server: &Server, token: &str, method: &str, path: &str, body: &str) -> (u16, serde_json::Value) {
    let headers = bearer_headers(server, token);
    let refs: Vec<(&str, &str)> = headers.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let (status, text) = server.request(method, path, &refs, body);
    (
        status,
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
    )
}

/// A session whose process is killed shows as `lost`; Resume starts it again on its saved session
/// and it answers the next scripted step.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_process_is_gone_is_lost_and_resume_brings_it_back() {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::Message;

    let sandbox = Sandbox::new();
    let project = sandbox.dir.path().join("workspaces/app");
    std::fs::create_dir_all(project.join(".azazel")).unwrap();
    let script_file = sandbox.dir.path().join("script.json");
    std::fs::write(
        &script_file,
        serde_json::json!({ "lead": [
            { "reply": { "text": "first answer" } },
            { "reply": { "text": "second answer" } },
        ] })
        .to_string(),
    )
    .unwrap();
    let mut command = sandbox.command(&[]);
    command
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("AZAZEL_MOCK_SCRIPT", &script_file);
    let server = Server::start(command);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let body = serde_json::json!({ "cwd": project, "prompt": "hello", "mode": "auto", "trust": true });
    let (status, started) = call(&server, &token, "POST", "/api/sessions", &body.to_string());
    assert_eq!(status, 200, "{started}");
    let id = started["id"].as_str().unwrap().to_string();
    let run = sandbox.dir.path().join("home/run");
    let log = |id: &str| std::fs::read_to_string(run.join(format!("{id}.log"))).unwrap_or_default();
    eventually("the first answer", || log(&id).contains("first answer"));
    let entry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(run.join(format!("{id}.json"))).unwrap()).unwrap();
    // The pid of the process this test started through the server.
    let pid = entry["pid"].as_u64().unwrap();
    let state_of = |id: &str| {
        call(&server, &token, "GET", "/api/sessions", "").1["sessions"]
            .as_array()
            .and_then(|all| {
                all.iter()
                    .find(|s| s["id"] == id)
                    .map(|s| s["state"].as_str().unwrap_or("").to_string())
            })
    };
    // Killed before the run is over, the session would be `interrupted`, not `lost`.
    eventually("the end of the run", || state_of(&id).as_deref() == Some("idle"));
    #[cfg(windows)]
    let killed = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output();
    #[cfg(unix)]
    let killed = Command::new("kill").args(["-9", &pid.to_string()]).output();
    assert!(killed.unwrap().status.success());
    eventually("the session being lost", || {
        state_of(&id).as_deref() == Some("lost")
    });

    let entry_path = run.join(format!("{id}.json"));
    let saved = std::fs::read(&entry_path).unwrap();
    let edit = |change: &dyn Fn(&mut Vec<serde_json::Value>)| {
        let mut json: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        let mut args = json["args"].as_array().cloned().unwrap_or_default();
        change(&mut args);
        json["args"] = args.into();
        std::fs::write(&entry_path, json.to_string()).unwrap();
    };
    // A session on a PC is not resumed yet.
    edit(&|args| args.extend(["--machine".into(), "pc1".into()]));
    let (status, refused) = call(&server, &token, "POST", &format!("/api/sessions/{id}/resume"), "");
    assert_eq!(status, 403, "{refused}");
    // A run that was not trusted is asked about again.
    edit(&|args| args.retain(|a| a != "--trust"));
    let (status, asked) = call(&server, &token, "POST", &format!("/api/sessions/{id}/resume"), "");
    assert_eq!(
        (status, &asked["needs_trust"]),
        (409, &serde_json::Value::Bool(true)),
        "{asked}"
    );
    std::fs::write(&entry_path, &saved).unwrap();
    let (status, resumed) = call(&server, &token, "POST", &format!("/api/sessions/{id}/resume"), "");
    assert_eq!(status, 200, "{resumed}");
    let new_id = resumed["id"].as_str().unwrap().to_string();
    assert!(state_of(&id).is_none() || new_id == id);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let mut upgrade = format!("ws://127.0.0.1:{}/api/ws/{new_id}", server.port)
        .into_client_request()
        .unwrap();
    upgrade.headers_mut().insert("origin", origin.parse().unwrap());
    upgrade
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(upgrade).await.unwrap();
    socket
        .send(Message::text(
            serde_json::json!({ "id": "attach", "type": "attach", "replay": "none" }).to_string(),
        ))
        .await
        .unwrap();
    socket
        .send(Message::text(
            serde_json::json!({ "id": "p", "type": "prompt", "text": "again" }).to_string(),
        ))
        .await
        .unwrap();
    // The resumed host is a new process: its script starts over, and its own log is new.
    assert_ne!(new_id, id);
    let started_at = Instant::now();
    while !log(&new_id).contains("first answer") && started_at.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        log(&new_id).contains("first answer"),
        "log: {} err: {:?}",
        log(&new_id),
        std::fs::read_dir(&run)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect::<Vec<_>>()
    );
    // Resuming what is not lost is refused.
    let (status, _) = call(
        &server,
        &token,
        "POST",
        &format!("/api/sessions/{new_id}/resume"),
        "",
    );
    assert_eq!(status, 400);
}

/// The page is told of a newer release the daily check found, from the server's cache, and not
/// when update checks are off.
#[test]
fn a_newer_release_is_reported_from_the_cache_unless_checks_are_off() {
    let sandbox = Sandbox::new();
    let cache = sandbox.dir.path().join("home/cache");
    std::fs::create_dir_all(&cache).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(
        cache.join("update.json"),
        serde_json::json!({ "checked_at": now, "latest": "99.0.0" }).to_string(),
    )
    .unwrap();
    let server = sandbox.server(&[], USER, PASSWORD);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let (_, me) = call(&server, &token, "GET", "/api/me", "");
    assert_eq!(me["update"]["latest"], "99.0.0", "{me}");
    assert_eq!(me["update"]["container"], false);
    server.stop();

    let mut command = sandbox.command(&[]);
    command
        .args(["--set", "update.check=false"])
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD);
    let server = Server::start(command);
    let token = server.login(USER, PASSWORD).1.unwrap();
    let (_, me) = call(&server, &token, "GET", "/api/me", "");
    assert!(me["update"].is_null(), "{me}");
}

/// A device sign-in from the page: the server polls a stand-in GitHub itself and keeps the login;
/// an expired code and a refusal end as fixed text; no token is in any answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_sign_in_is_polled_by_the_server_and_ends_done_expired_or_refused() {
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let auth = MockServer::start().await;
    for (code, user, expires) in [
        ("dc-done", "AAAA-1111", 900),
        ("dc-expired", "BBBB-2222", 1),
        ("dc-denied", "CCCC-3333", 900),
        ("dc-more", "DDDD-4444", 900),
        ("dc-last", "EEEE-5555", 900),
    ] {
        Mock::given(method("POST"))
            .and(path("/login/device/code"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "device_code": code, "user_code": user, "expires_in": expires, "interval": 0,
                "verification_uri": "https://github.example/login/device"
            })))
            .up_to_n_times(1)
            .mount(&auth)
            .await;
    }
    let token = |code: &str, status: u16, body: serde_json::Value| {
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .and(body_string_contains(code.to_string()))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
    };
    token(
        "dc-done",
        200,
        serde_json::json!({"access_token": "gho-secret", "token_type": "bearer"}),
    )
    .mount(&auth)
    .await;
    token(
        "dc-expired",
        200,
        serde_json::json!({"error": "authorization_pending"}),
    )
    .mount(&auth)
    .await;
    token(
        "dc-denied",
        200,
        serde_json::json!({"error": "access_denied", "error_description": "tok-leak"}),
    )
    .mount(&auth)
    .await;

    let sandbox = Sandbox::new();
    let mut command = sandbox.command(&[]);
    command
        .env("AZAZEL_ADMIN_USER", USER)
        .env("AZAZEL_ADMIN_PASSWORD", PASSWORD)
        .env("AZAZEL_TEST_OAUTH_BASE", auth.uri())
        .env("AZAZEL_TEST_OAUTH_MIN_INTERVAL", "0");
    let server = Server::start(command);
    let origin = format!("http://127.0.0.1:{}", server.port);
    let bearer = format!("Bearer {}", server.login(USER, PASSWORD).1.unwrap());
    let headers = [
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
        ("Authorization", bearer.as_str()),
    ];
    let signed = [("Authorization", bearer.as_str())];
    let auth_file = sandbox.dir.path().join("home/auth.json");

    let begin = || {
        let (status, text) = server.request("POST", "/api/providers/github-copilot/login", &headers, "");
        assert_eq!(status, 200, "{text}");
        assert!(!text.contains("secret"), "{text}");
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    let state = |id: &str| {
        let (status, text) = server.request(
            "GET",
            &format!("/api/providers/github-copilot/login/status?id={id}"),
            &signed,
            "",
        );
        assert_eq!(status, 200, "{text}");
        assert!(!text.contains("secret") && !text.contains("tok-leak"), "{text}");
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    let ended = |id: &str| {
        let mut last = serde_json::Value::Null;
        eventually("the sign-in ends", || {
            last = state(id);
            last["status"] != "pending"
        });
        last
    };

    let first = begin();
    assert_eq!(
        (first["kind"].as_str(), first["user_code"].as_str()),
        (Some("device"), Some("AAAA-1111"))
    );
    assert_eq!(first["verification_uri"], "https://github.example/login/device");
    assert_eq!(ended(first["id"].as_str().unwrap())["status"], "done");
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(&auth_file).unwrap()).unwrap();
    assert!(stored["github-copilot"].to_string().contains("gho-secret"));

    let second = begin();
    assert_eq!(ended(second["id"].as_str().unwrap())["status"], "expired");

    let third = begin();
    let end = ended(third["id"].as_str().unwrap());
    assert_eq!(end["status"], "error");
    assert!(end["error"].as_str().unwrap().contains("refused"), "{end}");
    // The page cannot name a GitHub Enterprise: the field is ignored and the public flow starts.
    let (status, text) = server.request(
        "POST",
        "/api/providers/github-copilot/login",
        &headers,
        r#"{"enterprise":"evil.example"}"#,
    );
    assert_eq!(status, 200, "{text}");
    let earlier: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(earlier["user_code"], "DDDD-4444");
    // A second begin replaces the first: its id is unknown now.
    let latest = begin();
    assert_eq!(latest["user_code"], "EEEE-5555");
    let (status, _) = server.request(
        "GET",
        &format!(
            "/api/providers/github-copilot/login/status?id={}",
            earlier["id"].as_str().unwrap()
        ),
        &signed,
        "",
    );
    assert_eq!(status, 400);
    // An id that is not the current one is unknown.
    assert_eq!(
        server
            .request(
                "GET",
                "/api/providers/github-copilot/login/status?id=nope",
                &signed,
                ""
            )
            .0,
        400
    );
}
