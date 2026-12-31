use std::io::Read;

use azazel_remote::Access;

use crate::common::*;

const GZIP: (&str, &str) = ("Accept-Encoding", "gzip");

#[tokio::test]
async fn the_page_prefers_brotli_then_gzip_then_plain() {
    let (server, ..) = server().await;
    let port = server.port();
    let plain = request(port, "GET", "/", &[], "").await;
    let both = request(port, "GET", "/", &[("Accept-Encoding", "gzip, deflate, br")], "").await;
    assert_eq!(both.headers["content-encoding"], "br");
    assert_eq!(both.headers["vary"], "Accept-Encoding");
    let mut decoded = Vec::new();
    brotli::BrotliDecompress(&mut &both.body[..], &mut decoded).unwrap();
    let zipped = request(port, "GET", "/", &[GZIP], "").await;
    assert_eq!(zipped.headers["content-encoding"], "gzip");
    let mut inflated = Vec::new();
    flate2::read::GzDecoder::new(&zipped.body[..])
        .read_to_end(&mut inflated)
        .unwrap();
    assert_eq!(decoded, inflated);
    assert_eq!(decoded, plain.body);
    let refused = request(port, "GET", "/", &[("Accept-Encoding", "br;q=0, gzip")], "").await;
    assert_eq!(refused.headers["content-encoding"], "gzip");
    assert!(!plain.headers.contains_key("content-encoding"));
}

#[tokio::test]
async fn the_page_is_public_and_comes_gzipped_only_to_a_browser_that_accepts_it() {
    let (server, ..) = server().await;
    let port = server.port();
    let plain = request(port, "GET", "/", &[], "").await;
    assert_eq!(plain.status, 200);
    assert!(plain.text().contains("<html") && !plain.headers.contains_key("content-encoding"));
    let csp = &plain.headers["content-security-policy"];
    assert!(csp.contains("default-src 'self'") && csp.contains("frame-ancestors 'none'"));
    assert_eq!(plain.headers["x-content-type-options"], "nosniff");
    assert_eq!(plain.headers["referrer-policy"], "no-referrer");

    let zipped = request(port, "GET", "/", &[GZIP], "").await;
    assert_eq!(zipped.headers["content-encoding"], "gzip");
    let mut inflated = String::new();
    flate2::read::GzDecoder::new(&zipped.body[..])
        .read_to_string(&mut inflated)
        .unwrap();
    assert_eq!(inflated, plain.text());

    // A path the page routes by itself gets the page; a file that is not there does not.
    assert_eq!(request(port, "GET", "/s/abc", &[], "").await.text(), plain.text());
    assert_eq!(
        request(port, "GET", "/_app/immutable/gone.js", &[], "")
            .await
            .status,
        404
    );
    let tag = &plain.headers["etag"];
    assert_eq!(
        request(port, "GET", "/", &[("If-None-Match", tag)], "")
            .await
            .status,
        304
    );
}

#[tokio::test]
async fn a_request_for_another_host_or_origin_is_refused() {
    let (server, ..) = server().await;
    let port = server.port();
    let token = pair(&server, Access::Control).await;
    let auth = format!("Bearer {token}");
    let rebound = request(port, "GET", "/", &[("Host", "evil.example:80")], "").await;
    assert_eq!(rebound.status, 421);
    let rebound = request(
        port,
        "GET",
        "/api/me",
        &[("Host", "evil.example"), ("Authorization", &auth)],
        "",
    )
    .await;
    assert_eq!(rebound.status, 421);
    let foreign = request(
        port,
        "GET",
        "/api/me",
        &[("Origin", "https://evil.example"), ("Authorization", &auth)],
        "",
    )
    .await;
    assert_eq!(foreign.status, 403);
    let own = format!("http://localhost:{port}");
    let host = format!("localhost:{port}");
    let local = request(
        port,
        "GET",
        "/api/me",
        &[("Host", &host), ("Origin", &own), ("Authorization", &auth)],
        "",
    )
    .await;
    assert_eq!(local.status, 200);
}

