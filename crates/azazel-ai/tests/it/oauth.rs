use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use azazel_ai::credentials::now_ms;
use azazel_ai::oauth::map::NEVER;
use azazel_ai::oauth::refresh::{Renewal, refresh_login};
use azazel_ai::oauth::{Refusal, begin, device, finish, login, pkce};
use azazel_ai::providers::http::{HttpProvider, http_client};
use azazel_ai::{
    AiError, Auth, Credential, Credentials, LoginUi, OAuthError, OAuthFlow, OAuthSettings, Provider,
    ProviderConfig, StallLimits, WireApi,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn settings(server: &MockServer, flow: OAuthFlow) -> OAuthSettings {
    OAuthSettings {
        flow,
        client_id: "app-1".into(),
        authorize_url: format!("{}/authorize", server.uri()),
        token_url: format!("{}/token", server.uri()),
        device_url: format!("{}/device", server.uri()),
        scopes: vec!["models".into(), "offline_access".into()],
        ..Default::default()
    }
}

/// The pairs of a query string or a form body.
fn pairs(encoded: &str) -> BTreeMap<String, String> {
    reqwest::Url::parse(&format!("http://x/?{encoded}"))
        .unwrap()
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// The form bodies the token endpoint received, in order.
async fn token_forms(server: &MockServer) -> Vec<BTreeMap<String, String>> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path() == "/token")
        .map(|request| pairs(&String::from_utf8_lossy(&request.body)))
        .collect()
}

fn granted(access: &str, refresh: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "access_token": access,
        "refresh_token": refresh,
        "expires_in": 3600,
        "token_type": "Bearer"
    }))
}

fn refused(code: &str) -> ResponseTemplate {
    ResponseTemplate::new(400).set_body_json(json!({ "error": code }))
}

/// What the person pastes, made from the query of the sign-in address they saw.
type Paste = fn(&BTreeMap<String, String>) -> String;

/// The person signing in: what they are shown goes to `shown`, and when asked to paste the
/// redirect address they answer with `pasted`.
struct Person {
    shown: mpsc::UnboundedSender<String>,
    last: Mutex<String>,
    pasted: Option<Paste>,
}

fn person(pasted: Option<Paste>) -> (Person, mpsc::UnboundedReceiver<String>) {
    let (shown, seen) = mpsc::unbounded_channel();
    let person = Person {
        shown,
        last: Mutex::default(),
        pasted,
    };
    (person, seen)
}

/// The query of the sign-in address in a shown text.
fn sign_in_query(shown: &str) -> BTreeMap<String, String> {
    let url = shown.lines().last().unwrap();
    pairs(url.split_once('?').unwrap().1)
}

#[async_trait]
impl LoginUi for Person {
    fn show(&self, text: &str) {
        *self.last.lock().unwrap() = text.to_string();
        let _ = self.shown.send(text.to_string());
    }

    async fn ask(&self, _: &str) -> Option<String> {
        let query = sign_in_query(&self.last.lock().unwrap());
        self.pasted.map(|pasted| pasted(&query))
    }
}

#[tokio::test]
async fn a_pkce_login_ends_when_the_browser_reaches_the_loopback_address() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-1", "rt-1"))
        .expect(1)
        .mount(&server)
        .await;
    let settings = settings(&server, OAuthFlow::Pkce);
    let (person, mut seen) = person(None);
    let http = azazel_ai::tls::client();

    // The browser: asks for an icon first, then follows the redirect the server would send.
    let browser = tokio::spawn({
        let http = http.clone();
        async move {
            let query = sign_in_query(&seen.recv().await.unwrap());
            let redirect = &query["redirect_uri"];
            let icon = http
                .get(redirect.replace("/callback", "/favicon.ico"))
                .send()
                .await
                .unwrap();
            assert_eq!(icon.status(), 404);
            let landed = http
                .get(format!("{redirect}?code=the%20code&state={}", query["state"]))
                .send()
                .await
                .unwrap();
            assert_eq!(landed.status(), 200);
            assert!(landed.text().await.unwrap().contains("Signed in"));
            query
        }
    });
    let before = now_ms();
    let credential = login(&http, &settings, &person, &CancellationToken::new())
        .await
        .unwrap();
    let query = browser.await.unwrap();

    let Credential::OAuth {
        access,
        refresh,
        expires,
        ..
    } = credential
    else {
        panic!("an OAuth entry");
    };
    assert_eq!((access.as_str(), refresh.as_str()), ("at-1", "rt-1"));
    assert!(expires >= before + 3_600_000 && expires <= now_ms() + 3_600_000);

    assert_eq!(query["response_type"], "code");
    assert_eq!(query["client_id"], "app-1");
    assert_eq!(query["scope"], "models offline_access");
    assert_eq!(query["code_challenge_method"], "S256");
    assert!(
        query["redirect_uri"].starts_with("http://127.0.0.1:")
            && query["redirect_uri"].ends_with("/callback")
    );

    let forms = token_forms(&server).await;
    assert_eq!(forms.len(), 1);
    let form = &forms[0];
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "the code");
    assert_eq!(form["client_id"], "app-1");
    assert_eq!(form["redirect_uri"], query["redirect_uri"]);
    // The verifier sent to the token endpoint is the one the challenge was made from.
    assert_eq!(pkce::challenge(&form["code_verifier"]), query["code_challenge"]);
}

#[tokio::test]
async fn a_redirect_from_another_login_or_a_refusal_ends_the_login_without_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at", "rt"))
        .expect(0)
        .mount(&server)
        .await;
    let settings = settings(&server, OAuthFlow::Pkce);
    let http = azazel_ai::tls::client();

    for (query, expected) in [
        ("code=x&state=someone-elses", OAuthError::State),
        (
            "error=access_denied&error_description=The+user+said+no",
            OAuthError::Refused {
                status: None,
                code: "access_denied".into(),
                description: "The user said no".into(),
            },
        ),
    ] {
        let (person, mut seen) = person(None);
        let browser = tokio::spawn({
            let http = http.clone();
            async move {
                let redirect = sign_in_query(&seen.recv().await.unwrap())["redirect_uri"].clone();
                http.get(format!("{redirect}?{query}"))
                    .send()
                    .await
                    .unwrap()
                    .status()
            }
        });
        let outcome = login(&http, &settings, &person, &CancellationToken::new()).await;
        assert_eq!(outcome.unwrap_err(), expected);
        assert_eq!(browser.await.unwrap(), 400);
    }

    // Nobody signs in: the login ends when it is cancelled.
    let (person, _seen) = person(None);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        login(&http, &settings, &person, &cancel).await.unwrap_err(),
        OAuthError::Cancelled
    );
}

