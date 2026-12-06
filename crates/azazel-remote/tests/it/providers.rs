//! The provider routes: who may call them, and that nothing reaches the stub when refused.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use azazel_remote::{Access, Conn, Options, Server, SessionInfo, Sessions, StartError};

use crate::common::*;

#[derive(Default)]
struct Stub {
    calls: AtomicUsize,
}

#[async_trait]
impl Sessions for Stub {
    async fn list(&self) -> Vec<SessionInfo> {
        Vec::new()
    }
    async fn open(&self, _id: &str) -> Result<Conn, String> {
        Err("none".into())
    }
    async fn providers(&self) -> Result<Vec<azazel_remote::ProviderRow>, StartError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
    async fn set_provider_key(&self, _p: &str, _k: &str) -> Result<(), StartError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn remove_provider(&self, _p: &str) -> Result<(), StartError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn provider_login(&self, _p: &str) -> Result<azazel_protocol::LoginBegun, StartError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(StartError::Invalid("stub".into()))
    }
    async fn provider_login_finish(
        &self,
        _p: &str,
        _i: &str,
        _c: &str,
    ) -> Result<azazel_protocol::LoginRow, StartError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(StartError::Invalid("stub".into()))
    }
}

async fn start(full_access: bool) -> (Server, Arc<Stub>) {
    let stub = Arc::new(Stub::default());
    let options = Options {
        full_access,
        ..options()
    };
    (Server::start(options, stub.clone()).await.unwrap(), stub)
}

const FINISH: &str = r#"{"login_id":"a","code_or_url":"b"}"#;

fn routes() -> [(&'static str, &'static str, &'static str); 6] {
    [
        ("GET", "/api/providers", ""),
        ("PUT", "/api/providers/openai/key", r#"{"key":"k"}"#),
        ("DELETE", "/api/providers/openai", ""),
        ("POST", "/api/providers/openai/login", ""),
        ("POST", "/api/providers/openai/login/finish", FINISH),
        ("GET", "/api/providers/openai/login/status?id=a", ""),
    ]
}

#[tokio::test]
async fn without_full_access_or_with_a_view_link_every_route_is_refused() {
    let (plain, stub) = start(false).await;
    let control = pair(&plain, Access::Control).await;
    let bearer = format!("Bearer {control}");
    for (method, path, body) in routes() {
        let headers = [("Authorization", bearer.as_str()), ("X-Azazel", "1")];
        let answer = request(plain.port(), method, path, &headers, body).await;
        assert_eq!(answer.status, 403, "{method} {path}");
    }
    let (full, full_stub) = start(true).await;
    let view = format!("Bearer {}", pair(&full, Access::View).await);
    for (method, path, body) in routes() {
        let headers = [("Authorization", view.as_str()), ("X-Azazel", "1")];
        let answer = request(full.port(), method, path, &headers, body).await;
        assert_eq!(answer.status, 403, "{method} {path}");
    }
    assert_eq!(stub.calls.load(Ordering::SeqCst), 0);
    assert_eq!(full_stub.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_change_needs_the_header_and_a_cookie_one_needs_the_servers_origin() {
    let (server, stub) = start(true).await;
    let link = server.link(Access::Control);
    let body = serde_json::json!({ "secret": secret(&link.url) }).to_string();
    let paired = request(server.port(), "POST", "/api/pair", &[("X-Azazel", "1")], &body).await;
    assert_eq!(paired.status, 200);
    let cookie = paired.headers["set-cookie"]
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let own = format!("http://127.0.0.1:{}", server.port());
    for (method, path, body) in routes()
        .into_iter()
        .filter(|(method, ..)| *method != "GET")
    {
        let no_header = [("Cookie", cookie.as_str()), ("Origin", own.as_str())];
        assert_eq!(
            request(server.port(), method, path, &no_header, body)
                .await
                .status,
            403,
            "no header {method} {path}"
        );
        let no_origin = [("Cookie", cookie.as_str()), ("X-Azazel", "1")];
        assert_eq!(
            request(server.port(), method, path, &no_origin, body)
                .await
                .status,
            403,
            "no origin {method} {path}"
        );
        let foreign = [
            ("Cookie", cookie.as_str()),
            ("X-Azazel", "1"),
            ("Origin", "https://evil.example"),
        ];
        assert_eq!(
            request(server.port(), method, path, &foreign, body).await.status,
            403,
            "foreign {method} {path}"
        );
    }
    assert_eq!(stub.calls.load(Ordering::SeqCst), 0);
    // The same device with everything in order gets through.
    let good = [
        ("Cookie", cookie.as_str()),
        ("X-Azazel", "1"),
        ("Origin", own.as_str()),
    ];
    assert_eq!(
        request(server.port(), "GET", "/api/providers", &good, "")
            .await
            .status,
        200
    );
    assert_eq!(
        request(server.port(), "DELETE", "/api/providers/openai", &good, "")
            .await
            .status,
        204
    );
}