#[tokio::test]
async fn the_api_needs_a_device_and_a_link_makes_one_once() {
    let (server, ..) = server().await;
    let port = server.port();
    for path in ["/api/me", "/api/sessions"] {
        assert_eq!(request(port, "GET", path, &[], "").await.status, 401, "{path}");
    }
    let nope = request(port, "GET", "/api/me", &[("Authorization", "Bearer nope")], "").await;
    assert_eq!(nope.status, 401);

    let link = server.link(Access::View);
    assert!(link.url.starts_with(&format!("http://127.0.0.1:{port}/#pair=")));
    let body = serde_json::json!({ "secret": secret(&link.url), "bearer": true }).to_string();
    // A POST that a plain HTML form could send is not accepted.
    assert_eq!(request(port, "POST", "/api/pair", &[], &body).await.status, 403);
    let first = request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &body).await;
    assert_eq!(first.status, 200);
    assert_eq!(first.json()["access"], "view");
    let second = request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &body).await;
    assert_eq!(second.status, 401);

    let auth = format!("Bearer {}", first.json()["token"].as_str().unwrap());
    let me = request(port, "GET", "/api/me", &[("Authorization", &auth)], "").await;
    assert_eq!((me.status, me.json()["access"].clone()), (200, "view".into()));
    assert_eq!(me.headers["cache-control"], "no-store");
    let sessions = request(port, "GET", "/api/sessions", &[("Authorization", &auth)], "")
        .await
        .json();
    assert_eq!(sessions["sessions"][0]["id"], "s1");
    assert_eq!(sessions["sessions"][0]["kind"], "background");
}

#[tokio::test]
async fn a_browser_gets_a_cookie_and_signs_out_with_it() {
    let (server, ..) = server().await;
    let port = server.port();
    let link = server.link(Access::Control);
    let body = serde_json::json!({ "secret": secret(&link.url) }).to_string();
    let paired = request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &body).await;
    assert_eq!(paired.status, 200);
    assert!(paired.json().get("token").is_none());
    let cookie = &paired.headers["set-cookie"];
    assert!(
        cookie.starts_with("azazel_device=")
            && cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Strict")
    );
    assert!(!cookie.contains("Secure"), "plain http on localhost");
    let value = cookie.split(';').next().unwrap().to_string();

    assert_eq!(
        request(port, "GET", "/api/me", &[("Cookie", &value)], "")
            .await
            .status,
        200
    );
    // A request that rides on a cookie says where it comes from.
    let post = &[("Cookie", value.as_str()), ("X-Azazel", "1")];
    assert_eq!(request(port, "POST", "/api/logout", post, "").await.status, 403);
    let origin = format!("http://127.0.0.1:{port}");
    let with_origin = &[
        ("Cookie", value.as_str()),
        ("X-Azazel", "1"),
        ("Origin", origin.as_str()),
    ];
    assert_eq!(
        request(port, "POST", "/api/logout", with_origin, "").await.status,
        204
    );
    assert_eq!(
        request(port, "GET", "/api/me", &[("Cookie", &value)], "")
            .await
            .status,
        401
    );
}

#[tokio::test]
async fn a_view_device_cannot_make_a_link() {
    let (server, ..) = server().await;
    let port = server.port();
    let view = format!("Bearer {}", pair(&server, Access::View).await);
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let post = |auth: String, access: &'static str| async move {
        let body = format!(r#"{{"access":"{access}"}}"#);
        request(
            port,
            "POST",
            "/api/links",
            &[("Authorization", &auth), ("X-Azazel", "1")],
            &body,
        )
        .await
    };
    assert_eq!(post(view.clone(), "control").await.status, 403);
    // Not even a view link: it would give itself a later end and every socket.
    assert_eq!(post(view, "view").await.status, 403);
    let made = post(control, "control").await;
    assert_eq!(made.status, 200);
    let url = made.json()["url"].as_str().unwrap().to_string();
    assert!(url.contains("#pair="));
    // The made link pairs, once.
    let body = serde_json::json!({ "secret": secret(&url), "bearer": true }).to_string();
    assert_eq!(
        request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &body)
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn too_many_wrong_secrets_are_turned_away_even_for_the_right_one() {
    let (server, ..) = server().await;
    let port = server.port();
    let link = server.link(Access::Control);
    let wrong = r#"{"secret":"nope"}"#;
    for _ in 0..5 {
        assert_eq!(
            request(port, "POST", "/api/pair", &[("X-Azazel", "1")], wrong)
                .await
                .status,
            401
        );
    }
    let right = serde_json::json!({ "secret": secret(&link.url) }).to_string();
    assert_eq!(
        request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &right)
            .await
            .status,
        429
    );
}