#[tokio::test]
async fn when_the_redirect_port_is_taken_the_pasted_address_finishes_the_login() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-1", "rt-1"))
        .mount(&server)
        .await;
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut settings = settings(&server, OAuthFlow::Pkce);
    settings.redirect_port = taken.local_addr().unwrap().port();
    let http = azazel_ai::tls::client();

    let (pasting, _seen) = person(Some(|query| {
        format!("{}?code=pasted&state={}", query["redirect_uri"], query["state"])
    }));
    let credential = login(&http, &settings, &pasting, &CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(credential, Credential::OAuth { access, .. } if access == "at-1"));
    let form = &token_forms(&server).await[0];
    assert_eq!(form["code"], "pasted");
    assert_eq!(
        form["redirect_uri"],
        format!("http://127.0.0.1:{}/callback", settings.redirect_port)
    );

    // With nobody to paste it, the login says why it cannot go on.
    let (silent, _seen) = person(None);
    let failed = login(&http, &settings, &silent, &CancellationToken::new())
        .await
        .unwrap_err();
    let OAuthError::Config(why) = failed else {
        panic!("{failed:?}");
    };
    assert!(
        why.starts_with(&format!("cannot listen on port {}: ", settings.redirect_port)),
        "{why}"
    );
}

#[tokio::test]
async fn the_device_flow_waits_longer_after_slow_down_and_stops_when_told() {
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
    for step in [refused("authorization_pending"), refused("slow_down")] {
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(step)
            .up_to_n_times(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-d", "rt-d"))
        .mount(&server)
        .await;
    let settings = settings(&server, OAuthFlow::Device);
    let http = azazel_ai::tls::client();

    let mut code = device::start(&http, &settings, &settings.device_url)
        .await
        .unwrap();
    // The provider's zero interval is raised to the 5 s floor; the test then polls at once.
    assert_eq!((code.user_code.as_str(), code.interval), ("WDJB-MJHT", Some(5)));
    code.interval = Some(0);
    let step = Duration::from_millis(300);
    let begun = Instant::now();
    let tokens = device::poll(
        &http,
        &settings,
        &settings.token_url,
        &code,
        step,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(begun.elapsed() >= step, "{:?}", begun.elapsed());
    assert_eq!(
        (tokens.access.as_str(), tokens.refresh.as_deref()),
        ("at-d", Some("rt-d"))
    );
    let forms = token_forms(&server).await;
    assert_eq!(forms.len(), 3);
    assert_eq!(
        forms[2]["grant_type"],
        "urn:ietf:params:oauth:grant-type:device_code"
    );
    assert_eq!(
        (forms[2]["device_code"].as_str(), forms[2]["client_id"].as_str()),
        ("dc-1", "app-1")
    );

    // The whole login shows where to go and what to enter.
    let (person, mut seen) = person(None);
    let credential = crate::hurried(login(&http, &settings, &person, &CancellationToken::new()))
        .await
        .unwrap();
    assert!(matches!(credential, Credential::OAuth { access, .. } if access == "at-d"));
    assert_eq!(
        seen.recv().await.unwrap(),
        "Open https://id.example/device and enter the code WDJB-MJHT"
    );

    let cancel = CancellationToken::new();
    cancel.cancel();
    let slow = device::DeviceCode {
        interval: Some(60),
        ..code.clone()
    };
    assert_eq!(
        device::poll(&http, &settings, &settings.token_url, &slow, step, &cancel)
            .await
            .unwrap_err(),
        OAuthError::Cancelled
    );
    let stale = device::DeviceCode {
        expires_in: Some(0),
        ..code
    };
    assert_eq!(
        device::poll(
            &http,
            &settings,
            &settings.token_url,
            &stale,
            step,
            &CancellationToken::new()
        )
        .await
        .unwrap_err(),
        OAuthError::TimedOut
    );
}

fn provider(oauth: Option<OAuthSettings>) -> ProviderConfig {
    ProviderConfig {
        requires_key: true,
        oauth,
        ..ProviderConfig::new("gateway", WireApi::OpenAiChat, "http://gateway.invalid/v1")
    }
}

/// A store whose `gateway` login has `left` to live.
fn store(dir: &Path, left: Duration) -> Arc<Credentials> {
    let credentials = Credentials::with_env(dir.join("auth.json"), Arc::new(|_| None));
    let login = Credential::OAuth {
        access: "at-1".into(),
        refresh: "rt-1".into(),
        expires: now_ms() + left.as_millis() as u64,
        extra: BTreeMap::from([("account".to_string(), json!("me"))]),
    };
    credentials.store("gateway", login).unwrap();
    Arc::new(credentials)
}

fn access(auth: Result<Auth, AiError>) -> String {
    match auth {
        Ok(Auth::OAuth { access, .. }) => access,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_renewal_whose_caller_gives_up_still_saves_the_new_login() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2").set_delay(Duration::from_millis(300)))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::from_secs(1));
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));

    // The caller is dropped once the refresh token is on its way.
    let sent = async {
        while token_forms(&server).await.is_empty() {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        biased;
        () = sent => {}
        answer = credentials.resolve(&provider) => panic!("{answer:?}"),
    }
    let saved = async {
        loop {
            if let Some(Credential::OAuth { refresh, .. }) = credentials.load().remove("gateway")
                && refresh == "rt-2"
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), saved)
        .await
        .expect("the new refresh token is saved");
}

#[tokio::test]
async fn a_slow_login_server_does_not_count_against_the_time_limit_of_a_model_listing() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2").set_delay(Duration::from_millis(600)))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [{ "id": "m1" }] })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::from_secs(1));
    let config = ProviderConfig {
        base_url: server.uri(),
        ..provider(Some(settings(&server, OAuthFlow::Pkce)))
    };
    let limits = StallLimits {
        first_event: Some(Duration::from_millis(400)),
        stall: None,
        total: None,
    };
    let listing = HttpProvider::new(config, http_client(), credentials).with_stall(limits);
    let models = listing.list_models().await.unwrap();
    assert_eq!(models[0].id, "m1");
}

#[tokio::test]
async fn requests_that_find_the_token_expiring_share_one_refresh() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2").set_delay(Duration::from_millis(150)))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::from_secs(60));
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));

    let (a, b, c) = tokio::join!(
        credentials.resolve(&provider),
        credentials.resolve(&provider),
        credentials.resolve(&provider)
    );
    assert_eq!([access(a), access(b), access(c)], ["at-2", "at-2", "at-2"]);
    // Another process, which only shares the file, finds the new login too.
    let other = Credentials::with_env(dir.path().join("auth.json"), Arc::new(|_| None));
    assert_eq!(access(other.resolve(&provider).await), "at-2");

    let form = &token_forms(&server).await[0];
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(
        (form["refresh_token"].as_str(), form["client_id"].as_str()),
        ("rt-1", "app-1")
    );
    let Some(Credential::OAuth { refresh, extra, .. }) = credentials.load().remove("gateway") else {
        panic!("the login is kept");
    };
    assert_eq!(refresh, "rt-2");
    assert_eq!(extra["account"], "me");
}

