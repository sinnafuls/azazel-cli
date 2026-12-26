use std::path::PathBuf;
use std::process::Output;

use crate::common::trimmed;
use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const REPLY: &str = concat!(
    "data: {\"id\":\"r1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello from the gateway\"}}]}\n\n",
    "data: {\"id\":\"r1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// Runs `azazel` with this sandbox as its home and an empty project as its directory.
    async fn azazel(&self, args: &[&str]) -> Output {
        let project = self.dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut command = Command::cargo_bin("azazel").unwrap();
        command
            .env("AZAZEL_HOME", self.home())
            // A device sign-in waits five seconds between polls; no test here is about that.
            .env("AZAZEL_TEST_OAUTH_MIN_INTERVAL", "0")
            .env_remove("AZAZEL_MOCK_SCRIPT")
            .args(args)
            .arg("--cwd")
            .arg(project);
        tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_with_an_authorisation_server_is_signed_in_to_and_gets_the_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": "dc-1",
            "user_code": "WDJB-MJHT",
            "verification_uri": "https://id.example/device",
            "expires_in": 600,
            "interval": 0
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-1",
            "refresh_token": "rt-1",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer at-1"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(REPLY, "text/event-stream"))
        .mount(&server)
        .await;

    let sandbox = Sandbox {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir_all(sandbox.home()).unwrap();
    let uri = server.uri();
    std::fs::write(
        sandbox.home().join("config.toml"),
        format!(
            "[providers.gateway]\napi = \"openai-chat\"\nbase_url = \"{uri}/v1\"\n\n\
             [providers.gateway.oauth]\nflow = \"device\"\nclient_id = \"app-1\"\n\
             device_url = \"{uri}/device\"\ntoken_url = \"{uri}/token\"\n"
        ),
    )
    .unwrap();
    let prompt = ["-p", "hi", "--model", "gateway/small"];

    // Not signed in yet: the request is not sent without a token.
    let before = sandbox.azazel(&prompt).await;
    assert_eq!(before.status.code(), Some(1));
    assert!(
        trimmed(&before.stderr).contains("no credentials for gateway: run `azazel login gateway`"),
        "{}",
        trimmed(&before.stderr)
    );

    let login = sandbox.azazel(&["login", "gateway"]).await;
    assert_eq!(login.status.code(), Some(0), "{}", trimmed(&login.stderr));
    assert_eq!(
        trimmed(&login.stderr),
        "Open https://id.example/device and enter the code WDJB-MJHT"
    );
    let auth_file = sandbox.home().join("auth.json");
    assert_eq!(
        trimmed(&login.stdout),
        format!(
            "signed in to gateway; the login is kept in {}",
            auth_file.display()
        )
    );
    let stored: Value = serde_json::from_slice(&std::fs::read(&auth_file).unwrap()).unwrap();
    assert_eq!(stored["gateway"]["type"], "oauth");
    assert_eq!(stored["gateway"]["refresh"], "rt-1");

    let answered = sandbox.azazel(&prompt).await;
    assert_eq!(answered.status.code(), Some(0), "{}", trimmed(&answered.stderr));
    assert_eq!(trimmed(&answered.stdout), "hello from the gateway");

    let doctor = trimmed(&sandbox.azazel(&["doctor"]).await.stdout);
    assert!(
        doctor.contains("provider gateway: credential from auth.json (login)"),
        "{doctor}"
    );

    let logout = sandbox.azazel(&["logout", "gateway"]).await;
    assert_eq!(trimmed(&logout.stdout), "forgot the stored gateway login");
    assert_eq!(sandbox.azazel(&prompt).await.status.code(), Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_asks_its_inputs_and_its_login_keeps_the_address_requests_go_to() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/acme/device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": "dc-1",
            "user_code": "WDJB-MJHT",
            "verification_uri": "https://id.example/device",
            "interval": 0
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/acme/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-acme", "expires_in": 3600
        })))
        .mount(&server)
        .await;
    // The provider's own address is unset; the login's is the tenant's.
    Mock::given(method("POST"))
        .and(path("/acme/v1/chat/completions"))
        .and(header("authorization", "Bearer at-acme"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(REPLY, "text/event-stream"))
        .expect(1)
        .mount(&server)
        .await;
    let sandbox = Sandbox {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir_all(sandbox.home()).unwrap();
    let uri = server.uri();
    std::fs::write(
        sandbox.home().join("config.toml"),
        format!(
            "[providers.tenant]\napi = \"openai-chat\"\nbase_url = \"https://${{TENANT_HOST}}/v1\"\n\n\
             [providers.tenant.oauth]\nflow = \"device\"\nclient_id = \"app-1\"\n\
             device_url = \"{uri}/{{tenant}}/device\"\ntoken_url = \"{uri}/{{tenant}}/token\"\n\
             api_base_url = \"{uri}/{{tenant}}/v1\"\n\
             inputs = [{{ name = \"tenant\", prompt = \"Tenant:\", env = \"P2_TEST_TENANT\" }}]\n"
        ),
    )
    .unwrap();

    let mut login = Command::cargo_bin("azazel").unwrap();
    login
        .env("AZAZEL_HOME", sandbox.home())
        .env("P2_TEST_TENANT", "acme")
        .env("AZAZEL_TEST_OAUTH_MIN_INTERVAL", "0")
        .args(["login", "tenant"]);
    let login = tokio::task::spawn_blocking(move || login.output().unwrap())
        .await
        .unwrap();
    assert_eq!(login.status.code(), Some(0), "{}", trimmed(&login.stderr));
    let stored: Value =
        serde_json::from_slice(&std::fs::read(sandbox.home().join("auth.json")).unwrap()).unwrap();
    assert_eq!(stored["tenant"]["tenant"], "acme");
    assert_eq!(stored["tenant"]["base_url"], format!("{uri}/acme/v1"));

    let answered = sandbox
        .azazel(&[
            "-p",
            "hi",
            "--model",
            "tenant/small",
            "--no-memory",
            "--set",
            "session.auto_name=false",
        ])
        .await;
    assert_eq!(answered.status.code(), Some(0), "{}", trimmed(&answered.stderr));
    assert_eq!(trimmed(&answered.stdout), "hello from the gateway");
}

/// The stored sign-ins as `azazel login --status --output json` prints them.
async fn sign_ins(sandbox: &Sandbox) -> Vec<Value> {
    let status = sandbox.azazel(&["login", "--status", "--output", "json"]).await;
    assert_eq!(status.status.code(), Some(0), "{}", trimmed(&status.stderr));
    let shown = trimmed(&status.stdout);
    // Tokens are never printed.
    assert!(!shown.contains("at-") && !shown.contains("rt-"), "{shown}");
    serde_json::from_str::<Value>(&shown)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Puts `expires` (Unix milliseconds) into the stored login of `gateway`.
fn expire_at(sandbox: &Sandbox, expires: u64) {
    let file = sandbox.home().join("auth.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    stored["gateway"]["expires"] = json!(expires);
    std::fs::write(&file, stored.to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_status_of_a_sign_in_says_when_it_was_made_and_how_its_last_renewal_went() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "device_code": "dc-1",
            "user_code": "WDJB-MJHT",
            "verification_uri": "https://id.example/device",
            "expires_in": 600,
            "interval": 0
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(REPLY, "text/event-stream"))
        .mount(&server)
        .await;
    let token = |access: &str| {
        ResponseTemplate::new(200).set_body_json(json!({
            "access_token": access,
            "refresh_token": "rt-2",
            "expires_in": 7200
        }))
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-1",
            "refresh_token": "rt-1",
            "expires_in": 3600
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(token("at-2"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let sandbox = Sandbox {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir_all(sandbox.home()).unwrap();
    let uri = server.uri();
    std::fs::write(
        sandbox.home().join("config.toml"),
        format!(
            "[providers.gateway]\napi = \"openai-chat\"\nbase_url = \"{uri}/v1\"\n\n\
             [providers.gateway.oauth]\nflow = \"device\"\nclient_id = \"app-1\"\n\
             device_url = \"{uri}/device\"\ntoken_url = \"{uri}/token\"\n"
        ),
    )
    .unwrap();
    let prompt = ["-p", "hi", "--model", "gateway/small"];

    // Nothing is signed in to: an empty list, not an error.
    assert!(sign_ins(&sandbox).await.is_empty());
    let none = sandbox.azazel(&["login", "--status"]).await;
    assert_eq!(none.status.code(), Some(0));
    assert_eq!(
        trimmed(&none.stdout),
        "no sign-in is stored: run `azazel login <provider>`"
    );

    let before = unix_seconds();
    let login = sandbox.azazel(&["login", "gateway"]).await;
    assert_eq!(login.status.code(), Some(0), "{}", trimmed(&login.stderr));
    let after = unix_seconds();
    let made = sign_ins(&sandbox).await;
    assert_eq!(made.len(), 1);
    let signed_in = made[0]["signed_in_at"].as_u64().unwrap();
    assert!((before..=after).contains(&signed_in), "{signed_in}");
    let expires = made[0]["expires_at"].as_u64().unwrap();
    assert!((before + 3600..=after + 3600).contains(&expires), "{expires}");
    assert_eq!(
        (made[0]["provider"].as_str(), made[0]["label"].as_str()),
        (Some("gateway"), Some("default"))
    );
    // Nothing has tried to renew it yet.
    assert!(made[0].get("last_refresh").is_none(), "{}", made[0]);

    // The token runs out; the next request renews it, which the status then says.
    expire_at(&sandbox, 1);
    let answered = sandbox.azazel(&prompt).await;
    assert_eq!(answered.status.code(), Some(0), "{}", trimmed(&answered.stderr));
    let renewed = &sign_ins(&sandbox).await[0];
    assert_eq!(renewed["signed_in_at"].as_u64(), Some(signed_in));
    assert!(renewed["expires_at"].as_u64().unwrap() >= before + 7200);
    assert_eq!(renewed["last_refresh"]["ok"], true);
    assert!(renewed["last_refresh"]["at"].as_u64().unwrap() >= after);

    // The provider turns the refresh token down while the token in hand still lasts: the request
    // goes through on it and the status says the renewal failed.
    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "Refresh token not found or invalid"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(REPLY, "text/event-stream"))
        .mount(&server)
        .await;
    let soon = (unix_seconds() + 60) * 1000;
    expire_at(&sandbox, soon);
    let answered = sandbox.azazel(&prompt).await;
    assert_eq!(answered.status.code(), Some(0), "{}", trimmed(&answered.stderr));
    let failed = &sign_ins(&sandbox).await[0];
    assert_eq!(failed["signed_in_at"].as_u64(), Some(signed_in));
    assert_eq!(failed["expires_at"].as_u64(), Some(soon / 1000));
    assert_eq!(failed["last_refresh"]["ok"], false);
    // The status keeps what the provider said, in the words it used.
    assert_eq!(
        failed["last_refresh"]["error"],
        json!({
            "status": 400,
            "code": "invalid_grant",
            "description": "Refresh token not found or invalid"
        })
    );

    // For a person, one line each.
    let text = sandbox.azazel(&["login", "--status"]).await;
    let line = trimmed(&text.stdout);
    assert!(
        line.starts_with("gateway")
            && line.contains("signed in 20")
            && line.contains("last renewal failed")
            && line.contains("HTTP 400 invalid_grant: Refresh token not found or invalid"),
        "{line}"
    );

    // It is a command of its own: a provider beside it is a mistake.
    let mixed = sandbox.azazel(&["login", "gateway", "--status"]).await;
    assert_eq!(mixed.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_refresh_renews_a_token_inside_the_window_asks_no_model_and_exits_1_on_a_refusal() {
    let server = MockServer::start().await;
    let sandbox = Sandbox {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir_all(sandbox.home()).unwrap();
    let uri = server.uri();
    std::fs::write(
        sandbox.home().join("config.toml"),
        format!(
            "[providers.gateway]\napi = \"openai-chat\"\nbase_url = \"{uri}/v1\"\n\n\
             [providers.gateway.oauth]\nflow = \"device\"\nclient_id = \"app-1\"\n\
             device_url = \"{uri}/device\"\ntoken_url = \"{uri}/token\"\n"
        ),
    )
    .unwrap();
    // A sign-in whose token has two hours left.
    std::fs::write(
        sandbox.home().join("auth.json"),
        json!({"gateway": {
            "type": "oauth", "access": "at-1", "refresh": "rt-1",
            "expires": (unix_seconds() + 2 * 3600) * 1000
        }})
        .to_string(),
    )
    .unwrap();
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at-2",
            "refresh_token": "rt-2",
            "expires_in": 28800
        })))
        .mount(&server)
        .await;

    // Outside the window (the default is 30 minutes): left alone, and the provider hears nothing.
    let idle = sandbox.azazel(&["auth", "refresh"]).await;
    assert_eq!(idle.status.code(), Some(0), "{}", trimmed(&idle.stderr));
    assert!(
        trimmed(&idle.stdout).contains("not due"),
        "{}",
        trimmed(&idle.stdout)
    );
    assert!(server.received_requests().await.unwrap().is_empty());

    // Inside it: renewed now, with the new end printed and no token anywhere.
    let before = unix_seconds();
    let done = sandbox
        .azazel(&["auth", "refresh", "gateway", "--within", "180", "--json"])
        .await;
    assert_eq!(done.status.code(), Some(0), "{}", trimmed(&done.stderr));
    let shown = trimmed(&done.stdout);
    assert!(!shown.contains("at-") && !shown.contains("rt-"), "{shown}");
    let rows: Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(rows[0]["state"], "renewed");
    assert!(rows[0]["expires_at"].as_u64().unwrap() >= before + 28800 - 400);
    let seen = server.received_requests().await.unwrap();
    assert_eq!(seen.len(), 1);
    assert!(
        seen.iter().all(|request| request.url.path() == "/token"),
        "no model is asked"
    );
    let stored = &sign_ins(&sandbox).await[0];
    assert_eq!(stored["last_refresh"]["ok"], true);

    // The provider now refuses: exit 1 and its words, although the token in hand still works.
    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "Refresh token not found or invalid: rt-2 at-2"
        })))
        .mount(&server)
        .await;
    let refused = sandbox
        .azazel(&["auth", "refresh", "gateway", "--within", "600"])
        .await;
    assert_eq!(refused.status.code(), Some(1));
    let said = trimmed(&refused.stderr);
    assert!(
        said.contains("HTTP 400 invalid_grant") && said.contains("Refresh token not found or invalid"),
        "{said}"
    );
    assert!(!said.contains("rt-2") && !said.contains("at-2"), "{said}");

    // A provider nobody is signed in to is an error, not a silent success.
    let nobody = sandbox.azazel(&["auth", "refresh", "other"]).await;
    assert_eq!(nobody.status.code(), Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_refresh_says_which_sign_ins_need_no_renewal_or_cannot_be_renewed() {
    let sandbox = Sandbox {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir_all(sandbox.home()).unwrap();

    // Nothing stored and nothing named is no failure.
    let none = sandbox.azazel(&["auth", "refresh"]).await;
    assert_eq!(none.status.code(), Some(0), "{}", trimmed(&none.stderr));
    assert!(trimmed(&none.stdout).contains("no sign-in is stored"));
    let none = sandbox.azazel(&["auth", "refresh", "--json"]).await;
    assert_eq!(trimmed(&none.stdout), "[]");
    let huge = sandbox
        .azazel(&["auth", "refresh", "--within", "18446744073709551615"])
        .await;
    assert_eq!(huge.status.code(), Some(2), "{}", trimmed(&huge.stderr));

    std::fs::write(
        sandbox.home().join("config.toml"),
        "[providers.gateway]\napi = \"openai-chat\"\nbase_url = \"http://127.0.0.1:9/v1\"\n",
    )
    .unwrap();
    // `u64::MAX / 4` is how a token with no end is stored.
    let login = |expires: u64| json!({"type": "oauth", "access": "at-1", "refresh": "", "expires": expires});
    std::fs::write(
        sandbox.home().join("auth.json"),
        json!({
            "gateway": login(u64::MAX / 4),
            "gateway#short": login((unix_seconds() + 600) * 1000),
        })
        .to_string(),
    )
    .unwrap();
    let done = sandbox
        .azazel(&["auth", "refresh", "--within", "525600", "--json"])
        .await;
    assert_eq!(done.status.code(), Some(0), "{}", trimmed(&done.stderr));
    let rows: Value = serde_json::from_str(&trimmed(&done.stdout)).unwrap();
    assert_eq!(rows[0]["state"], "not_due");
    assert!(rows[0].get("expires_at").is_none(), "{rows}");
    assert_eq!(rows[1]["state"], "cannot_renew");
    assert!(rows[1]["expires_at"].is_u64(), "{rows}");
    let text = trimmed(&sandbox.azazel(&["auth", "refresh"]).await.stdout);
    assert!(text.contains("does not expire"), "{text}");
    assert!(text.contains("cannot renew; access token runs out in"), "{text}");

    // A sign-in kept for a provider this configuration does not have.
    std::fs::remove_file(sandbox.home().join("config.toml")).unwrap();
    let gone = sandbox.azazel(&["auth", "refresh", "gateway"]).await;
    assert_eq!(gone.status.code(), Some(1));
    assert!(
        trimmed(&gone.stderr).contains("not a provider of the configuration in use"),
        "{}",
        trimmed(&gone.stderr)
    );
}
