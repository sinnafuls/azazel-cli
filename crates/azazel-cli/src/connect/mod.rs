//! `azazel connect`: this PC dials a hosted azazel, and the server's sessions run their file and
//! command tools here, inside the folders `[connect] folders` names and at the level
//! `[connect] allow` grants. Only tool calls travel; models and credentials stay on the server.

pub mod proxy;
mod tools;

/// The variable through which the serve process gives a session it starts its secret for the hub.
pub(crate) const SECRET_ENV: &str = azazel_core::process::MACHINE_SECRET_ENV;

/// Where the sessions on machine `id` reach the serve process.
pub(crate) fn hub_socket(home: &std::path::Path, id: &str) -> std::io::Result<String> {
    crate::detach::socket::name_for(home, &format!("m-{id}"))
}

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use azazel_core::Paths;
use azazel_core::config::Config;
use azazel_protocol::machine::{MACHINE_WIRE, ToConnector, ToServer};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::cli::ConnectArgs;
use crate::print::{EXIT_FAILED, EXIT_OK};

/// What pairing leaves on this PC: the server and the token it gave. The token is shown by the
/// server once and kept there only as a hash.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stored {
    url: String,
    token: String,
    machine_id: String,
    name: String,
}

fn stored_path(paths: &Paths) -> PathBuf {
    paths.home.join("connect.json")
}

fn load(paths: &Paths) -> Option<Stored> {
    serde_json::from_slice(&std::fs::read(stored_path(paths)).ok()?).ok()
}

fn save(paths: &Paths, stored: &Stored) -> std::io::Result<()> {
    let file = stored_path(paths);
    let text = serde_json::to_vec_pretty(stored).map_err(std::io::Error::other)?;
    azazel_tools::util::write_atomic_private(&file, &text)
}

/// The server's address as an `http(s)` base URL. Plain `http`/`ws` is only for this machine.
fn base_url(given: &str) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(given.trim()).map_err(|e| format!("`{given}` is not a URL: {e}"))?;
    let secure = match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => false,
        other => {
            return Err(format!(
                "the server address must start with https:// (not {other}://)"
            ));
        }
    };
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let loopback = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !secure && !loopback {
        return Err("the server address must be https:// (http:// is only for this machine)".to_string());
    }
    let scheme = if secure { "https" } else { "http" };
    url.set_scheme(scheme)
        .map_err(|()| "bad server address".to_string())?;
    url.set_path("");
    url.set_query(None);
    Ok(url)
}

fn socket_url(base: &reqwest::Url) -> String {
    let mut url = base.clone();
    let _ = url.set_scheme(if base.scheme() == "https" { "wss" } else { "ws" });
    url.set_path("/api/machines/ws");
    url.to_string()
}

fn host_name() -> String {
    ["COMPUTERNAME", "HOSTNAME", "HOST"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "pc".to_string())
}

#[derive(serde::Deserialize)]
struct Paired {
    id: String,
    token: String,
    name: String,
}