#[tokio::test]
async fn two_processes_that_find_the_token_due_at_once_send_the_refresh_token_once() {
    // The provider rotates the refresh token, so a second exchange of `rt-1` would be refused and
    // would take the login with it. Each `Credentials` stands for a process: the lock they share is
    // the file's, and the one that waits must read the new login instead of sending the old token.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2").set_delay(Duration::from_millis(200)))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let first = store(dir.path(), Duration::from_secs(60));
    let second = Credentials::with_env(dir.path().join("auth.json"), Arc::new(|_| None));
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));

    let (a, b) = tokio::join!(
        refresh_login(&first, &provider, "gateway", Duration::from_secs(300)),
        refresh_login(&second, &provider, "gateway", Duration::from_secs(300)),
    );
    let renewed = [a.unwrap(), b.unwrap()]
        .iter()
        .filter(|renewal| matches!(renewal, Renewal::Renewed { .. }))
        .count();
    assert_eq!(renewed, 1, "one of them renewed, the other found it done");
    let Some(Credential::OAuth { refresh, .. }) = first.load().remove("gateway") else {
        panic!("the login is kept");
    };
    assert_eq!(refresh, "rt-2");
}

#[tokio::test]
async fn refreshing_early_renews_only_a_token_inside_the_window() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::from_secs(2 * 3600));
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));

    let outside = refresh_login(&credentials, &provider, "gateway", Duration::from_secs(30 * 60))
        .await
        .unwrap();
    assert!(matches!(outside, Renewal::NotDue { .. }));
    assert!(server.received_requests().await.unwrap().is_empty());

    let inside = refresh_login(&credentials, &provider, "gateway", Duration::from_secs(3 * 3600))
        .await
        .unwrap();
    let Renewal::Renewed { expires } = inside else {
        panic!("{inside:?}");
    };
    assert!(
        expires > now_ms() + 3000 * 1000,
        "the new token's end is reported"
    );
    assert_eq!(token_forms(&server).await.len(), 1);
    let Some(Credential::OAuth {
        access,
        refresh,
        extra,
        ..
    }) = credentials.load().remove("gateway")
    else {
        panic!("the login is kept");
    };
    assert_eq!((access.as_str(), refresh.as_str()), ("at-2", "rt-2"));
    assert_eq!(extra["last_refresh"]["ok"], true);
}

#[tokio::test]
async fn refreshing_early_reports_a_refusal_even_while_the_token_in_hand_works() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "Refresh token not found or invalid"
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::from_secs(2 * 3600));
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let within = Duration::from_secs(3 * 3600);

    // A request would carry on with the token it has; asking early must say the refresh token is dead.
    let AiError::Auth(said) = refresh_login(&credentials, &provider, "gateway", within)
        .await
        .unwrap_err()
    else {
        panic!("a refusal is an auth error");
    };
    assert!(
        said.contains("HTTP 400 invalid_grant") && said.contains("Refresh token not found or invalid"),
        "{said}"
    );
    assert_eq!(access(credentials.resolve(&provider).await), "at-1");
    // The refusal stands, so it is reported again and nothing more is sent.
    assert!(
        refresh_login(&credentials, &provider, "gateway", within)
            .await
            .is_err()
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// Stores a login under `key` that ends at `expires` (Unix milliseconds).
fn put(credentials: &Credentials, key: &str, refresh: &str, expires: u64) {
    let login = Credential::OAuth {
        access: "at-1".into(),
        refresh: refresh.into(),
        expires,
        extra: BTreeMap::new(),
    };
    credentials.store(key, login).unwrap();
}

#[tokio::test]
async fn refreshing_early_tells_a_login_that_cannot_be_renewed_from_a_failed_renewal() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    let with = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let without = provider(None);
    let hour = Duration::from_secs(3600);
    let ends = now_ms() + 600_000;
    for (provider, refresh) in [(&with, ""), (&without, "rt-1")] {
        put(&credentials, "gateway", refresh, ends);
        assert_eq!(
            refresh_login(&credentials, provider, "gateway", hour).await,
            Ok(Renewal::CannotRenew { expires: ends })
        );
        put(&credentials, "gateway", refresh, 1);
        assert_eq!(
            refresh_login(&credentials, provider, "gateway", hour).await,
            Err(AiError::Auth(
                "login for gateway has expired: run `azazel login gateway`".into()
            ))
        );
    }
    // A token with no end is not due, however long the window.
    put(&credentials, "gateway", "rt-1", NEVER);
    assert_eq!(
        refresh_login(&credentials, &with, "gateway", Duration::MAX).await,
        Ok(Renewal::NotDue { expires: NEVER })
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_rate_limited_renewal_says_why_when_asked_early_and_stays_a_rate_limit_for_a_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(429).set_body_json(json!({
            "error": "slow_down",
            "error_description": "wait a minute, rt-1"
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));

    let said = refresh_login(&credentials, &provider, "gateway", Duration::ZERO)
        .await
        .unwrap_err()
        .to_string();
    assert!(said.contains("HTTP 429 slow_down: wait a minute"), "{said}");
    assert!(!said.contains("rt-1"), "{said}");
    assert_eq!(
        credentials.resolve(&provider).await,
        Err(AiError::RateLimit { retry_after: None })
    );
}

#[tokio::test]
async fn a_window_longer_than_the_token_lives_never_sends_a_spent_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2").set_delay(Duration::from_millis(200)))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-3", "rt-3"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let first = store(dir.path(), Duration::from_secs(60));
    let second = Credentials::with_env(dir.path().join("auth.json"), Arc::new(|_| None));
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
    // The new token lives an hour, so it is inside the window too: the second renews again.
    let window = Duration::from_secs(3 * 3600);

    let (a, b) = tokio::join!(
        refresh_login(&first, &provider, "gateway", window),
        refresh_login(&second, &provider, "gateway", window),
    );
    a.unwrap();
    b.unwrap();
    let sent: Vec<String> = token_forms(&server)
        .await
        .into_iter()
        .map(|mut form| form.remove("refresh_token").unwrap())
        .collect();
    assert_eq!(sent, ["rt-1", "rt-2"]);
}

#[tokio::test]
async fn two_accounts_of_a_provider_renewed_at_once_are_both_kept() {
    let server = MockServer::start().await;
    for (sent, access, refresh) in [("rt-1", "at-2", "rt-2"), ("rt-work", "at-w", "rt-w")] {
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains(format!("refresh_token={sent}&")))
            .respond_with(granted(access, refresh).set_delay(Duration::from_millis(100)))
            .expect(1)
            .mount(&server)
            .await;
    }
    let dir = tempfile::tempdir().unwrap();
    let first = store(dir.path(), Duration::from_secs(60));
    put(&first, "gateway#work", "rt-work", now_ms() + 60_000);
    let second = Credentials::with_env(dir.path().join("auth.json"), Arc::new(|_| None));
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let window = Duration::from_secs(300);

    let (a, b) = tokio::join!(
        refresh_login(&first, &provider, "gateway", window),
        refresh_login(&second, &provider, "gateway#work", window),
    );
    a.unwrap();
    b.unwrap();
    let kept: Vec<String> = first
        .load()
        .into_values()
        .map(|login| match login {
            Credential::OAuth { refresh, .. } => refresh,
            Credential::ApiKey { key } => key,
        })
        .collect();
    assert_eq!(kept, ["rt-2", "rt-w"]);
}