#[tokio::test]
async fn a_public_address_is_accepted_and_makes_the_cookie_secure() {
    let (server, ..) = server().await;
    let port = server.port();
    assert_eq!(
        request(port, "GET", "/", &[("Host", "abc.example.com")], "")
            .await
            .status,
        421
    );
    server.set_public_url("https://abc.example.com/").unwrap();
    assert_eq!(
        request(port, "GET", "/", &[("Host", "abc.example.com")], "")
            .await
            .status,
        200
    );
    let link = server.link(Access::Control);
    assert!(link.url.starts_with("https://abc.example.com/#pair="));
    let body = serde_json::json!({ "secret": secret(&link.url) }).to_string();
    let headers = [
        ("X-Azazel", "1"),
        ("Host", "abc.example.com"),
        ("Origin", "https://abc.example.com"),
    ];
    let paired = request(port, "POST", "/api/pair", &headers, &body).await;
    assert!(paired.headers["set-cookie"].contains("; Secure"));
    let other = [("X-Azazel", "1"), ("Origin", "https://other.example.com")];
    assert_eq!(
        request(port, "POST", "/api/pair", &other, &body).await.status,
        403
    );
    assert!(server.set_public_url("ftp://x").is_err());
}

#[tokio::test]
async fn a_taken_port_gives_way_to_the_next_one() {
    // Tests running beside this one hold ports of their own, so the port taken here is one whose
    // successor is free.
    let (_taken, port) = loop {
        let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = taken.local_addr().unwrap().port();
        if port < u16::MAX - 10
            && tokio::net::TcpListener::bind(("127.0.0.1", port + 1))
                .await
                .is_ok()
        {
            break (taken, port);
        }
    };
    let (fake, _) = Fake::new();
    let mut options = options();
    options.port = port;
    let server = azazel_remote::Server::start(options, fake).await.unwrap();
    assert!((port + 1..port + 10).contains(&server.port()));
    assert!(server.urls()[0].ends_with(&server.port().to_string()));
}

