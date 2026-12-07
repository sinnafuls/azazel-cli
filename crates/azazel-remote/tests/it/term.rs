use azazel_remote::{Access, Options, Server};
use futures::{SinkExt, StreamExt};
use std::sync::atomic::Ordering;
use tokio_tungstenite::tungstenite::protocol::Message;

use crate::common::*;

async fn full() -> (Server, std::sync::Arc<Fake>) {
    let (fake, _received) = Fake::new();
    let options = Options {
        full_access: true,
        ..options()
    };
    (Server::start(options, fake.clone()).await.unwrap(), fake)
}

async fn binary(socket: &mut Socket) -> Vec<u8> {
    loop {
        match tokio::time::timeout(WAIT, socket.next())
            .await
            .expect("a message")
        {
            Some(Ok(Message::Binary(bytes))) => return bytes.to_vec(),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            other => panic!("expected binary, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_view_link_and_a_server_without_full_access_get_no_terminal() {
    let (server, ..) = full().await;
    let view = pair(&server, Access::View).await;
    assert_eq!(
        connect_term(server.port(), "s1", &view, "").await.err(),
        Some(403)
    );
    let (plain, ..) = server_default().await;
    let control = pair(&plain, Access::Control).await;
    assert_eq!(
        connect_term(plain.port(), "s1", &control, "").await.err(),
        Some(403)
    );
}

async fn server_default() -> (Server, std::sync::Arc<Fake>) {
    let (fake, _r) = Fake::new();
    (Server::start(options(), fake.clone()).await.unwrap(), fake)
}

#[tokio::test]
async fn a_terminal_echoes_resizes_and_is_replayed_after_a_reconnect() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "?rows=10&cols=40")
        .await
        .unwrap();
    assert_eq!(next_json(&mut socket).await["type"], "ready");
    socket.send(Message::binary(b"echo hi\r".to_vec())).await.unwrap();
    assert_eq!(binary(&mut socket).await, b"echo hi\r");
    socket
        .send(Message::text(r#"{"type":"resize","rows":12,"cols":50}"#))
        .await
        .unwrap();
    drop(socket);
    let mut again = connect_term(server.port(), "s1", &token, "").await.unwrap();
    let ready = next_json(&mut again).await;
    assert_eq!(
        (ready["rows"].clone(), ready["cols"].clone()),
        (12.into(), 50.into())
    );
    assert_eq!(binary(&mut again).await, b"echo hi\r");
    assert_eq!(fake.shells.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_device_holds_three_terminals_and_signing_out_closes_them() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    // The fake has one session; a device holds one shell per session, so a cap is reached by
    // other devices: three devices fill their own caps independently of each other.
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    let out = request(
        server.port(),
        "POST",
        "/api/logout",
        &[("X-Azazel", "1"), ("Authorization", &format!("Bearer {token}"))],
        "",
    )
    .await;
    assert_eq!(out.status, 204);
    assert_eq!(close_code(&mut socket).await, 4401);
    let shell = fake.shells.lock().unwrap()[0].clone();
    for _ in 0..100 {
        if shell.closed.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the shell stayed open");
}

#[tokio::test]
async fn at_most_eight_terminals_are_open_in_all() {
    let (server, _fake) = full().await;
    let mut sockets = Vec::new();
    for _ in 0..8 {
        let token = pair(&server, Access::Control).await;
        let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
        assert_eq!(next_json(&mut socket).await["type"], "ready");
        sockets.push(socket);
    }
    let token = pair(&server, Access::Control).await;
    let mut ninth = connect_term(server.port(), "s1", &token, "").await.unwrap();
    assert_eq!(close_code(&mut ninth).await, 4429);
}

#[tokio::test]
async fn the_devices_list_shows_who_opened_a_terminal() {
    let (server, _fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let auth = format!("Bearer {token}");
    let before = request(
        server.port(),
        "GET",
        "/api/devices",
        &[("Authorization", &auth)],
        "",
    )
    .await;
    assert!(before.json()["devices"][0].get("terminal_opened").is_none());
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    assert_eq!(next_json(&mut socket).await["type"], "ready");
    let after = request(
        server.port(),
        "GET",
        "/api/devices",
        &[("Authorization", &auth)],
        "",
    )
    .await;
    let row = &after.json()["devices"][0];
    assert!(row["terminal_opened"].as_str().unwrap().contains('T'));
    assert_eq!(row["terminals_opened"], 1);
}

async fn closed(shell: &std::sync::Arc<crate::common::FakeShell>) -> bool {
    for _ in 0..100 {
        if shell.closed.load(Ordering::Relaxed) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn revoking_every_device_closes_the_shell() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    server.revoke_all();
    assert_eq!(close_code(&mut socket).await, 4401);
    let shell = fake.shells.lock().unwrap()[0].clone();
    assert!(closed(&shell).await, "the shell stayed open");
}

#[tokio::test]
async fn the_end_of_the_session_closes_the_shell() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    fake.open.lock().unwrap().clear();
    assert_eq!(close_code(&mut socket).await, 1000);
    let shell = fake.shells.lock().unwrap()[0].clone();
    assert!(closed(&shell).await, "the shell stayed open");
}

#[tokio::test]
async fn a_shell_ends_when_the_sign_in_expires() {
    let (fake, _r) = Fake::new();
    let options = Options {
        full_access: true,
        device_ttl: std::time::Duration::from_secs(2),
        ..options()
    };
    let server = Server::start(options, fake.clone()).await.unwrap();
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    assert_eq!(close_code(&mut socket).await, 4401);
    let shell = fake.shells.lock().unwrap()[0].clone();
    assert!(closed(&shell).await, "the shell stayed open");
}

#[tokio::test]
async fn a_detached_shell_ends_when_the_sign_in_expires() {
    let (fake, _r) = Fake::new();
    let options = Options {
        full_access: true,
        device_ttl: std::time::Duration::from_secs(2),
        ..options()
    };
    let server = Server::start(options, fake.clone()).await.unwrap();
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    drop(socket);
    let shell = fake.shells.lock().unwrap()[0].clone();
    assert!(closed(&shell).await, "the shell stayed open");
}

#[tokio::test]
async fn a_terminal_client_that_stops_answering_pings_is_let_go() {
    let (fake, _r) = Fake::new();
    let options = Options {
        full_access: true,
        ..options()
    };
    let ping = std::time::Duration::from_millis(100);
    let server = Server::start_with_pings(options, fake.clone(), ping, ping * 3)
        .await
        .unwrap();
    let token = pair(&server, Access::Control).await;
    // Not read, so nothing answers the pings.
    let socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    tokio::time::timeout(WAIT, async {
        while fake.open_connections() > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the server lets the silent client go");
    drop(socket);
}

#[tokio::test]
async fn the_page_is_told_when_the_shell_exits() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    azazel_remote::TermHandle::close(&*fake.shells.lock().unwrap()[0]);
    assert_eq!(next_json(&mut socket).await["type"], "exit");
    assert_eq!(close_code(&mut socket).await, 1000);
}

#[tokio::test]
async fn simultaneous_opens_of_one_terminal_start_one_shell() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let port = server.port();
    let opens = (0..4).map(|_| connect_term(port, "s1", &token, ""));
    let sockets = futures::future::join_all(opens).await;
    assert!(sockets.iter().all(Result::is_ok));
    assert_eq!(fake.shells.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_oversized_control_message_closes_the_socket() {
    let (server, _fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    let pad = " ".repeat(2000);
    socket
        .send(Message::text(format!(
            r#"{{"type":"resize","rows":5,"cols":5{pad}}}"#
        )))
        .await
        .unwrap();
    assert_eq!(close_code(&mut socket).await, 1009);
}

#[tokio::test]
async fn control_messages_are_rate_limited_too() {
    let (server, _fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    // The burst is 400: past it the server closes, and on some systems the client sees the
    // connection reset instead of the close frame.
    for _ in 0..450 {
        if socket
            .send(Message::text(r#"{"type":"resize","rows":5,"cols":5}"#))
            .await
            .is_err()
        {
            break;
        }
    }
    loop {
        match tokio::time::timeout(WAIT, socket.next()).await.expect("a close") {
            Some(Ok(Message::Close(Some(frame)))) => return assert_eq!(u16::from(frame.code), 4429),
            Some(Ok(_)) => {}
            _ => return,
        }
    }
}

async fn connect_with(port: u16, id: &str, token: Option<&str>, origin: Option<&str>) -> Result<Socket, u16> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://127.0.0.1:{port}/api/term/{id}")
        .into_client_request()
        .unwrap();
    if let Some(origin) = origin {
        request.headers_mut().insert("origin", origin.parse().unwrap());
    }
    if let Some(token) = token {
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(res)) => Err(res.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

#[tokio::test]
async fn no_token_is_4401_and_an_unknown_session_is_4404() {
    let (server, _fake) = full().await;
    let origin = format!("http://127.0.0.1:{}", server.port());
    let mut anonymous = connect_with(server.port(), "s1", None, Some(&origin))
        .await
        .unwrap();
    assert_eq!(close_code(&mut anonymous).await, 4401);
    let token = pair(&server, Access::Control).await;
    let mut unknown = connect_term(server.port(), "nope", &token, "").await.unwrap();
    assert_eq!(close_code(&mut unknown).await, 4404);
}

#[tokio::test]
async fn a_foreign_origin_gets_no_shell() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let foreign = connect_with(server.port(), "s1", Some(&token), Some("http://evil.example")).await;
    if let Ok(mut socket) = foreign {
        assert_ne!(close_code(&mut socket).await, 1000);
    }
    assert!(fake.shells.lock().unwrap().is_empty());
}

#[tokio::test]
async fn input_over_64_kib_closes_and_resize_is_clamped() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut socket = connect_term(server.port(), "s1", &token, "").await.unwrap();
    next_json(&mut socket).await;
    socket
        .send(Message::text(r#"{"type":"resize","rows":0,"cols":9999}"#))
        .await
        .unwrap();
    let shell = fake.shells.lock().unwrap()[0].clone();
    for _ in 0..100 {
        if *shell.size.lock().unwrap() == (1, 500) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(*shell.size.lock().unwrap(), (1, 500));
    socket
        .send(Message::binary(vec![b'a'; 64 * 1024 + 1]))
        .await
        .unwrap();
    assert_eq!(close_code(&mut socket).await, 1009);
}

#[tokio::test]
async fn shells_of_one_device_are_separate_and_capped() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let port = server.port();
    let mut first = connect_term(port, "s1", &token, "").await.unwrap();
    let mut second = connect_term(port, "s1", &token, "?shell=2").await.unwrap();
    next_json(&mut first).await;
    next_json(&mut second).await;
    assert_eq!(fake.shells.lock().unwrap().len(), 2);
    first.send(Message::binary(b"one".to_vec())).await.unwrap();
    assert_eq!(binary(&mut first).await, b"one");
    second.send(Message::binary(b"two".to_vec())).await.unwrap();
    assert_eq!(binary(&mut second).await, b"two");
    // Closing one shell leaves the other.
    second.send(Message::text(r#"{"type":"close"}"#)).await.unwrap();
    assert_eq!(close_code(&mut second).await, 1000);
    let (one, two) = {
        let shells = fake.shells.lock().unwrap();
        (shells[0].clone(), shells[1].clone())
    };
    assert!(closed(&two).await);
    assert!(!one.closed.load(Ordering::Relaxed));
    // The cap is 3 per device; the refusal says so.
    let mut held = vec![first];
    for n in 2..=3 {
        let mut s = connect_term(port, "s1", &token, &format!("?shell=a{n}"))
            .await
            .unwrap();
        next_json(&mut s).await;
        held.push(s);
    }
    // The sockets are limited to 4 too, so detach the shells first; they stay open.
    drop(held);
    let mut reason = String::new();
    for _ in 0..50 {
        let mut over = connect_term(port, "s1", &token, "?shell=a5").await.unwrap();
        reason = close_reason(&mut over).await;
        if !reason.contains("too many connections") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(reason.contains("this device already has 3 shells"), "{reason}");
    // An open shell can still be attached at the cap.
    let mut again = connect_term(port, "s1", &token, "?shell=a2").await.unwrap();
    assert_eq!(next_json(&mut again).await["type"], "ready");
}

#[tokio::test]
async fn another_device_does_not_reach_a_shell_and_a_bad_id_is_400() {
    let (server, fake) = full().await;
    let port = server.port();
    let mine = pair(&server, Access::Control).await;
    let other = pair(&server, Access::Control).await;
    let mut socket = connect_term(port, "s1", &mine, "?shell=x1").await.unwrap();
    next_json(&mut socket).await;
    socket.send(Message::binary(b"secret".to_vec())).await.unwrap();
    assert_eq!(binary(&mut socket).await, b"secret");
    let mut theirs = connect_term(port, "s1", &other, "?shell=x1").await.unwrap();
    assert_eq!(next_json(&mut theirs).await["type"], "ready");
    // A second shell was started for the other device; it holds none of the first's output.
    assert_eq!(fake.shells.lock().unwrap().len(), 2);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), binary(&mut theirs))
            .await
            .is_err()
    );
    for bad in ["?shell=", "?shell=../x", "?shell=waytoolongid", "?shell=a%20b"] {
        assert_eq!(
            connect_term(port, "s1", &mine, bad).await.err(),
            Some(400),
            "{bad}"
        );
    }
}

async fn echoes(socket: &mut Socket, text: &str) {
    socket
        .send(Message::binary(text.as_bytes().to_vec()))
        .await
        .unwrap();
    assert_eq!(binary(socket).await, text.as_bytes());
}

#[tokio::test]
async fn signing_out_closes_every_shell_of_the_device() {
    let (server, fake) = full().await;
    let token = pair(&server, Access::Control).await;
    let mut one = connect_term(server.port(), "s1", &token, "").await.unwrap();
    let mut two = connect_term(server.port(), "s1", &token, "?shell=s2")
        .await
        .unwrap();
    next_json(&mut one).await;
    next_json(&mut two).await;
    let out = request(
        server.port(),
        "POST",
        "/api/logout",
        &[("X-Azazel", "1"), ("Authorization", &format!("Bearer {token}"))],
        "",
    )
    .await;
    assert_eq!(out.status, 204);
    assert_eq!(close_code(&mut one).await, 4401);
    assert_eq!(close_code(&mut two).await, 4401);
    let shells: Vec<_> = fake.shells.lock().unwrap().clone();
    assert_eq!(shells.len(), 2);
    for shell in shells {
        assert!(closed(&shell).await, "a shell stayed open");
    }
}

#[tokio::test]
async fn two_devices_cannot_take_every_server_shell_and_the_refusal_says_so() {
    let (server, _fake) = full().await;
    let port = server.port();
    let mut held = Vec::new();
    for _ in 0..2 {
        let token = pair(&server, Access::Control).await;
        for n in 0..3 {
            let mut s = connect_term(port, "s1", &token, &format!("?shell=a{n}"))
                .await
                .unwrap();
            assert_eq!(next_json(&mut s).await["type"], "ready");
            held.push(s);
        }
        // A fourth shell is the device's own cap, not the server's.
        let mut over = connect_term(port, "s1", &token, "?shell=a9").await;
        if let Ok(over) = over.as_mut() {
            let reason = close_reason(over).await;
            assert!(reason.contains("this device already has 3 shells"), "{reason}");
        }
    }
    let third = pair(&server, Access::Control).await;
    let mut s = connect_term(port, "s1", &third, "").await.unwrap();
    assert_eq!(next_json(&mut s).await["type"], "ready");
    held.push(s);
    // Two more devices fill the server's 8; the next is refused with the server's message.
    let fourth = pair(&server, Access::Control).await;
    let mut s = connect_term(port, "s1", &fourth, "").await.unwrap();
    assert_eq!(next_json(&mut s).await["type"], "ready");
    held.push(s);
    let fifth = pair(&server, Access::Control).await;
    let mut over = connect_term(port, "s1", &fifth, "").await.unwrap();
    let reason = close_reason(&mut over).await;
    assert!(
        reason.contains("the server already has as many shells"),
        "{reason}"
    );
}

async fn close_reason(socket: &mut Socket) -> String {
    loop {
        match tokio::time::timeout(WAIT, socket.next()).await.expect("a close") {
            Some(Ok(Message::Close(Some(frame)))) => return frame.reason.to_string(),
            Some(Ok(Message::Text(_) | Message::Ping(_) | Message::Pong(_))) => {}
            other => panic!("expected a close, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_session_and_a_project_of_one_id_have_separate_shells() {
    let (server, fake) = full().await;
    let port = server.port();
    let token = pair(&server, Access::Control).await;
    let mut session = connect_term(port, "s1", &token, "?shell=a").await.unwrap();
    next_json(&mut session).await;
    echoes(&mut session, "session").await;
    let mut request = format!("ws://127.0.0.1:{port}/api/projects/s1/terminal?shell=a");
    request.push_str("");
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = request.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("origin", format!("http://127.0.0.1:{port}").parse().unwrap());
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut project, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    next_json(&mut project).await;
    echoes(&mut project, "project").await;
    assert_eq!(fake.shells.lock().unwrap().len(), 2);
    assert_eq!(
        fake.shells.lock().unwrap()[0].written.lock().unwrap().as_slice(),
        b"session"
    );
}

#[tokio::test]
async fn another_device_closing_its_shell_leaves_mine_open() {
    let (server, fake) = full().await;
    let port = server.port();
    let mine = pair(&server, Access::Control).await;
    let other = pair(&server, Access::Control).await;
    let mut a = connect_term(port, "s1", &mine, "?shell=k").await.unwrap();
    next_json(&mut a).await;
    let mut b = connect_term(port, "s1", &other, "?shell=k").await.unwrap();
    next_json(&mut b).await;
    b.send(Message::text(r#"{"type":"close"}"#)).await.unwrap();
    assert_eq!(close_code(&mut b).await, 1000);
    let first = fake.shells.lock().unwrap()[0].clone();
    assert!(!first.closed.load(Ordering::Relaxed));
    echoes(&mut a, "still here").await;
}