#[tokio::test]
async fn a_login_that_cannot_be_refreshed_lasts_until_it_expires() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(refused("invalid_grant"))
        .mount(&server)
        .await;
    let expired = |outcome: Result<Auth, AiError>, said: &str| {
        let text = match said {
            "" => "login for gateway has expired: run `azazel login gateway`".to_string(),
            said => {
                format!("login for gateway was refused by the provider ({said}); run `azazel login gateway`")
            }
        };
        assert_eq!(outcome.unwrap_err(), AiError::Auth(text));
    };
    let dir = tempfile::tempdir().unwrap();

    // The server no longer accepts the refresh token.
    let revoked = provider(Some(settings(&server, OAuthFlow::Pkce)));
    assert_eq!(
        access(store(dir.path(), Duration::from_secs(60)).resolve(&revoked).await),
        "at-1"
    );
    expired(
        store(dir.path(), Duration::ZERO).resolve(&revoked).await,
        "HTTP 400 invalid_grant",
    );

    // The server cannot be reached: the token in hand is used while it lasts.
    let mut unreachable = settings(&server, OAuthFlow::Pkce);
    // A port that was just free and is closed again: connecting is refused at once.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    unreachable.token_url = format!("http://127.0.0.1:{port}/token");
    let unreachable = provider(Some(unreachable));
    assert_eq!(
        access(
            store(dir.path(), Duration::from_secs(60))
                .resolve(&unreachable)
                .await
        ),
        "at-1"
    );
    let gone = store(dir.path(), Duration::ZERO)
        .resolve(&unreachable)
        .await
        .unwrap_err();
    assert!(
        matches!(&gone, AiError::Network(why) if why.starts_with("could not refresh the login for gateway: ")),
        "{gone:?}"
    );

    // A provider without an authorisation server has nothing to refresh with.
    let plain = provider(None);
    assert_eq!(
        access(store(dir.path(), Duration::from_secs(60)).resolve(&plain).await),
        "at-1"
    );
    expired(store(dir.path(), Duration::ZERO).resolve(&plain).await, "");
}

#[tokio::test]
async fn a_refused_refresh_token_is_kept_with_the_providers_words_and_is_not_sent_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "Refresh token not found or invalid"
        })))
        .mount(&server)
        .await;
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    let said = "login for gateway was refused by the provider \
        (HTTP 400 invalid_grant: Refresh token not found or invalid); run `azazel login gateway`";

    // The first call asks the provider; the next two answer the stored refusal and send nothing.
    for _ in 0..3 {
        assert_eq!(
            credentials.resolve(&provider).await.unwrap_err(),
            AiError::Auth(said.into())
        );
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    let login = credentials.logins().remove(0);
    assert!(matches!(login.last_refresh, Some((_, false))));
    assert_eq!(
        login.refusal,
        Some(Refusal {
            status: Some(400),
            code: "invalid_grant".into(),
            description: "Refresh token not found or invalid".into(),
        })
    );

    // A new sign-in replaces the login and its note, so the provider is asked again.
    let renewed = store(dir.path(), Duration::ZERO);
    assert!(renewed.resolve(&provider).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_renewal_answered_with_a_logout_asks_for_a_new_sign_in_and_is_not_sent_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "access_token": "", "shouldLogout": true })),
        )
        .mount(&server)
        .await;
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    for _ in 0..2 {
        let error = credentials.resolve(&provider).await.unwrap_err();
        assert!(
            matches!(&error, AiError::Auth(said) if said.contains("run `azazel login gateway`")),
            "{error:?}"
        );
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// An answer of the token endpoint with an `error` member.
fn answer(status: u16, code: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({ "error": code }))
}

/// Sets when the stored `gateway` login's last renewal was noted.
fn noted_at(credentials: &Credentials, at: u64) {
    credentials
        .modify(|entries| {
            if let Some(Credential::OAuth { extra, .. }) = entries.get_mut("gateway") {
                extra.get_mut("last_refresh").unwrap()["at"] = json!(at);
            }
        })
        .unwrap();
}