#[tokio::test]
async fn a_controller_starts_a_session_in_a_folder_it_may_use() {
    let (server, fake, _) = server().await;
    let port = server.port();
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let view = format!("Bearer {}", pair(&server, Access::View).await);
    // A browser reads what it may do from the pairing answer first.
    let link = server.link(Access::Control);
    let body = serde_json::json!({ "secret": secret(&link.url), "bearer": true }).to_string();
    let paired = request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &body).await;
    assert_eq!(paired.json()["can_start"], true);
    let me =
        |auth: String| async move { request(port, "GET", "/api/me", &[("Authorization", &auth)], "").await };
    assert_eq!(me(control.clone()).await.json()["can_start"], true);
    assert_eq!(me(view.clone()).await.json()["can_start"], false);

    let post = |auth: String, path: &'static str, body: &'static str| async move {
        request(
            port,
            "POST",
            path,
            &[("Authorization", &auth), ("X-Azazel", "1")],
            body,
        )
        .await
    };
    let listed = post(control.clone(), "/api/folders", "{}").await;
    assert_eq!(listed.status, 200, "{}", listed.text());
    assert_eq!(listed.json()["folders"][0]["path"], "/work");
    let inside = post(control.clone(), "/api/folders", r#"{"under":"/work"}"#).await;
    assert_eq!(inside.json()["folders"][0]["path"], "/work/app");
    assert_eq!(
        post(control.clone(), "/api/folders", r#"{"under":"/etc"}"#)
            .await
            .status,
        403
    );

    let started = post(
        control.clone(),
        "/api/sessions",
        r#"{"cwd":"/work","prompt":"hi","mode":"auto","request_id":"r1"}"#,
    )
    .await;
    assert_eq!(started.status, 200, "{}", started.text());
    assert_eq!(started.json()["id"], "s2");
    let asked = fake.started.lock().unwrap()[0].clone();
    assert_eq!(
        (
            asked.prompt.as_deref(),
            asked.mode.as_deref(),
            asked.request_id.as_deref()
        ),
        (Some("hi"), Some("auto"), Some("r1"))
    );
    assert_eq!(
        post(control.clone(), "/api/sessions", r#"{"cwd":"/missing"}"#)
            .await
            .status,
        400
    );
    assert_eq!(
        post(control.clone(), "/api/sessions", r#"{"cwd":"/etc"}"#)
            .await
            .status,
        403
    );
    assert_eq!(
        post(control.clone(), "/api/sessions", r#"{"cwd":"  "}"#)
            .await
            .status,
        400
    );

    // A viewer can neither look nor start, and a page without the header cannot either.
    assert_eq!(post(view.clone(), "/api/folders", "{}").await.status, 403);
    assert_eq!(
        post(view, "/api/sessions", r#"{"cwd":"/work"}"#).await.status,
        403
    );
    let bare = request(
        port,
        "POST",
        "/api/sessions",
        &[("Authorization", &control)],
        r#"{"cwd":"/work"}"#,
    )
    .await;
    assert_eq!(bare.status, 403);
    assert_eq!(fake.started.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_controller_lists_earlier_sessions_and_goes_on_with_one_but_a_viewer_cannot() {
    let (server, fake, _) = server().await;
    let port = server.port();
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let view = format!("Bearer {}", pair(&server, Access::View).await);
    let post = |auth: String, path: &'static str, body: &'static str| async move {
        request(
            port,
            "POST",
            path,
            &[("Authorization", &auth), ("X-Azazel", "1")],
            body,
        )
        .await
    };

    let all = post(control.clone(), "/api/history", "{}").await;
    assert_eq!(all.status, 200, "{}", all.text());
    assert_eq!(all.json()["sessions"].as_array().unwrap().len(), 2);
    let found = post(control.clone(), "/api/history", r#"{"query":"parser"}"#).await;
    assert_eq!(found.json()["sessions"][0]["id"], "old1");
    assert_eq!(found.json()["sessions"].as_array().unwrap().len(), 1);

    // No folder is named: the earlier session has its own.
    let resumed = post(control.clone(), "/api/sessions", r#"{"resume":"old1"}"#).await;
    assert_eq!(resumed.status, 200, "{}", resumed.text());
    assert_eq!(resumed.json()["id"], "s3");
    assert_eq!(fake.started.lock().unwrap()[0].resume.as_deref(), Some("old1"));
    // Neither a folder nor a session to go on with is no request.
    assert_eq!(post(control.clone(), "/api/sessions", "{}").await.status, 400);

    // A viewer can neither list nor continue; a page without the header cannot either.
    assert_eq!(post(view.clone(), "/api/history", "{}").await.status, 403);
    assert_eq!(
        post(view, "/api/sessions", r#"{"resume":"old1"}"#).await.status,
        403
    );
    let bare = request(port, "POST", "/api/history", &[("Authorization", &control)], "{}").await;
    assert_eq!(bare.status, 403);
    assert_eq!(fake.started.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn bypass_is_refused_to_a_new_session_unless_allowed_and_starts_are_limited() {
    let (server, fake, _) = server().await;
    let port = server.port();
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let post = |body: &'static str| {
        let control = control.clone();
        async move {
            request(
                port,
                "POST",
                "/api/sessions",
                &[("Authorization", &control), ("X-Azazel", "1")],
                body,
            )
            .await
        }
    };
    assert_eq!(post(r#"{"cwd":"/work","mode":"bypass"}"#).await.status, 403);
    // The session would trim it, so the check reads it as the session does.
    assert_eq!(post(r#"{"cwd":"/work","mode":" bypass\n"}"#).await.status, 403);
    assert_eq!(post(r#"{"cwd":"/work","mode":"Bypass"}"#).await.status, 400);
    assert!(fake.started.lock().unwrap().is_empty());
    for _ in 0..10 {
        assert_eq!(post(r#"{"cwd":"/work"}"#).await.status, 200);
    }
    let over = post(r#"{"cwd":"/work"}"#).await;
    assert_eq!(over.status, 429);
    assert_eq!(over.headers["retry-after"], "60");
    assert_eq!(fake.started.lock().unwrap().len(), 10);
}

#[tokio::test]
async fn me_says_whether_the_server_gives_full_access() {
    let me_of = |full_access: bool| async move {
        let (fake, _received) = Fake::new();
        let server = azazel_remote::Server::start(
            azazel_remote::Options {
                full_access,
                ..options()
            },
            fake,
        )
        .await
        .unwrap();
        let port = server.port();
        let link = server.link(Access::Control);
        let body = serde_json::json!({ "secret": secret(&link.url), "bearer": true }).to_string();
        let paired = request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &body).await;
        let auth = format!("Bearer {}", paired.json()["token"].as_str().unwrap());
        request(port, "GET", "/api/me", &[("Authorization", &auth)], "")
            .await
            .json()
    };
    assert_eq!(me_of(false).await["full_access"], false);
    assert_eq!(me_of(true).await["full_access"], true);
}

#[tokio::test]
async fn a_control_device_lists_the_paired_devices_without_their_tokens() {
    let (server, ..) = server().await;
    let port = server.port();
    let control = pair(&server, Access::Control).await;
    let view = pair(&server, Access::View).await;
    let auth = format!("Bearer {control}");

    let listed = request(port, "GET", "/api/devices", &[("Authorization", &auth)], "").await;
    assert_eq!(listed.status, 200, "{}", listed.text());
    let devices = listed.json()["devices"].as_array().unwrap().clone();
    assert_eq!(devices.len(), 2);
    let accesses: Vec<_> = devices.iter().map(|d| d["access"].as_str().unwrap()).collect();
    assert_eq!(accesses, ["control", "view"]);
    let current: Vec<_> = devices.iter().map(|d| d["current"].as_bool().unwrap()).collect();
    assert_eq!(current, [true, false]);
    for device in &devices {
        assert!(device["paired"].as_str().unwrap().contains('T'));
        assert!(device["expires"].as_str().unwrap().contains('T'));
        assert!(!device["id"].as_str().unwrap().is_empty());
    }
    let text = listed.text();
    assert!(
        !text.contains(&control) && !text.contains(&view),
        "a token left the server"
    );

    let auth = format!("Bearer {view}");
    let refused = request(port, "GET", "/api/devices", &[("Authorization", &auth)], "").await;
    assert_eq!(refused.status, 403);
    assert_eq!(request(port, "GET", "/api/devices", &[], "").await.status, 401);
}

#[tokio::test]
async fn signing_everyone_out_ends_every_device_and_void_links() {
    let (server, ..) = server().await;
    let port = server.port();
    let control = pair(&server, Access::Control).await;
    let other = pair(&server, Access::View).await;
    let pending = server.link(Access::Control);
    let auth = format!("Bearer {control}");

    // Like every state-changing request, it needs `X-Azazel`.
    let plain = request(port, "DELETE", "/api/devices", &[("Authorization", &auth)], "").await;
    assert_eq!(plain.status, 403);
    let view = format!("Bearer {other}");
    let view_try = request(
        port,
        "DELETE",
        "/api/devices",
        &[("Authorization", &view), ("X-Azazel", "1")],
        "",
    )
    .await;
    assert_eq!(view_try.status, 403);
    assert_eq!(
        request(port, "GET", "/api/me", &[("Authorization", &view)], "")
            .await
            .status,
        200
    );

    let done = request(
        port,
        "DELETE",
        "/api/devices",
        &[("Authorization", &auth), ("X-Azazel", "1")],
        "",
    )
    .await;
    assert_eq!(done.status, 204);
    assert!(done.headers["set-cookie"].contains("Max-Age=0"));
    for token in [&control, &other] {
        let auth = format!("Bearer {token}");
        assert_eq!(
            request(port, "GET", "/api/me", &[("Authorization", &auth)], "")
                .await
                .status,
            401
        );
    }
    let body = serde_json::json!({ "secret": secret(&pending.url) }).to_string();
    let again = request(port, "POST", "/api/pair", &[("X-Azazel", "1")], &body).await;
    assert_eq!(again.status, 401);
}

#[tokio::test]
async fn key_bindings_are_stored_by_a_controller_and_read_by_anyone_signed_in() {
    let (server, ..) = server().await;
    let port = server.port();
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let view = format!("Bearer {}", pair(&server, Access::View).await);
    let put = |auth: String, body: &'static str| async move {
        request(
            port,
            "PUT",
            "/api/keys",
            &[("Authorization", &auth), ("X-Azazel", "1")],
            body,
        )
        .await
    };
    let get = |auth: String| async move {
        request(port, "GET", "/api/keys", &[("Authorization", &auth)], "").await
    };
    assert_eq!(get(view.clone()).await.json()["keys"], serde_json::json!({}));
    let denied = put(view.clone(), r#"{"keys":{"new-chat":"mod+j"}}"#).await;
    assert_eq!(denied.status, 403);
    assert!(denied.json()["error"].as_str().unwrap().contains("key bindings"));
    let stored = put(control.clone(), r#"{"keys":{"new-chat":"mod+j","stop":""}}"#).await;
    assert_eq!(stored.status, 200);
    assert_eq!(get(view.clone()).await.json()["keys"]["new-chat"], "mod+j");
    // One entry at a time: null puts back the default and leaves the others.
    let reset = put(control.clone(), r#"{"keys":{"new-chat":null}}"#).await;
    assert_eq!(reset.json()["keys"], serde_json::json!({ "stop": "" }));
    // Only what the page can record, and only so many at once.
    for bad in [
        r#"{"keys":{"sidebar":"a"}}"#,
        r#"{"keys":{"sidebar":"mod++"}}"#,
        r#"{"keys":{"Side bar":"mod+j"}}"#,
    ] {
        assert_eq!(put(control.clone(), bad).await.status, 400, "{bad}");
    }
    assert_eq!(put(control.clone(), "nope").await.status, 400);
    let bare = request(port, "PUT", "/api/keys", &[("Authorization", &control)], "{}").await;
    assert_eq!(bare.status, 403);
}

#[tokio::test]
async fn transcription_is_for_control_links_where_it_is_set_up_and_capped() {
    let (server, fake, _) = server().await;
    let port = server.port();
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let view = format!("Bearer {}", pair(&server, Access::View).await);
    let x = ("X-Azazel", "1");
    let path = "/api/transcribe";
    let me = request(port, "GET", "/api/me", &[("Authorization", &control)], "").await;
    assert_eq!(me.json()["transcribe"], false);
    let none = request(port, "POST", path, &[x, ("Authorization", &control)], "RIFF").await;
    assert_eq!(none.status, 501);
    *fake.heard.lock().unwrap() = Some("hello".into());
    let me = request(port, "GET", "/api/me", &[("Authorization", &control)], "").await;
    assert_eq!(me.json()["transcribe"], true);
    let seen = request(port, "GET", "/api/me", &[("Authorization", &view)], "").await;
    assert_eq!(seen.json()["transcribe"], false);
    let refused = request(port, "POST", path, &[x, ("Authorization", &view)], "RIFF").await;
    assert_eq!(refused.status, 403);
    let no_header = request(port, "POST", path, &[("Authorization", &control)], "RIFF").await;
    assert_eq!(no_header.status, 403);
    let ok = request(port, "POST", path, &[x, ("Authorization", &control)], "RIFF").await;
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert_eq!(ok.json()["text"], "hello (4 bytes)");
    // The length alone is refused, before any of the body is sent.
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST {path} HTTP/1.1
Host: 127.0.0.1:{port}
Connection: close
X-Azazel: 1
Authorization: {control}
Content-Length: {}

",
        10 * 1024 * 1024 + 1
    );
    tokio::io::AsyncWriteExt::write_all(&mut stream, head.as_bytes())
        .await
        .unwrap();
    let mut raw = vec![0u8; 12];
    tokio::io::AsyncReadExt::read_exact(&mut stream, &mut raw)
        .await
        .unwrap();
    assert_eq!(&raw, b"HTTP/1.1 413");
    let anon = request(port, "POST", path, &[x], "RIFF").await;
    assert_eq!(anon.status, 401);
    let foreign = request(
        port,
        "POST",
        path,
        &[x, ("Origin", "https://evil.example"), ("Authorization", &control)],
        "RIFF",
    )
    .await;
    assert_eq!(foreign.status, 403);
    // No Content-Length: the body is cut off at the cap.
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST {path} HTTP/1.1
Host: 127.0.0.1:{port}
Connection: close
X-Azazel: 1
Authorization: {control}
Transfer-Encoding: chunked

"
    );
    let (mut rd, mut wr) = stream.into_split();
    let reader = tokio::spawn(async move {
        let mut raw = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut rd, &mut raw).await;
        raw
    });
    tokio::io::AsyncWriteExt::write_all(&mut wr, head.as_bytes())
        .await
        .unwrap();
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..11 {
        let mut part = format!(
            "{:x}
",
            chunk.len()
        )
        .into_bytes();
        part.extend_from_slice(&chunk);
        part.extend_from_slice(
            b"
",
        );
        if tokio::io::AsyncWriteExt::write_all(&mut wr, &part).await.is_err() {
            break;
        }
    }
    let raw = reader.await.unwrap();
    // A reset may drop the 413 on Windows: the answer is 413 or nothing, never a success.
    assert!(!String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 200"));
}

#[tokio::test]
async fn uploads_are_for_control_links_saved_under_a_clean_name_and_capped() {
    let (server, fake, _) = server().await;
    let port = server.port();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".azazel")).unwrap();
    *fake.cwd.lock().unwrap() = dir.path().to_string_lossy().into_owned();
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let view = format!("Bearer {}", pair(&server, Access::View).await);
    let path = "/api/uploads?session=s1&name=..%2F..%2Fa%20b.txt";
    let x = ("X-Azazel", "1");
    let refused = request(port, "POST", path, &[x, ("Authorization", &view)], "hi").await;
    assert_eq!(refused.status, 403);
    let no_header = request(port, "POST", path, &[("Authorization", &control)], "hi").await;
    assert_eq!(no_header.status, 403);
    let ok = request(port, "POST", path, &[x, ("Authorization", &control)], "one").await;
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert_eq!(ok.json()["path"], ".azazel/uploads/a b.txt");
    let again = request(port, "POST", path, &[x, ("Authorization", &control)], "two").await;
    assert_eq!(again.json()["name"], "a b (2).txt");
    let saved = dir.path().join(".azazel/uploads");
    assert_eq!(std::fs::read(saved.join("a b.txt")).unwrap(), b"one");
    let gone = request(
        port,
        "POST",
        "/api/uploads?session=nope&name=a",
        &[x, ("Authorization", &control)],
        "x",
    )
    .await;
    assert_eq!(gone.status, 404);
    // A declared size over the cap is refused before any of the body is read.
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST {path} HTTP/1.1
Host: 127.0.0.1:{port}
Connection: close
X-Azazel: 1
Authorization: {control}
Content-Length: 30000000

"
    );
    tokio::io::AsyncWriteExt::write_all(&mut stream, head.as_bytes())
        .await
        .unwrap();
    let mut raw = Vec::new();
    let _ = tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut raw).await;
    assert!(
        String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 413"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    // Two uploads and the folder's own .gitignore.
    assert_eq!(std::fs::read_dir(&saved).unwrap().count(), 3);
}

#[tokio::test]
async fn a_chunked_upload_over_the_cap_is_refused_and_leaves_no_file() {
    let (server, fake, _) = server().await;
    let port = server.port();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".azazel")).unwrap();
    *fake.cwd.lock().unwrap() = dir.path().to_string_lossy().into_owned();
    let control = format!("Bearer {}", pair(&server, Access::Control).await);
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST /api/uploads?session=s1&name=big.bin HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-Azazel: 1\r\nAuthorization: {control}\r\nTransfer-Encoding: chunked\r\n\r\n"
    );
    let (mut rd, mut wr) = stream.into_split();
    let reader = tokio::spawn(async move {
        let mut raw = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut rd, &mut raw).await;
        raw
    });
    tokio::io::AsyncWriteExt::write_all(&mut wr, head.as_bytes())
        .await
        .unwrap();
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..26 {
        let mut part = format!("{:x}\r\n", chunk.len()).into_bytes();
        part.extend_from_slice(&chunk);
        part.extend_from_slice(b"\r\n");
        if tokio::io::AsyncWriteExt::write_all(&mut wr, &part).await.is_err() {
            break;
        }
    }
    let raw = reader.await.unwrap();
    // The server closes with the rest of the body unread, which a TCP stack on Windows may
    // answer with a reset that drops the 413: the answer is 413 or nothing, never a success.
    let text = String::from_utf8_lossy(&raw);
    assert!(text.is_empty() || text.starts_with("HTTP/1.1 413"), "{text}");
    let saved = dir.path().join(".azazel/uploads");
    assert!(!saved.join("big.bin").exists());
}

#[tokio::test]
async fn a_device_has_one_push_subscription_that_leaves_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, _received) = Fake::new();
    let mut opts = options();
    opts.push_dir = Some(dir.path().to_path_buf());
    let server = azazel_remote::Server::start(opts, fake).await.unwrap();
    let port = server.port();
    let token = pair(&server, Access::Control).await;
    let bearer = format!("Bearer {token}");
    let auth = &[("Authorization", bearer.as_str()), ("X-Azazel", "1")];
    let endpoint = r#"{"endpoint":"https://fcm.googleapis.com/abc"}"#;
    let view = format!("Bearer {}", pair(&server, Access::View).await);
    let as_view = &[("Authorization", view.as_str()), ("X-Azazel", "1")];
    assert_eq!(
        request(port, "POST", "/api/push", as_view, endpoint).await.status,
        403
    );

    // Nobody signed in gets nothing; a cookie without an origin is refused; no header is refused.
    assert_eq!(request(port, "GET", "/api/push", &[], "").await.status, 401);
    assert_eq!(
        request(port, "POST", "/api/push", &[("X-Azazel", "1")], endpoint)
            .await
            .status,
        401
    );
    assert_eq!(
        request(
            port,
            "POST",
            "/api/push",
            &[("Authorization", bearer.as_str())],
            endpoint
        )
        .await
        .status,
        403
    );
    let state = request(port, "GET", "/api/push", auth, "").await.json();
    assert_eq!(state["subscribed"], false);
    assert_eq!(state["key"].as_str().unwrap().len(), 87);
    assert!(dir.path().join("web-push-key").exists());

    // An address that is not a public https host is refused; the sent address is never echoed.
    let bad = r#"{"endpoint":"https://127.0.0.1/x"}"#;
    assert_eq!(request(port, "POST", "/api/push", auth, bad).await.status, 400);
    assert_eq!(
        request(port, "POST", "/api/push", auth, endpoint).await.status,
        204
    );
    assert_eq!(
        request(port, "POST", "/api/push", auth, endpoint).await.status,
        204
    );
    assert_eq!(server.push_subscriptions(), 1);
    let state = request(port, "GET", "/api/push", auth, "").await.json();
    assert_eq!(state["subscribed"], true);
    assert!(!state.to_string().contains("googleapis"));

    assert_eq!(request(port, "DELETE", "/api/push", auth, "").await.status, 204);
    assert_eq!(server.push_subscriptions(), 0);
    request(port, "POST", "/api/push", auth, endpoint).await;
    assert_eq!(request(port, "POST", "/api/logout", auth, "").await.status, 204);
    assert_eq!(server.push_subscriptions(), 0);
}