async fn pair(base: &reqwest::Url, code: &str, name: &str) -> Result<Paired, String> {
    // No redirects: the code and the token must not follow a redirect to another host.
    let client = azazel_ai::tls::client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .post(format!("{}api/machines/pair", base))
        .header("x-azazel", "1")
        .json(&serde_json::json!({ "code": code, "name": name, "os": std::env::consts::OS }))
        .send()
        .await
        .map_err(|e| format!("cannot reach the server: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        let why = response.text().await.unwrap_or_default();
        return Err(format!("the server refused the code ({status}): {}", why.trim()));
    }
    response
        .json::<Paired>()
        .await
        .map_err(|e| format!("unexpected answer from the server: {e}"))
}

pub async fn run(paths: &Paths, config: &Config, args: &ConnectArgs) -> u8 {
    azazel_ai::tls::install();
    let name = args
        .name
        .clone()
        .or_else(|| Some(config.connect.name.clone()).filter(|n| !n.trim().is_empty()))
        .unwrap_or_else(host_name);
    let folders = tools::folders_of(&config.connect.folders);
    if folders.is_empty() {
        eprintln!(
            "azazel: no folder is shared. Set `[connect] folders = [\"~/projects\"]` in {}",
            paths.home.join("config.toml").display()
        );
        return EXIT_FAILED;
    }
    let stored = load(paths);
    let given = args
        .url
        .clone()
        .or_else(|| stored.as_ref().map(|s| s.url.clone()));
    let Some(given) = given else {
        eprintln!("azazel: give the server's address: azazel connect https://<server> --code <code>");
        return EXIT_FAILED;
    };
    let base = match base_url(&given) {
        Ok(base) => base,
        Err(why) => {
            eprintln!("azazel: {why}");
            return EXIT_FAILED;
        }
    };
    let stored = match &args.code {
        Some(code) => match pair(&base, code.trim(), &name).await {
            Ok(paired) => {
                let stored = Stored {
                    url: base.to_string(),
                    token: paired.token,
                    machine_id: paired.id,
                    name: paired.name,
                };
                if let Err(e) = save(paths, &stored) {
                    eprintln!(
                        "azazel: cannot keep the pairing in {}: {e}",
                        stored_path(paths).display()
                    );
                    return EXIT_FAILED;
                }
                println!("paired as {}", stored.name);
                stored
            }
            Err(why) => {
                eprintln!("azazel: {why}");
                return EXIT_FAILED;
            }
        },
        None => match stored {
            Some(stored)
                if base.as_str()
                    == reqwest::Url::parse(&stored.url)
                        .map(|u| u.to_string())
                        .unwrap_or_default() =>
            {
                stored
            }
            _ => {
                eprintln!(
                    "azazel: this PC is not paired with {base}: add --code <code> from the server's Machines page"
                );
                return EXIT_FAILED;
            }
        },
    };
    let allow = args.allow.unwrap_or(config.connect.allow);
    let level = allow;
    let allow = tools::allow_of(level);
    let state = Arc::new(tools::State::new(paths, config, folders.clone(), allow));
    println!(
        "{} shares {} with {base} (allow = {})",
        stored.name,
        folders
            .iter()
            .map(|f| f.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        level.as_str()
    );
    let mut wait = Duration::from_secs(1);
    // One listener for the whole loop: Ctrl+C counts while connected and while waiting.
    let interrupted = tokio::signal::ctrl_c();
    tokio::pin!(interrupted);
    loop {
        let started = std::time::Instant::now();
        let outcome = tokio::select! {
            outcome = connection(&base, &stored, &state, SILENCE) => outcome,
            _ = &mut interrupted => {
                state.stop_all();
                println!("disconnected");
                return EXIT_OK;
            }
        };
        state.stop_all();
        match outcome {
            Ended::Revoked => {
                let _ = std::fs::remove_file(stored_path(paths));
                eprintln!(
                    "azazel: the server removed this machine; run `azazel connect <url> --code <code>` to pair again"
                );
                return EXIT_OK;
            }
            Ended::Unknown => {
                let _ = std::fs::remove_file(stored_path(paths));
                eprintln!(
                    "azazel: the server does not know this machine any more; pair it again with a new code"
                );
                return EXIT_FAILED;
            }
            Ended::Dropped(why) => eprintln!("azazel: disconnected: {why}; trying again"),
        }
        if started.elapsed() > Duration::from_secs(60) {
            wait = Duration::from_secs(1);
        }
        // Jitter, so that machines a restarted server dropped do not all come back in one second.
        let jitter = Duration::from_millis(rand::random::<u64>() % 1000);
        tokio::select! {
            _ = tokio::time::sleep(wait + jitter) => {}
            _ = &mut interrupted => {
                println!("disconnected");
                return EXIT_OK;
            }
        }
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}

/// The server pings a machine every 25 s. A link that has brought nothing for this long, or does
/// not take what is sent for this long, is dead without having said so.
const SILENCE: Duration = Duration::from_secs(90);

/// What the server says with its 401 to a token it does not know. The pairing is deleted for
/// this answer only: a proxy or a login wall in front of the server answers 401 too.
const NOT_PAIRED: &str = "that machine is not paired, or was revoked";

enum Ended {
    Revoked,
    Unknown,
    Dropped(String),
}

async fn connection(
    base: &reqwest::Url,
    stored: &Stored,
    state: &Arc<tools::State>,
    silence: Duration,
) -> Ended {
    let mut request = match socket_url(base).into_client_request() {
        Ok(request) => request,
        Err(e) => return Ended::Dropped(e.to_string()),
    };
    match format!("Bearer {}", stored.token).parse() {
        Ok(value) => {
            request.headers_mut().insert("authorization", value);
        }
        Err(_) => return Ended::Unknown,
    }
    let dialled = tokio::time::timeout(silence, tokio_tungstenite::connect_async(request)).await;
    let socket = match dialled {
        Err(_) => return Ended::Dropped("the server did not answer".to_string()),
        Ok(Ok((socket, _))) => socket,
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response))) if response.status() == 401 => {
            let body = response.body().as_deref().unwrap_or_default();
            let ours = serde_json::from_slice::<serde_json::Value>(body)
                .is_ok_and(|body| body["error"] == NOT_PAIRED);
            return match ours {
                true => Ended::Unknown,
                false => Ended::Dropped(
                    "401 from something that is not azazel (if this PC was removed there, pair it again with --code)"
                        .to_string(),
                ),
            };
        }
        Ok(Err(e)) => return Ended::Dropped(e.to_string()),
    };
    let (mut sink, mut stream) = socket.split();
    let (out, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<ToServer>();
    let (pty_out, mut pty_queue) = tokio::sync::mpsc::channel::<ToServer>(32);
    state.set_pty_sink(pty_out);
    let hello = state.hello(&stored.name).await;
    if out.send(hello).is_err() {
        return Ended::Dropped("closed".to_string());
    }
    let silent = tokio::time::sleep(silence);
    tokio::pin!(silent);
    loop {
        let next = tokio::select! {
            _ = &mut silent => return Ended::Dropped("nothing heard from the server".to_string()),
            message = outgoing.recv() => {
                let Some(message) = message else { return Ended::Dropped("closed".to_string()) };
                Some(message)
            }
            message = pty_queue.recv() => message,
            message = stream.next() => {
                silent.as_mut().reset(tokio::time::Instant::now() + silence);
                match message {
                    Some(Ok(Message::Text(text))) => match serde_json::from_str::<ToConnector>(text.as_str()) {
                        Ok(ToConnector::Revoked { .. }) => return Ended::Revoked,
                        Ok(ToConnector::Welcome { .. }) => println!("connected"),
                        Ok(ToConnector::Ping { .. }) => {
                            let _ = out.send(ToServer::Pong { v: MACHINE_WIRE });
                        }
                        Ok(other) => state.handle(other, &out),
                        Err(_) => {}
                    },
                    Some(Ok(Message::Close(_))) | None => {
                        return Ended::Dropped("the server closed the connection".to_string());
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Ended::Dropped(e.to_string()),
                }
                None
            }
        };
        let Some(text) = next.and_then(|message| serde_json::to_string(&message).ok()) else {
            continue;
        };
        match tokio::time::timeout(silence, sink.send(Message::text(text))).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Ended::Dropped(e.to_string()),
            Err(_) => return Ended::Dropped("the server takes nothing".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn dial(port: u16) -> Ended {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::discover(dir.path(), Some(&dir.path().join("home").to_string_lossy()));
        let config = Config::default();
        let allow = tools::allow_of(config.connect.allow);
        let shared = vec![dir.path().to_path_buf()];
        let state = Arc::new(tools::State::new(&paths, &config, shared, allow));
        let base = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let stored = Stored {
            url: base.to_string(),
            token: "t".into(),
            machine_id: "m".into(),
            name: "pc".into(),
        };
        azazel_ai::tls::install();
        let ended = connection(&base, &stored, &state, Duration::from_secs(2));
        tokio::time::timeout(Duration::from_secs(30), ended)
            .await
            .expect("the connection never ended")
    }

    #[tokio::test]
    async fn a_link_that_goes_silent_is_dropped() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _held = tokio_tungstenite::accept_async(stream).await.unwrap();
            std::future::pending::<()>().await;
        });
        assert!(matches!(dial(port).await, Ended::Dropped(why) if why.contains("nothing heard")));
        server.abort();
    }

    #[tokio::test]
    async fn only_azazels_own_401_counts_as_a_lost_pairing() {
        use std::io::{Read, Write};
        for (body, ours) in [
            (format!(r#"{{"error":"{NOT_PAIRED}"}}"#), true),
            ("<html>Sign in first</html>".to_string(), false),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let answer = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(answer.as_bytes());
            });
            assert_eq!(matches!(dial(port).await, Ended::Unknown), ours);
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn pairing_does_not_follow_a_redirect() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:1/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        let base = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let Err(err) = pair(&base, "CODE", "pc").await else {
            panic!("a redirect was accepted")
        };
        assert!(err.contains("307"), "{err}");
        server.join().unwrap();
    }
}