#[tokio::test]
async fn a_refusal_that_says_nothing_about_the_token_is_tried_again_and_names_its_kind() {
    for (status, code, kind) in [
        (429, "temporarily_unavailable", "rate"),
        (503, "temporarily_unavailable", "network"),
        (408, "timeout", "network"),
        (404, "not_found", "network"),
        (401, "invalid_client", "auth"),
        (400, "invalid_request", "auth"),
        (403, "access_denied", "auth"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(answer(status, code))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(granted("at-2", "rt-2"))
            .mount(&server)
            .await;
        let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
        let dir = tempfile::tempdir().unwrap();
        let credentials = store(dir.path(), Duration::ZERO);

        let error = credentials.resolve(&provider).await.unwrap_err();
        match kind {
            "rate" => assert_eq!(error, AiError::RateLimit { retry_after: None }, "{status}"),
            "auth" => assert!(
                matches!(&error, AiError::Auth(text) if text.contains("azazel login gateway")
                    && text.contains("[providers.gateway.oauth]") && text.contains(code)),
                "{status}: {error:?}"
            ),
            _ => assert!(matches!(error, AiError::Network(_)), "{status}: {error:?}"),
        }
        let refusal = credentials.logins().remove(0).refusal.unwrap();
        assert_eq!((refusal.status, refusal.code.as_str()), (Some(status), code));
        // Asked again, not answered from the note.
        assert_eq!(access(credentials.resolve(&provider).await), "at-2", "{status}");
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        assert_eq!(credentials.logins().remove(0).refusal, None);
    }
}

#[tokio::test]
async fn an_invalid_grant_is_asked_again_for_another_client_another_token_and_after_six_hours() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(answer(400, "invalid_grant"))
        .mount(&server)
        .await;
    let gateway = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    let sent = || async { server.received_requests().await.unwrap().len() };

    assert!(credentials.resolve(&gateway).await.is_err());
    assert!(credentials.resolve(&gateway).await.is_err());
    assert_eq!(sent().await, 1);

    // After six hours the same token is tried once more; just under, it is not.
    let hour = 60 * 60 * 1000;
    noted_at(&credentials, now_ms() - 5 * hour);
    assert!(credentials.resolve(&gateway).await.is_err());
    assert_eq!(sent().await, 1);
    noted_at(&credentials, now_ms() - 7 * hour);
    assert!(credentials.resolve(&gateway).await.is_err());
    assert_eq!(sent().await, 2);

    // A note dated in the future (a clock that was set back) lapses as well.
    noted_at(&credentials, now_ms() + 7 * hour);
    assert!(credentials.resolve(&gateway).await.is_err());
    assert_eq!(sent().await, 3);

    // Another client id is another question.
    let mut other = settings(&server, OAuthFlow::Pkce);
    other.client_id = "app-2".into();
    assert!(credentials.resolve(&provider(Some(other))).await.is_err());
    assert_eq!(sent().await, 4);

    // A new sign-in (`store` is what `keep()` ends in) replaces the note: its token is asked.
    credentials
        .store(
            "gateway",
            Credential::OAuth {
                access: "at-9".into(),
                refresh: "rt-9".into(),
                expires: now_ms(),
                extra: BTreeMap::new(),
            },
        )
        .unwrap();
    assert_eq!(credentials.logins().remove(0).refusal, None);
    assert!(credentials.resolve(&gateway).await.is_err());
    assert_eq!(sent().await, 5);
    assert_eq!(token_forms(&server).await[4]["refresh_token"], "rt-9");

    // Only the token changes under a standing note (another process wrote it): asked as well.
    credentials
        .modify(|entries| {
            if let Some(Credential::OAuth { refresh, .. }) = entries.get_mut("gateway") {
                *refresh = "rt-5".into();
            }
        })
        .unwrap();
    assert!(credentials.resolve(&gateway).await.is_err());
    assert_eq!(token_forms(&server).await[5]["refresh_token"], "rt-5");
}

#[tokio::test]
async fn what_the_server_echoes_of_what_it_was_sent_is_never_kept_or_shown() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant\u{1b}[31m",
            "error_description": "Invalid refresh token: rt-1 for at-1 secret s3cret\u{1b}[2J\nnext"
        })))
        .mount(&server)
        .await;
    let mut gateway = settings(&server, OAuthFlow::Pkce);
    gateway.client_secret = "s3cret".into();
    let provider = provider(Some(gateway));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);

    let error = credentials.resolve(&provider).await.unwrap_err().to_string();
    let file = std::fs::read_to_string(dir.path().join("auth.json")).unwrap();
    let shown = format!("{error}{file}{:?}", credentials.logins());
    // `rt-1` and `at-1` are still in the file as the stored login itself: look at the note.
    let note = file.split("last_refresh").nth(1).unwrap();
    for secret in ["rt-1", "at-1", "s3cret", "\u{1b}"] {
        assert!(!note.contains(secret), "{secret} in {note}");
        assert!(!error.contains(secret), "{secret} in {error}");
    }
    assert!(!shown.contains('\u{1b}'));
    let refusal = credentials.logins().remove(0).refusal.unwrap();
    assert_eq!(refusal.code, "invalid_grant31m");
    assert_eq!(
        refusal.description,
        "Invalid refresh token: … for … secret …[2Jnext"
    );
}

#[tokio::test]
async fn a_token_echoed_broken_up_or_percent_encoded_is_scrubbed_and_a_proxy_page_is_not_shown() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "bad r\nt-1 and s3%2Fcret%2B and s3%2fcret%2b and \u{202e}x\u{200b}y"
        })))
        .mount(&server)
        .await;
    let mut gateway = settings(&server, OAuthFlow::Pkce);
    gateway.client_secret = "s3/cret+".into();
    let provider = provider(Some(gateway));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    let _ = credentials.resolve(&provider).await;
    let refusal = credentials.logins().remove(0).refusal.unwrap();
    assert_eq!(refusal.description, "bad … and … and … and xy");

    // A proxy's page, or a body with a token in it, never reaches the error text.
    let proxy = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(502).set_body_string("<html>Bad gateway rt-1 SECRET-PAGE</html>"))
        .mount(&proxy)
        .await;
    let provider = self::provider(Some(settings(&proxy, OAuthFlow::Pkce)));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    let error = credentials.resolve(&provider).await.unwrap_err();
    assert!(
        matches!(&error, AiError::Network(text) if text.contains("HTTP 502")),
        "{error:?}"
    );
    let text = error.to_string();
    assert!(
        !text.contains("SECRET-PAGE") && !text.contains("Bad gateway") && !text.contains("rt-1"),
        "{text}"
    );
}

#[tokio::test]
async fn a_long_description_is_cut_and_an_old_note_without_an_error_has_no_refusal() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "x".repeat(1000)
        })))
        .mount(&server)
        .await;
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::ZERO);
    assert!(credentials.resolve(&provider).await.is_err());
    assert_eq!(
        credentials.logins().remove(0).refusal.unwrap().description.len(),
        300
    );

    // A note written before the reason was kept: failed, with no `error`.
    credentials
        .modify(|entries| {
            if let Some(Credential::OAuth { extra, .. }) = entries.get_mut("gateway") {
                extra.insert("last_refresh".into(), json!({ "at": now_ms(), "ok": false }));
            }
        })
        .unwrap();
    let login = credentials.logins().remove(0);
    assert!(matches!(login.last_refresh, Some((_, false))));
    assert_eq!(login.refusal, None);
    // It latches nothing: the provider is asked.
    assert!(credentials.resolve(&provider).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

/// What `begin` printed in its address: the query.
fn begun_query(url: &str) -> BTreeMap<String, String> {
    pairs(url.split_once('?').unwrap().1)
}

#[tokio::test]
async fn a_sign_in_begun_here_ends_with_the_address_the_browser_ended_up_at() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-1", "rt-1"))
        .mount(&server)
        .await;
    let settings = settings(&server, OAuthFlow::Pkce);
    let http = azazel_ai::tls::client();

    let begun = begin(&http, &settings, &BTreeMap::new()).await.unwrap();
    let query = begun_query(&begun.url);
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["client_id"], "app-1");
    assert_eq!(query["code_challenge_method"], "S256");
    // Nothing listens for the redirect: the browser lands on an address that answers nobody.
    assert!(token_forms(&server).await.is_empty());

    let before = now_ms();
    let credential = finish(
        &http,
        &begun,
        &format!(
            "{}?code=the%20code&state={}",
            query["redirect_uri"], query["state"]
        ),
    )
    .await
    .unwrap();
    let Credential::OAuth {
        access,
        refresh,
        extra,
        ..
    } = credential
    else {
        panic!("an OAuth entry");
    };
    assert_eq!((access.as_str(), refresh.as_str()), ("at-1", "rt-1"));
    // The time of the sign-in is kept with the login.
    let signed_in = extra["signed_in_at"].as_u64().unwrap();
    assert!((before..=now_ms()).contains(&signed_in), "{signed_in}");

    let form = &token_forms(&server).await[0];
    assert_eq!(form["code"], "the code");
    assert_eq!(form["redirect_uri"], query["redirect_uri"]);
    assert_eq!(pkce::challenge(&form["code_verifier"]), query["code_challenge"]);
}

#[tokio::test]
async fn a_begun_sign_in_takes_the_address_its_query_the_code_or_the_code_with_its_state() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-1", "rt-1"))
        .mount(&server)
        .await;
    let settings = settings(&server, OAuthFlow::Pkce);
    let http = azazel_ai::tls::client();
    let begun = begin(&http, &settings, &BTreeMap::new()).await.unwrap();
    let query = begun_query(&begun.url);
    let (redirect, state) = (&query["redirect_uri"], &query["state"]);

    for pasted in [
        format!("{redirect}?code=c1&state={state}"),
        format!("  code=c1&state={state}\n"),
        format!("c1#{state}"),
        "c1".to_string(),
    ] {
        finish(&http, &begun, &pasted).await.unwrap();
    }
    let codes: Vec<String> = token_forms(&server)
        .await
        .into_iter()
        .map(|form| form["code"].clone())
        .collect();
    assert_eq!(codes, ["c1", "c1", "c1", "c1"]);

    // Something that is not this sign-in's, or not a code at all, asks the server for nothing.
    for (pasted, expected) in [
        (
            format!("{redirect}?code=c1&state=someone-elses"),
            OAuthError::State,
        ),
        ("c1#someone-elses".to_string(), OAuthError::State),
        (
            format!("{redirect}?error=access_denied&state={state}"),
            OAuthError::Refused {
                status: None,
                code: "access_denied".into(),
                description: String::new(),
            },
        ),
        (
            format!("{redirect}?state={state}"),
            OAuthError::Protocol("the redirect carries no authorisation code".into()),
        ),
        (
            "  ".to_string(),
            OAuthError::Protocol("the redirect carries no authorisation code".into()),
        ),
    ] {
        assert_eq!(
            finish(&http, &begun, &pasted).await.unwrap_err(),
            expected,
            "{pasted}"
        );
    }
    assert_eq!(token_forms(&server).await.len(), 4);
}

#[tokio::test]
async fn a_code_alone_ends_only_a_sign_in_that_uses_pkce_and_a_code_with_equals_signs_is_still_a_code() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-1", "rt-1"))
        .mount(&server)
        .await;
    let http = azazel_ai::tls::client();

    // With PKCE the code is tied to this sign-in by its verifier, so it may come alone, and a
    // padded code is not read as a query.
    let begun = begin(&http, &settings(&server, OAuthFlow::Pkce), &BTreeMap::new())
        .await
        .unwrap();
    finish(&http, &begun, "Zm9vYg==").await.unwrap();
    assert_eq!(token_forms(&server).await[0]["code"], "Zm9vYg==");

    // Without it nothing but the state binds the code to this sign-in, so the state must come.
    let mut plain = settings(&server, OAuthFlow::Pkce);
    plain.pkce = false;
    let begun = begin(&http, &plain, &BTreeMap::new()).await.unwrap();
    let state = begun_query(&begun.url)["state"].clone();
    let refusal = finish(&http, &begun, "Zm9vYg==").await.unwrap_err();
    assert!(
        matches!(&refusal, OAuthError::Config(why) if why.contains("code#state")),
        "{refusal}"
    );
    assert_eq!(token_forms(&server).await.len(), 1);
    finish(&http, &begun, &format!("Zm9vYg==#{state}")).await.unwrap();
    assert_eq!(token_forms(&server).await[1]["code"], "Zm9vYg==");
    assert_eq!(
        finish(&http, &begun, "Zm9vYg==#someone-elses").await.unwrap_err(),
        OAuthError::State
    );
}

#[tokio::test]
async fn only_a_sign_in_that_ends_with_a_code_can_be_begun_and_it_cannot_ask_questions() {
    let server = MockServer::start().await;
    let http = azazel_ai::tls::client();

    let device = begin(&http, &settings(&server, OAuthFlow::Device), &BTreeMap::new()).await;
    assert!(
        matches!(&device, Err(OAuthError::Config(why)) if why.contains("code brought back")),
        "{}",
        device.err().map_or_else(String::new, |e| e.to_string())
    );

    let mut asking = settings(&server, OAuthFlow::Pkce);
    asking.token_url = format!("{}/{{tenant}}/token", server.uri());
    asking.inputs = vec![azazel_ai::oauth::LoginInput {
        name: "tenant".into(),
        prompt: "Tenant:".into(),
        env: None,
        optional: false,
        suffix: None,
    }];
    let unanswered = begin(&http, &asking, &BTreeMap::new()).await.err().unwrap();
    assert_eq!(
        unanswered,
        OAuthError::Config("the sign-in needs the tenant, and none was given".into())
    );
    let given = BTreeMap::from([("tenant".to_string(), "acme".to_string())]);
    assert!(begin(&http, &asking, &given).await.is_ok());
}

#[tokio::test]
async fn a_renewal_that_stops_before_the_token_request_is_noted_as_failed_too() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/discovery"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/account"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    // The login server cannot be found.
    let mut unfound = settings(&server, OAuthFlow::Pkce);
    unfound.discovery_url = Some(format!("{}/discovery", server.uri()));
    let dir = tempfile::tempdir().unwrap();
    let credentials = signed_in_store(dir.path(), Duration::ZERO, 1_000);
    let error = credentials.resolve(&provider(Some(unfound))).await.unwrap_err();
    assert!(
        matches!(&error, AiError::Network(why) if why.starts_with("could not reach the login server")),
        "{error:?}"
    );
    assert!(matches!(credentials.logins()[0].last_refresh, Some((_, false))));

    // The token request worked and the account endpoint did not answer: the renewal failed.
    let mut unnamed = settings(&server, OAuthFlow::Pkce);
    unnamed.refresh = Some(azazel_ai::oauth::RefreshSettings {
        userinfo: Some(azazel_ai::oauth::UserInfo {
            url: format!("{}/account", server.uri()),
            fields: BTreeMap::new(),
        }),
        ..Default::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let credentials = signed_in_store(dir.path(), Duration::ZERO, 1_000);
    let error = credentials.resolve(&provider(Some(unnamed))).await.unwrap_err();
    assert!(
        matches!(&error, AiError::Network(why) if why.starts_with("could not read the account")),
        "{error:?}"
    );
    let login = credentials.logins().remove(0);
    assert_eq!(login.signed_in_at, Some(1_000));
    assert!(matches!(login.last_refresh, Some((_, false))));
}

#[tokio::test]
async fn a_login_server_that_cannot_be_found_does_not_stop_a_token_that_still_works() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/discovery"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let mut oauth = settings(&server, OAuthFlow::Pkce);
    oauth.discovery_url = Some(format!("{}/discovery", server.uri()));
    let provider = provider(Some(oauth));
    let dir = tempfile::tempdir().unwrap();
    // Inside the margin a request renews in, and not run out.
    let credentials = store(dir.path(), Duration::from_secs(120));

    assert_eq!(access(credentials.resolve(&provider).await), "at-1");
    assert!(matches!(credentials.logins()[0].last_refresh, Some((_, false))));
    // Whoever asks early is told that the renewal failed.
    let error = refresh_login(&credentials, &provider, "gateway", Duration::from_secs(1800))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, AiError::Network(why) if why.starts_with("could not reach the login server")),
        "{error:?}"
    );
}

#[tokio::test]
async fn an_unreadable_account_after_an_exchange_keeps_the_new_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-3", "rt-3"))
        .mount(&server)
        .await;
    // The account endpoint fails once, echoing every token, and then answers.
    Mock::given(method("GET"))
        .and(path("/account"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": "invalid_token",
            "error_description": "got at-1 rt-1 at-2 rt-2"
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/account"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "sub": "other" })))
        .mount(&server)
        .await;
    let mut settings = settings(&server, OAuthFlow::Pkce);
    settings.refresh = Some(azazel_ai::oauth::RefreshSettings {
        userinfo: Some(azazel_ai::oauth::UserInfo {
            url: format!("{}/account", server.uri()),
            fields: BTreeMap::from([("account".to_string(), "sub".to_string())]),
        }),
        ..Default::default()
    });
    let provider = provider(Some(settings));
    let dir = tempfile::tempdir().unwrap();
    // The token in hand still has a minute, so only the failed renewal can retire it.
    let credentials = store(dir.path(), Duration::from_secs(60));

    let error = credentials.resolve(&provider).await.unwrap_err().to_string();
    assert!(error.contains("could not read the account"), "{error}");
    assert!(!error.contains("at-") && !error.contains("rt-"), "{error}");
    let Some(Credential::OAuth {
        refresh,
        expires,
        extra,
        ..
    }) = credentials.load().remove("gateway")
    else {
        panic!("the login is kept");
    };
    assert_eq!((refresh.as_str(), expires), ("rt-2", 0));
    assert_eq!(extra["account"], "me");

    // The next request renews with the kept token and uses it only once the account is read.
    let Auth::OAuth { access, fields } = credentials.resolve(&provider).await.unwrap() else {
        panic!("a login");
    };
    assert_eq!((access.as_str(), fields["account"].as_str()), ("at-3", "other"));
    let sent: Vec<String> = token_forms(&server)
        .await
        .into_iter()
        .map(|mut form| form.remove("refresh_token").unwrap())
        .collect();
    assert_eq!(sent, ["rt-1", "rt-2"]);
}

/// `settings` of a provider that reads the account again after every renewal.
fn with_account_endpoint(server: &MockServer) -> OAuthSettings {
    let mut settings = settings(server, OAuthFlow::Pkce);
    settings.refresh = Some(azazel_ai::oauth::RefreshSettings {
        userinfo: Some(azazel_ai::oauth::UserInfo {
            url: format!("{}/account", server.uri()),
            fields: BTreeMap::new(),
        }),
        ..Default::default()
    });
    settings
}

/// The stored refresh token of `gateway` and when its access token ends.
fn kept(credentials: &Credentials) -> (String, String, u64) {
    match credentials.load().remove("gateway") {
        Some(Credential::OAuth {
            access,
            refresh,
            expires,
            ..
        }) => (access, refresh, expires),
        other => panic!("the login is kept: {other:?}"),
    }
}

#[tokio::test]
async fn an_account_endpoint_that_refuses_is_not_retried_and_one_that_is_down_is() {
    for (status, refuses) in [(403, true), (404, true), (429, false), (503, false)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(granted("at-2", "rt-2"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/account"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let credentials = store(dir.path(), Duration::from_secs(60));
        let provider = provider(Some(with_account_endpoint(&server)));

        let error = refresh_login(&credentials, &provider, "gateway", Duration::from_secs(300))
            .await
            .unwrap_err();
        match &error {
            AiError::Auth(said) if refuses => {
                assert!(said.contains("[providers.gateway.oauth]"), "{said}");
            }
            AiError::Network(_) if !refuses => {}
            other => panic!("HTTP {status}: {other:?}"),
        }
        assert_eq!(kept(&credentials), ("at-2".into(), "rt-2".into(), 0));
    }
}

#[tokio::test]
async fn an_unrotated_refresh_token_is_kept_and_no_echo_of_a_secret_is_shown() {
    let server = MockServer::start().await;
    // The answer rotates nothing; the tokens and the secret hold characters a form encodes.
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at/2+",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/account"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": "invalid_token",
            "error_description": "got at-1 rt-1 at/2+ at%2F2%2B app pass/+1 app%20pass%2F%2B1 app%20pass%2f%2b1"
        })))
        .mount(&server)
        .await;
    let mut settings = with_account_endpoint(&server);
    settings.client_secret = "app pass/+1".into();
    let provider = provider(Some(settings));
    let dir = tempfile::tempdir().unwrap();
    let credentials = store(dir.path(), Duration::from_secs(60));

    let said = credentials.resolve(&provider).await.unwrap_err().to_string();
    assert!(said.contains("HTTP 401 invalid_token: got"), "{said}");
    for secret in ["at-1", "rt-1", "at/2", "at%2F", "pass"] {
        assert!(!said.contains(secret), "{secret} in {said}");
    }
    assert_eq!(kept(&credentials), ("at/2+".into(), "rt-1".into(), 0));
    // The next renewal sends the refresh token that was kept.
    credentials.resolve(&provider).await.unwrap_err();
    let sent: Vec<String> = token_forms(&server)
        .await
        .into_iter()
        .map(|mut form| form.remove("refresh_token").unwrap())
        .collect();
    assert_eq!(sent, ["rt-1", "rt-1"]);
}

/// A store with a login that was made at `signed_in_at` and has `left` to live.
fn signed_in_store(dir: &Path, left: Duration, signed_in_at: u64) -> Arc<Credentials> {
    let credentials = store(dir, left);
    credentials
        .modify(|entries| {
            if let Some(Credential::OAuth { extra, .. }) = entries.get_mut("gateway") {
                extra.insert("signed_in_at".to_string(), json!(signed_in_at));
            }
        })
        .unwrap();
    credentials
}

#[tokio::test]
async fn the_sign_in_time_outlives_refreshes_and_each_renewal_is_noted_with_how_it_went() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(granted("at-2", "rt-2"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(refused("invalid_grant"))
        .mount(&server)
        .await;
    let provider = provider(Some(settings(&server, OAuthFlow::Pkce)));
    let dir = tempfile::tempdir().unwrap();
    let signed_in = now_ms() - 20 * 86_400_000;
    let credentials = signed_in_store(dir.path(), Duration::from_secs(60), signed_in);

    let login = || credentials.logins().remove(0);
    let before = login();
    assert_eq!(
        (before.provider.as_str(), before.label.as_str()),
        ("gateway", "default")
    );
    assert_eq!(
        (before.signed_in_at, before.last_refresh),
        (Some(signed_in), None)
    );

    // The token is about to run out: the first refresh works.
    let asked = now_ms();
    assert_eq!(access(credentials.resolve(&provider).await), "at-2");
    let renewed = login();
    assert_eq!(renewed.signed_in_at, Some(signed_in));
    let (at, ok) = renewed.last_refresh.unwrap();
    assert!(ok && (asked..=now_ms()).contains(&at), "{at}");
    assert!(renewed.expires.unwrap() > before.expires.unwrap());

    // The next one is refused while the token in hand is still good: the token is used, and the
    // note says the renewal failed.
    let held = now_ms() + 60_000;
    credentials
        .modify(|entries| {
            if let Some(Credential::OAuth { expires, .. }) = entries.get_mut("gateway") {
                *expires = held;
            }
        })
        .unwrap();
    assert_eq!(access(credentials.resolve(&provider).await), "at-2");
    let failed = login();
    assert_eq!(failed.signed_in_at, Some(signed_in));
    assert!(matches!(failed.last_refresh, Some((_, false))));
    // A refusal changes nothing about the token itself.
    assert_eq!(failed.expires, Some(held));
}

#[test]
fn the_stored_sign_ins_are_listed_without_keys_or_mcp_logins_and_with_no_end_where_the_provider_gave_none() {
    let dir = tempfile::tempdir().unwrap();
    let credentials = Credentials::with_env(dir.path().join("auth.json"), Arc::new(|_| None));
    let login = |expires: u64, extra: serde_json::Value| Credential::OAuth {
        access: "a".into(),
        refresh: "r".into(),
        expires,
        extra: serde_json::from_value(extra).unwrap(),
    };
    credentials
        .store("zeta", login(azazel_ai::oauth::map::NEVER, json!({})))
        .unwrap();
    credentials
        .store("alpha#work", login(5_000, json!({ "signed_in_at": 1_000 })))
        .unwrap();
    credentials
        .store(
            "alpha",
            login(
                9_000,
                json!({ "signed_in_at": 2_000, "last_refresh": { "at": 3_000, "ok": true } }),
            ),
        )
        .unwrap();
    credentials
        .store("keyed", Credential::ApiKey { key: "k".into() })
        .unwrap();
    // The login of an MCP server is kept in the same file, under its address; it is not a provider's.
    credentials
        .store(
            "mcp:https://tools.example/mcp?workspace=1",
            login(7_000, json!({ "mcp": { "client_id": "c" } })),
        )
        .unwrap();

    let logins: Vec<_> = credentials
        .logins()
        .into_iter()
        .map(|l| (l.provider, l.label, l.signed_in_at, l.expires, l.last_refresh))
        .collect();
    assert_eq!(
        logins,
        [
            (
                "alpha".into(),
                "default".into(),
                Some(2_000),
                Some(9_000),
                Some((3_000, true))
            ),
            ("alpha".into(), "work".into(), Some(1_000), Some(5_000), None),
            ("zeta".into(), "default".into(), None, None, None),
        ]
    );
}
