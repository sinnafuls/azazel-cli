//! The routes: the page, the API, and the upgrade to a WebSocket.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, ETAG,
    HOST, IF_NONE_MATCH, ORIGIN, RETRY_AFTER, SET_COOKIE, UPGRADE, VARY,
};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::account::{AccountError, SignInError};
use crate::assets;
use crate::auth::{Device, PairError};
use crate::server::{Place, Shared, rfc3339};
use crate::{Access, NewSession, StartError, ws};

pub(crate) type Res = Response<Full<Bytes>>;

const BODY_LIMIT: usize = 64 * 1024;
pub(crate) const MESSAGE_LIMIT: usize = 12 * 1024 * 1024;
const CSP: &str = "default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; \
style-src 'self' 'unsafe-inline'; frame-ancestors 'none'";

fn value(text: &str) -> hyper::header::HeaderValue {
    hyper::header::HeaderValue::from_str(text).unwrap_or_else(|_| hyper::header::HeaderValue::from_static(""))
}

pub(crate) async fn handle(
    shared: Arc<Shared>,
    peer: IpAddr,
    place: Arc<Place>,
    req: Request<Incoming>,
) -> Response<crate::preview::Body> {
    // A preview is reached by its capability in the path alone, and answers with headers of its own.
    if req.uri().path().starts_with("/preview/") {
        return crate::preview::handle(&shared, place, req).await;
    }
    let is_api = req.uri().path() == "/api" || req.uri().path().starts_with("/api/");
    // Only an answer no shared cache may keep carries the cookie: the API (`no-store`) and the
    // document that starts the page. Looking the session up slides it, so a request that the
    // Host and Origin checks refuse must not do that.
    let document = !is_api && assets::find(req.uri().path()).is_some_and(|asset| asset.path == "index.html");
    let allowed = shared.host_ok(header(&req, HOST).unwrap_or_default())
        && header(&req, ORIGIN).is_none_or(|origin| shared.origin_ok(origin));
    let renewal = if allowed && (is_api || document) {
        renewal(&shared, peer, &req).await
    } else {
        None
    };
    let mut res = route(&shared, peer, place, req).await;
    let headers = res.headers_mut();
    // The cookie of a session that was used lives as long as the session now does; an answer that
    // sets or clears the cookie itself keeps what it set.
    if let Some(cookie) = renewal
        && !headers.contains_key(SET_COOKIE)
    {
        headers.insert(SET_COOKIE, value(&cookie));
        headers.insert(CACHE_CONTROL, value("no-store"));
    }
    headers.insert("x-content-type-options", value("nosniff"));
    headers.insert("referrer-policy", value("no-referrer"));
    headers.insert("content-security-policy", value(CSP));
    if shared.speaks_https() {
        headers.insert("strict-transport-security", value("max-age=31536000"));
    }
    if is_api {
        headers.insert(CACHE_CONTROL, value("no-store"));
    }
    crate::preview::lift(res)
}

/// The `Set-Cookie` that gives the cookie of this request the new lifetime of its session, when
/// looking the session up moved it. The lookup that writes the move to disk is made here, on a
/// blocking thread; the ones the route makes after it find nothing due.
async fn renewal(shared: &Shared, peer: IpAddr, req: &Request<Incoming>) -> Option<String> {
    let accounts = shared.accounts.clone()?;
    let (token, cookie) = token(shared, req)?;
    let wanted = token.clone();
    let record = tokio::task::spawn_blocking(move || accounts.session(&wanted))
        .await
        .ok()??;
    if !cookie || !record.renewed {
        return None;
    }
    let (_, forwarded_https) = shared.proxies.client(peer, req.headers());
    let host = header(req, HOST).unwrap_or_default().to_ascii_lowercase();
    let seconds = record
        .expires
        .duration_since(shared.auth.now())
        .map(|left| left.as_secs())
        .unwrap_or_default();
    Some(session_cookie(
        shared,
        &token,
        seconds,
        shared.secure(&host, forwarded_https),
    ))
}

fn session_cookie(shared: &Shared, token: &str, seconds: u64, secure: bool) -> String {
    format!(
        "{}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={seconds}{}",
        shared.cookie_name(),
        if secure { "; Secure" } else { "" }
    )
}

fn reply(status: u16, content_type: &str, body: impl Into<Bytes>) -> Res {
    let mut res = Response::new(Full::new(body.into()));
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    res.headers_mut().insert(CONTENT_TYPE, value(content_type));
    res
}

pub(crate) fn json_reply(status: u16, body: Value) -> Res {
    reply(status, "application/json", body.to_string())
}

pub(crate) fn error(status: u16, message: &str) -> Res {
    json_reply(status, json!({ "error": message }))
}

pub(crate) fn header(req: &Request<Incoming>, name: impl hyper::header::AsHeaderName) -> Option<&str> {
    req.headers().get(name).and_then(|v| v.to_str().ok())
}

/// The device token a request carries, and whether it came in a cookie.
fn token(shared: &Shared, req: &Request<Incoming>) -> Option<(String, bool)> {
    let cookie_name = shared.cookie_name();
    if let Some(bearer) = header(req, "authorization").and_then(|v| v.strip_prefix("Bearer ")) {
        return Some((bearer.trim().to_string(), false));
    }
    let cookies = header(req, COOKIE)?;
    cookies.split(';').find_map(|part| {
        let (name, content) = part.trim().split_once('=')?;
        (name == cookie_name && !content.is_empty()).then(|| (content.to_string(), true))
    })
}

/// The device a request is signed in as, if any. A cookie is sent by the browser on its own, so a
/// request that rides on one must also say where it came from.
async fn authenticate(
    shared: &Shared,
    req: &Request<Incoming>,
    needs_origin: bool,
) -> Result<Option<(String, Device)>, Box<Res>> {
    let Some((token, cookie)) = token(shared, req) else {
        return Ok(None);
    };
    if cookie && needs_origin && header(req, ORIGIN).is_none() {
        return Err(Box::new(error(
            403,
            "a request signed in by cookie must say where it comes from (`Origin`)",
        )));
    }
    Ok(shared.device(&token).await.map(|device| (token, device)))
}

pub(crate) async fn signed_in(
    shared: &Shared,
    req: &Request<Incoming>,
    needs_origin: bool,
) -> Result<(String, Device), Box<Res>> {
    authenticate(shared, req, needs_origin).await?.ok_or_else(|| {
        Box::new(error(
            401,
            if shared.accounts.is_some() {
                "not signed in: sign in at /login"
            } else {
                "not signed in: open the pairing link again, or ask for a new one"
            },
        ))
    })
}

async fn route(shared: &Arc<Shared>, peer: IpAddr, place: Arc<Place>, mut req: Request<Incoming>) -> Res {
    if !shared.host_ok(header(&req, HOST).unwrap_or_default()) {
        return error(421, "this server does not answer to that address");
    }
    // Behind a proxy of ours the client is whoever the proxy says; from anyone else it is the peer.
    let (peer, forwarded_https) = shared.proxies.client(peer, req.headers());
    let path = req.uri().path().to_string();
    if path == "/health" && req.method() == Method::GET && shared.accounts.is_some() {
        return json_reply(200, json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }));
    }
    if !(path == "/api" || path.starts_with("/api/")) {
        return page(&req);
    }
    if let Some(origin) = header(&req, ORIGIN)
        && !shared.origin_ok(origin)
    {
        return error(403, "that origin is not one of this server's pages");
    }
    if matches!(*req.method(), Method::POST | Method::DELETE | Method::PUT)
        && header(&req, "x-azazel") != Some("1")
    {
        return error(403, "a POST, PUT or DELETE needs the header `X-Azazel: 1`");
    }
    let accounts = shared.accounts.is_some();
    // With accounts, every request that changes something says where it comes from, cookie or not:
    // a page of another site must not be able to sign this one in. A program that sends a bearer
    // token is not a browser and needs none.
    if accounts
        && !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && header(&req, ORIGIN).is_none()
        && path != "/api/machines/pair"
        && !header(&req, "authorization").is_some_and(|v| v.starts_with("Bearer "))
    {
        return error(403, "a request must say where it comes from (`Origin`)");
    }
    // There are no pairing links on a server with an account, and no account on one without.
    if (accounts && matches!(path.as_str(), "/api/pair" | "/api/links" | "/api/devices"))
        || (!accounts
            && (matches!(path.as_str(), "/api/setup" | "/api/login" | "/api/account")
                || path.starts_with("/api/account/")))
    {
        return error(404, "no such route");
    }
    match (req.method().clone(), path.as_str()) {
        (Method::GET, "/api/setup") => json_reply(
            200,
            json!({
                "accounts": true,
                "exists": setup_exists(shared).await,
                "version": env!("CARGO_PKG_VERSION"),
            }),
        ),
        (Method::POST, "/api/login") => login(shared, peer, forwarded_https, req).await,
        (Method::GET, "/api/account") => account_info(shared, &req).await,
        (Method::POST, "/api/account/password") => change_password(shared, peer, forwarded_https, req).await,
        (Method::POST, "/api/account/totp") => totp_start(shared, peer, req).await,
        (Method::POST, "/api/account/totp/confirm") => totp_confirm(shared, peer, req).await,
        (Method::DELETE, "/api/account/totp") => totp_stop(shared, peer, req).await,
        (Method::GET, "/api/account/sessions") => account_sessions(shared, &req).await,
        (Method::DELETE, "/api/account/sessions") => revoke_sessions(shared, &req, None).await,
        (Method::DELETE, p) if p.starts_with("/api/account/sessions/") => {
            revoke_sessions(shared, &req, Some(&p["/api/account/sessions/".len()..])).await
        }
        (Method::POST, "/api/pair") => pair(shared, peer, req).await,
        (Method::GET, "/api/machines/ws") => machine_socket(shared, &mut req).await,
        (Method::POST, "/api/machines/pair") => machine_pair(shared, peer, req).await,
        (Method::GET, "/api/machines") => machines(shared, &req).await,
        (Method::POST, "/api/machines/code") => machine_code(shared, &req).await,
        (Method::DELETE, p) if p.starts_with("/api/machines/") => {
            machine_revoke(shared, &req, &p["/api/machines/".len()..]).await
        }
        (Method::GET, "/api/folders") => machine_folders(shared, &req).await,
        (Method::GET, "/api/me") => match signed_in(shared, &req, false).await {
            Ok((_, device)) => json_reply(
                200,
                json!({
                    "access": device.access,
                    "expires": rfc3339(device.expires),
                    "allow_bypass": shared.grants.allow_bypass || shared.grants.full_access,
                    "full_access": shared.grants.full_access,
                    "view_files": shared.grants.view_files,
                    "terminal": crate::policy::terminal_allowed(device.access, shared.grants).is_ok()
                        && shared.sessions.can_terminal(),
                    "transcribe": device.access == Access::Control && shared.sessions.can_transcribe(),
                    "can_start": device.access == Access::Control && shared.sessions.can_start(),
                    "protocol": azazel_protocol::PROTOCOL,
                    "version": env!("CARGO_PKG_VERSION"),
                    "update": shared.sessions.newer_release().map(|(latest, container)| json!({ "latest": latest, "container": container })),
                }),
            ),
            Err(res) => *res,
        },
        (Method::GET, "/api/devices") => devices(shared, &req).await,
        (Method::DELETE, "/api/devices") => sign_out_all(shared, &req).await,
        (Method::GET, "/api/sessions") => match signed_in(shared, &req, false).await {
            Ok(_) => {
                let mut sessions = shared.sessions.list().await;
                sessions.sort_by(|a, b| b.started.cmp(&a.started));
                json_reply(200, json!({ "sessions": sessions }))
            }
            Err(res) => *res,
        },
        (Method::GET, "/api/keys") => match signed_in(shared, &req, false).await {
            Ok(_) => match shared.sessions.keys().await {
                Ok(keys) => json_reply(200, json!({ "keys": keys })),
                Err(why) => start_error(why),
            },
            Err(res) => *res,
        },
        (Method::PUT, "/api/keys") => set_keys(shared, req).await,
        (_, p) if p == "/api/providers" || p.starts_with("/api/providers/") => {
            providers(shared, req, &p["/api/providers".len()..]).await
        }
        (Method::GET, p)
            if p.strip_prefix("/api/projects/")
                .and_then(|r| r.strip_suffix("/terminal"))
                .is_some() =>
        {
            let id = p["/api/projects/".len()..]
                .strip_suffix("/terminal")
                .unwrap_or_default();
            if !valid_project_id(id) {
                return error(404, "no such route");
            }
            socket(shared, place, peer, &mut req, id, true, true).await
        }
        (_, p) if p == "/api/projects" || p.starts_with("/api/projects/") => {
            projects(shared, req, &p["/api/projects".len()..]).await
        }
        (_, p) if p == "/api/github" || p.starts_with("/api/github/") => {
            github(shared, req, &p["/api/github".len()..]).await
        }
        (Method::POST, "/api/links") => links(shared, req).await,
        (Method::POST, "/api/folders") => folders(shared, req).await,
        (Method::POST, "/api/history") => history(shared, req).await,
        (Method::POST, "/api/search") => search(shared, req).await,
        (Method::POST, "/api/uploads") => upload(shared, req).await,
        (Method::POST, "/api/transcribe") => transcribe(shared, req).await,
        (Method::POST, "/api/sessions") => start(shared, req).await,
        (Method::POST, p)
            if p.strip_prefix("/api/sessions/")
                .and_then(|r| r.strip_suffix("/resume"))
                .is_some_and(|id| !id.is_empty() && !id.contains('/')) =>
        {
            let id = p["/api/sessions/".len()..p.len() - "/resume".len()].to_string();
            resume(shared, req, &id).await
        }
        (Method::POST, "/api/preview") => crate::preview::mint(shared, req).await,
        (Method::GET, "/api/push") => push_state(shared, &req).await,
        (Method::POST, "/api/push") => push_subscribe(shared, req).await,
        (Method::DELETE, "/api/push") => push_unsubscribe(shared, &req).await,
        (Method::POST, "/api/logout") => match signed_in(shared, &req, true).await {
            Ok((token, device)) => {
                if let Some(push) = &shared.push {
                    push.unsubscribe(&device.id);
                }
                match shared.accounts.clone() {
                    Some(accounts) => {
                        let _ = tokio::task::spawn_blocking(move || accounts.revoke(&device.id)).await;
                    }
                    None => shared.auth.sign_out(&token),
                }
                cleared(shared)
            }
            Err(res) => *res,
        },
        (Method::GET, p) if p.starts_with("/api/term/") => {
            socket(
                shared,
                place,
                peer,
                &mut req,
                &p["/api/term/".len()..],
                true,
                false,
            )
            .await
        }
        (Method::GET, p) if p.starts_with("/api/ws/") => {
            socket(
                shared,
                place,
                peer,
                &mut req,
                &p["/api/ws/".len()..],
                false,
                false,
            )
            .await
        }
        (
            _,
            "/api/pair" | "/api/me" | "/api/sessions" | "/api/links" | "/api/logout" | "/api/folders"
            | "/api/history" | "/api/search" | "/api/uploads" | "/api/transcribe" | "/api/devices"
            | "/api/keys" | "/api/push" | "/api/preview" | "/api/machines" | "/api/machines/code"
            | "/api/machines/pair" | "/api/machines/ws",
        ) => error(405, "that route does not take this method"),
        (_, p) if p.starts_with("/api/ws/") || p.starts_with("/api/term/") => {
            error(405, "that route does not take this method")
        }
        _ => error(404, "no such route"),
    }
}

/// The web page, or the file of the build the path names.
fn page(req: &Request<Incoming>) -> Res {
    let head = req.method() == Method::HEAD;
    if !head && req.method() != Method::GET {
        return error(405, "the page is read with GET");
    }
    let Some(asset) = assets::find(req.uri().path()) else {
        return reply(404, "text/plain; charset=utf-8", "not found");
    };
    let etag = asset.etag;
    let mut res = if header(req, IF_NONE_MATCH) == Some(etag) {
        reply(304, asset.mime, Bytes::new())
    } else {
        let accepted = header(req, ACCEPT_ENCODING).unwrap_or_default();
        let accepts = |coding: &str| {
            accepted.split(',').any(|part| {
                let mut pieces = part.split(';');
                pieces
                    .next()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(coding))
                    && !pieces.any(|param| matches!(param.trim().replace(' ', "").as_str(), "q=0" | "q=0.0"))
            })
        };
        let (body, encoding) = if accepts("br") {
            (Bytes::from_static(asset.br), Some("br"))
        } else if accepts("gzip") {
            (Bytes::from_static(asset.gz), Some("gzip"))
        } else {
            (Bytes::from(assets::inflate(asset)), None)
        };
        let length = body.len();
        let mut res = reply(200, asset.mime, if head { Bytes::new() } else { body });
        if let Some(encoding) = encoding {
            res.headers_mut().insert(CONTENT_ENCODING, value(encoding));
        }
        if head {
            res.headers_mut().insert(CONTENT_LENGTH, length.into());
        }
        res
    };
    let headers = res.headers_mut();
    headers.insert(VARY, value("Accept-Encoding"));
    headers.insert(CACHE_CONTROL, value(assets::cache_control(asset)));
    headers.insert(ETAG, value(etag));
    res
}

/// Seconds a client has to send the whole body of a request.
const BODY_WAIT: Duration = Duration::from_secs(10);

pub(crate) async fn body(req: Request<Incoming>) -> Result<Bytes, Box<Res>> {
    body_up_to(req, BODY_LIMIT, BODY_WAIT).await
}

async fn body_up_to(req: Request<Incoming>, limit: usize, wait: Duration) -> Result<Bytes, Box<Res>> {
    let read = tokio::time::timeout(wait, Limited::new(req.into_body(), limit).collect());
    match read.await {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(_)) => Err(Box::new(error(413, "the request is too large"))),
        Err(_) => Err(Box::new(error(408, "the request body came too slowly"))),
    }
}

#[derive(Deserialize)]
struct PairBody {
    secret: String,
    #[serde(default)]
    bearer: bool,
}

async fn pair(shared: &Arc<Shared>, peer: IpAddr, req: Request<Incoming>) -> Res {
    let host = header(&req, HOST).unwrap_or_default().to_ascii_lowercase();
    let secure = shared.secure(&host, false);
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(pair) = serde_json::from_slice::<PairBody>(&bytes) else {
        return error(400, "send {\"secret\": \"…\"}");
    };
    match shared.auth.pair(&pair.secret, peer) {
        Ok((token, device)) => {
            let seconds = device
                .expires
                .duration_since(shared.auth.now())
                .map(|left| left.as_secs())
                .unwrap_or_default();
            let mut answer = json!({
                "access": device.access,
                "expires": rfc3339(device.expires),
                "allow_bypass": shared.grants.allow_bypass || shared.grants.full_access,
                "full_access": shared.grants.full_access,
                "view_files": shared.grants.view_files,
                "terminal": crate::policy::terminal_allowed(device.access, shared.grants).is_ok()
                    && shared.sessions.can_terminal(),
                "can_start": device.access == Access::Control && shared.sessions.can_start(),
                "protocol": azazel_protocol::PROTOCOL,
                "version": env!("CARGO_PKG_VERSION"),
            });
            if pair.bearer {
                answer["token"] = Value::String(token);
                return json_reply(200, answer);
            }
            let mut res = json_reply(200, answer);
            let secure = if secure { "; Secure" } else { "" };
            res.headers_mut().insert(
                SET_COOKIE,
                value(&format!(
                    "{}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={seconds}{secure}",
                    shared.cookie_name()
                )),
            );
            res
        }
        Err(PairError::Invalid) => error(
            401,
            "that link does not work: it was used, it expired, or it is wrong",
        ),
        Err(PairError::TooMany) => {
            let mut res = error(429, "too many attempts: wait a minute");
            res.headers_mut().insert(RETRY_AFTER, value("60"));
            res
        }
    }
}

#[derive(Deserialize)]
struct LinkBody {
    access: Access,
}

async fn links(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    let device = match signed_in(shared, &req, true).await {
        Ok((_, device)) => device,
        Err(res) => return *res,
    };
    // A link is a new device with a new end: a view device would renew itself with one.
    if device.access != Access::Control {
        return error(403, "this is a view link: making a link needs a control link");
    }
    let origin = header(&req, ORIGIN).map(str::to_string);
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<LinkBody>(&bytes) else {
        return error(400, "send {\"access\": \"view\"} or {\"access\": \"control\"}");
    };
    // The page that asked is the page the link should open, whichever way it was reached.
    let origin = origin.unwrap_or_else(|| shared.origin());
    json_reply(
        200,
        serde_json::to_value(shared.link(wanted.access, &origin)).unwrap_or_default(),
    )
}

/// The paired devices, for a device with control access. Only a short label (the first characters of
/// the hash of the token) names one: no token or secret leaves the server.
async fn devices(shared: &Shared, req: &Request<Incoming>) -> Res {
    let (_, me) = match signed_in(shared, req, false).await {
        Ok(found) => found,
        Err(res) => return *res,
    };
    if me.access != Access::Control {
        return error(403, "this is a view link: listing devices needs a control link");
    }
    let rows: Vec<Value> = shared
        .auth
        .devices()
        .iter()
        .map(|device| {
            let mut row = json!({
                "id": device.id,
                "access": device.access,
                "paired": rfc3339(device.paired),
                "expires": rfc3339(device.expires),
                "current": device.id == me.id,
            });
            // Who has had a shell on this machine, where the person at it can see.
            if let Some((at, count)) = shared.terms.opened_by(&device.id) {
                row["terminal_opened"] = json!(rfc3339(at));
                row["terminals_opened"] = json!(count);
            }
            row
        })
        .collect();
    json_reply(200, json!({ "devices": rows }))
}

/// Signs every device out and voids every link, as `r` does in the server's terminal.
async fn sign_out_all(shared: &Shared, req: &Request<Incoming>) -> Res {
    let (_, me) = match signed_in(shared, req, true).await {
        Ok(found) => found,
        Err(res) => return *res,
    };
    if me.access != Access::Control {
        return error(
            403,
            "this is a view link: signing everyone out needs a control link",
        );
    }
    shared.auth.revoke_all();
    if let Some(push) = &shared.push {
        push.clear();
    }
    cleared(shared)
}

/// The key the page subscribes with, and whether this device is subscribed.
async fn push_state(shared: &Shared, req: &Request<Incoming>) -> Res {
    let (_, device) = match signed_in(shared, req, false).await {
        Ok(found) => found,
        Err(res) => return *res,
    };
    let Some(push) = &shared.push else {
        return error(404, "this server does not send push notifications");
    };
    json_reply(
        200,
        json!({ "key": push.public(), "subscribed": push.subscribed(&device.id) }),
    )
}

#[derive(Deserialize)]
struct PushBody {
    endpoint: String,
}

/// Keeps the push endpoint of this device, the one subscription it may have.
async fn push_subscribe(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    let device = match controller(shared, &req).await {
        Ok(device) => device,
        Err(res) => return *res,
    };
    let Some(push) = &shared.push else {
        return error(404, "this server does not send push notifications");
    };
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(PushBody { endpoint }) = serde_json::from_slice(&bytes) else {
        return error(400, "expected {\"endpoint\": \"https://…\"}");
    };
    if !crate::push::valid_endpoint(&endpoint) {
        return error(400, "that is not the https address of a push service");
    }
    if !push.subscribe(&device.id, &endpoint) {
        return error(429, "this server has as many push subscriptions as it keeps");
    }
    reply(204, "application/json", Bytes::new())
}

async fn push_unsubscribe(shared: &Shared, req: &Request<Incoming>) -> Res {
    let (_, device) = match signed_in(shared, req, true).await {
        Ok(found) => found,
        Err(res) => return *res,
    };
    if let Some(push) = &shared.push {
        push.unsubscribe(&device.id);
    }
    reply(204, "application/json", Bytes::new())
}

/// A device that may start sessions: signed in with control access.
pub(crate) async fn controller(
    shared: &Shared,
    req: &Request<Incoming>,
) -> Result<crate::auth::Device, Box<Res>> {
    let (_, device) = signed_in(shared, req, true).await?;
    if device.access != Access::Control {
        return Err(Box::new(error(
            403,
            "this is a view link: starting a session needs a control link",
        )));
    }
    Ok(device)
}

fn start_error(why: StartError) -> Res {
    match why {
        StartError::Invalid(why) => error(400, &why),
        StartError::Refused(why) => error(403, &why),
        StartError::NeedsTrust(why) => json_reply(409, json!({ "error": why, "needs_trust": true })),
        StartError::Failed(why) => error(500, &why),
        StartError::Unavailable(why) => error(503, &why),
        StartError::TooMany(why) => error(429, &why),
    }
}

#[derive(Deserialize)]
struct FoldersBody {
    #[serde(default)]
    under: Option<String>,
}

async fn folders(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    if let Err(res) = controller(shared, &req).await {
        return *res;
    }
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<FoldersBody>(&bytes) else {
        return error(400, "send {} or {\"under\": \"<folder>\"}");
    };
    let under = wanted.under.filter(|under| !under.trim().is_empty());
    match shared.sessions.folders(under.as_deref()).await {
        Ok(folders) => json_reply(200, serde_json::to_value(folders).unwrap_or_default()),
        Err(why) => start_error(why),
    }
}

#[derive(Deserialize)]
struct KeysBody {
    keys: std::collections::BTreeMap<String, Option<String>>,
}

/// Whether `id` and `combo` are a binding the page could have recorded: an action id of
/// `[a-z0-9-]`, and no key (empty) or `mod+`/`shift+` and one plain key. Anything else would make
/// every device swallow a letter or fail to show the pane.
pub fn valid_key(id: &str, combo: &str) -> bool {
    let id_ok = !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let modded = combo.starts_with("mod+");
    let key = combo.strip_prefix("mod+").unwrap_or(combo);
    let key = key.strip_prefix("shift+").unwrap_or(key);
    let function = key
        .strip_prefix('f')
        .is_some_and(|n| (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()));
    // A plain character needs mod: alone it would be swallowed while typing.
    let plain = key.len() == 1
        && modded
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"./,;'[]\\=-".contains(&b));
    let combo_ok = combo.is_empty() || key == "escape" || key == "enter" || function || plain;
    id_ok && combo_ok
}

#[derive(Deserialize)]
struct KeyBody {
    key: String,
}

#[derive(Deserialize)]
struct FinishBody {
    login_id: String,
    code_or_url: String,
}

/// Model providers: the list, an API key, forgetting, and the browser sign-in in two steps. They
/// change what every session on the server pays with, so they need the owner: a control device of
/// a server that allows what the terminal can (`full_access`, always so for `azazel serve`).
async fn providers(shared: &Arc<Shared>, req: Request<Incoming>, rest: &str) -> Res {
    let get = req.method() == Method::GET;
    match signed_in(shared, &req, !get).await {
        Ok((_, device)) => {
            if let Err(why) = crate::policy::providers_allowed(device.access, shared.grants) {
                return error(403, &why);
            }
        }
        Err(res) => return *res,
    }
    let rest = rest.to_string();
    let parts: Vec<&str> = rest.trim_start_matches('/').split('/').collect();
    let id = parts.first().copied().unwrap_or_default();
    if !id.is_empty()
        && (id.len() > 64
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
    {
        return error(400, "that is not a provider id");
    }
    let method = req.method().clone();
    match (method, parts.as_slice()) {
        (Method::GET, [""]) => match shared.sessions.providers().await {
            Ok(rows) => json_reply(200, json!({ "providers": rows })),
            Err(why) => start_error(why),
        },
        (Method::PUT, [_, "key"]) => {
            let bytes = match body(req).await {
                Ok(bytes) => bytes,
                Err(res) => return *res,
            };
            let Ok(KeyBody { key }) = serde_json::from_slice::<KeyBody>(&bytes) else {
                return error(400, "send {\"key\": \"…\"}");
            };
            if key.len() > 4096 {
                return error(400, "that key is too long");
            }
            match shared.sessions.set_provider_key(id, &key).await {
                Ok(()) => reply(204, "application/json", Bytes::new()),
                Err(why) => start_error(why),
            }
        }
        (Method::DELETE, [_]) => match shared.sessions.remove_provider(id).await {
            Ok(()) => reply(204, "application/json", Bytes::new()),
            Err(why) => start_error(why),
        },
        (Method::POST, [_, "login"]) => {
            let bytes = match body(req).await {
                Ok(bytes) => bytes,
                Err(res) => return *res,
            };
            let Some(options) = json_object(&bytes) else {
                return error(400, "send {} or {\"device\": true}");
            };
            let device = options["device"].as_bool().unwrap_or(false);
            match shared.sessions.provider_device_login(id, device, None).await {
                Ok(Some(begun)) => return json_reply(200, begun),
                Ok(None) => {}
                Err(why) => return start_error(why),
            }
            match shared.sessions.provider_login(id).await {
                Ok(begun) => json_reply(200, json!(begun)),
                Err(why) => start_error(why),
            }
        }
        (Method::GET, [_, "login", "status"]) => {
            let query = query_pairs(req.uri().query());
            let login_id = query["id"].as_str().unwrap_or_default();
            match shared.sessions.provider_device_status(id, login_id).await {
                Ok(state) => json_reply(200, state),
                Err(why) => start_error(why),
            }
        }
        (Method::POST, [_, "login", "finish"]) => {
            let bytes = match body(req).await {
                Ok(bytes) => bytes,
                Err(res) => return *res,
            };
            let Ok(done) = serde_json::from_slice::<FinishBody>(&bytes) else {
                return error(400, "send {\"login_id\": \"…\", \"code_or_url\": \"…\"}");
            };
            if done.code_or_url.len() > 8192 {
                return error(400, "that code is too long");
            }
            match shared
                .sessions
                .provider_login_finish(id, &done.login_id, &done.code_or_url)
                .await
            {
                Ok(row) => json_reply(200, json!(row)),
                Err(why) => start_error(why),
            }
        }
        _ => error(404, "no such route"),
    }
}

/// What a request's JSON body holds, as an object; an empty body is `{}`.
fn json_object(bytes: &[u8]) -> Option<Value> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Some(json!({}));
    }
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .filter(Value::is_object)
}

/// `name=value` pairs of a query string, percent-decoded.
fn query_pairs(query: Option<&str>) -> Value {
    fn decode(text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0;
        while at < bytes.len() {
            match bytes[at] {
                b'+' => out.push(b' '),
                b'%' if bytes.len() >= at + 3 => {
                    match text
                        .get(at + 1..at + 3)
                        .and_then(|h| u8::from_str_radix(h, 16).ok())
                    {
                        Some(byte) => {
                            out.push(byte);
                            at += 2;
                        }
                        None => out.push(b'%'),
                    }
                }
                other => out.push(other),
            }
            at += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    let mut map = serde_json::Map::new();
    for pair in query.unwrap_or_default().split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(decode(name), Value::String(decode(value)));
    }
    Value::Object(map)
}

/// The git operations that only read, and those that change the repository or GitHub.
const GIT_READS: [&str; 3] = ["status", "diff", "branches"];
const GIT_CHANGES: [&str; 10] = [
    "message", "stage", "unstage", "commit", "branch", "switch", "fetch", "pull", "push", "pr",
];

/// Projects: the folders of the workspaces, cloning into them, new folders, and the git panel's
/// operations in one of them. A control device of a server that allows what the terminal can.
fn valid_project_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1024
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

async fn projects(shared: &Arc<Shared>, req: Request<Incoming>, rest: &str) -> Res {
    let get = req.method() == Method::GET;
    match signed_in(shared, &req, !get).await {
        Ok((_, device)) => {
            if let Err(why) = crate::policy::git_allowed(device.access, shared.grants) {
                return error(403, &why);
            }
        }
        Err(res) => return *res,
    }
    let rest = rest.to_string();
    let parts: Vec<&str> = rest.trim_start_matches('/').split('/').collect();
    let method = req.method().clone();
    match (method, parts.as_slice()) {
        (Method::GET, [""]) => match shared.sessions.projects().await {
            Ok(rows) => json_reply(200, rows),
            Err(why) => start_error(why),
        },
        (Method::POST, ["clone"]) | (Method::POST, ["mkdir"]) => {
            let clone = parts[0] == "clone";
            let bytes = match body(req).await {
                Ok(bytes) => bytes,
                Err(res) => return *res,
            };
            let field = if clone { "repo" } else { "name" };
            let Some(text) = json_object(&bytes)
                .and_then(|v| v[field].as_str().map(str::to_string))
                .filter(|t| t.len() <= 200)
            else {
                return error(400, &format!("send {{\"{field}\": \"…\"}}"));
            };
            let done = if clone {
                shared.sessions.project_clone(&text).await
            } else {
                shared.sessions.project_mkdir(&text).await
            };
            match done {
                Ok(project) => json_reply(200, project),
                Err(why) => start_error(why),
            }
        }
        (Method::GET, [id, kind @ ("files" | "file")]) if valid_project_id(id) => {
            let path = query_pairs(req.uri().query())["path"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let done = if *kind == "files" {
                shared.sessions.project_files(id, &path).await
            } else {
                shared.sessions.project_file(id, &path).await
            };
            match done {
                Ok(done) => json_reply(200, done),
                Err(why) => start_error(why),
            }
        }
        (method, [id, "git", op]) => {
            if id.is_empty()
                || id.len() > 64
                || !id.chars().all(|c| c.is_ascii_alphanumeric())
                || !((method == Method::GET && GIT_READS.contains(op))
                    || (method == Method::POST && GIT_CHANGES.contains(op)))
            {
                return error(404, "no such route");
            }
            let args = if method == Method::GET {
                query_pairs(req.uri().query())
            } else {
                let bytes = match body(req).await {
                    Ok(bytes) => bytes,
                    Err(res) => return *res,
                };
                match json_object(&bytes) {
                    Some(args) => args,
                    None => return error(400, "send a JSON object"),
                }
            };
            match shared.sessions.project_git(id, op, args).await {
                Ok(done) => json_reply(200, done),
                Err(why) => start_error(why),
            }
        }
        _ => error(404, "no such route"),
    }
}

#[derive(Deserialize)]
struct TokenBody {
    token: String,
}

/// GitHub: whether it is signed in, the token, and the repositories. The token goes in once and
/// comes out nowhere.
async fn github(shared: &Arc<Shared>, req: Request<Incoming>, rest: &str) -> Res {
    let get = req.method() == Method::GET;
    match signed_in(shared, &req, !get).await {
        Ok((_, device)) => {
            if let Err(why) = crate::policy::git_allowed(device.access, shared.grants) {
                return error(403, &why);
            }
        }
        Err(res) => return *res,
    }
    let query = query_pairs(req.uri().query());
    let method = req.method().clone();
    match (method, rest) {
        (Method::GET, "") => match shared.sessions.github().await {
            Ok(state) => json_reply(200, state),
            Err(why) => start_error(why),
        },
        (Method::DELETE, "") => match shared.sessions.github_sign_out().await {
            Ok(()) => reply(204, "application/json", Bytes::new()),
            Err(why) => start_error(why),
        },
        (Method::PUT, "/token") => {
            let bytes = match body(req).await {
                Ok(bytes) => bytes,
                Err(res) => return *res,
            };
            let Ok(TokenBody { token }) = serde_json::from_slice::<TokenBody>(&bytes) else {
                return error(400, "send {\"token\": \"…\"}");
            };
            if token.len() > 512 {
                return error(400, "that token is too long");
            }
            match shared.sessions.github_sign_in(&token).await {
                Ok(state) => json_reply(200, state),
                Err(why) => start_error(why),
            }
        }
        (Method::GET, "/repos") => {
            let search = query["query"]
                .as_str()
                .filter(|q| !q.is_empty() && q.len() <= 100);
            match shared.sessions.github_repos(search).await {
                Ok(rows) => json_reply(200, rows),
                Err(why) => start_error(why),
            }
        }
        _ => error(404, "no such route"),
    }
}

/// Changes some of the page's key bindings for every device, one entry at a time, so a page that
/// holds an old copy cannot erase what another device set. A control device only.
async fn set_keys(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    match signed_in(shared, &req, true).await {
        Ok((_, device)) if device.access == Access::Control => {}
        // A view link is told about keys, not about starting a session.
        Ok(_) => return error(403, "this is a view link: key bindings need a control link"),
        Err(res) => return *res,
    }
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<KeysBody>(&bytes) else {
        return error(400, "send {\"keys\": {\"<action>\": \"<combo>\" or null}}");
    };
    if wanted.keys.len() > 20
        || wanted
            .keys
            .iter()
            .any(|(k, v)| !valid_key(k, v.as_deref().unwrap_or("")))
    {
        return error(400, "a key binding is not one the page can record");
    }
    match shared.sessions.set_keys(wanted.keys).await {
        Ok(all) => json_reply(200, json!({ "keys": all })),
        Err(why) => start_error(why),
    }
}

#[derive(Deserialize)]
struct HistoryBody {
    #[serde(default)]
    query: Option<String>,
}

async fn history(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    if let Err(res) = controller(shared, &req).await {
        return *res;
    }
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<HistoryBody>(&bytes) else {
        return error(400, "send {} or {\"query\": \"<words>\"}");
    };
    let query = wanted.query.filter(|query| !query.trim().is_empty());
    match shared.sessions.history(query.as_deref()).await {
        Ok(sessions) => json_reply(200, json!({ "sessions": sessions })),
        Err(why) => start_error(why),
    }
}

async fn search(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    if let Err(res) = controller(shared, &req).await {
        return *res;
    }
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<HistoryBody>(&bytes) else {
        return error(400, "send {\"query\": \"<words>\"}");
    };
    let query = wanted.query.unwrap_or_default();
    if query.trim().is_empty() {
        return error(400, "`query` is what to look for");
    }
    match shared.sessions.search_messages(&query).await {
        Ok(hits) => json_reply(200, json!({ "hits": hits })),
        Err(why) => start_error(why),
    }
}

/// The most one upload holds. The page shrinks phone photos below this before it sends them.
pub(crate) const UPLOAD_LIMIT: usize = 25 * 1024 * 1024;
/// How long an upload may take to arrive: a photo over a phone's connection is slow.
const UPLOAD_WAIT: Duration = Duration::from_secs(180);

/// `POST /api/uploads?session=<id>&name=<file name>`: the body is the file. Control devices only.
/// The file goes to `.azazel/uploads/` of the session's folder under a sanitised name that never
/// replaces another file; the answer is `{"path", "name", "size"}`, the path relative to the folder.
async fn upload(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    if let Err(res) = controller(shared, &req).await {
        return *res;
    }
    let query: std::collections::HashMap<String, String> = url_query(req.uri().query().unwrap_or_default());
    let (Some(id), Some(name)) = (query.get("session"), query.get("name")) else {
        return error(400, "send `session` and `name` in the query");
    };
    if req
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|n| n > UPLOAD_LIMIT)
    {
        return error(413, "the file is too large");
    }
    let Some(session_cwd) = shared
        .sessions
        .list()
        .await
        .into_iter()
        .find(|s| &s.id == id)
        .map(|s| s.cwd)
    else {
        return error(404, "no such session");
    };
    let Some((dir, shown)) = shared.sessions.uploads_folder(&session_cwd).await else {
        return error(400, "this session has no place for uploads");
    };
    let name = name.clone();
    let made = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || crate::uploads::create(&dir, &name)).await
    };
    let (file, name) = match made {
        Ok(Ok(made)) => made,
        Ok(Err(why)) => return error(400, &why),
        Err(e) => return error(500, &e.to_string()),
    };
    // The body goes to the file frame by frame, so an upload is never held whole in memory.
    let mut file = tokio::fs::File::from_std(file);
    let mut body = req.into_body();
    let mut size = 0usize;
    let streamed = tokio::time::timeout(UPLOAD_WAIT, async {
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|_| error(400, "the upload was cut off"))?;
            let Ok(data) = frame.into_data() else { continue };
            size += data.len();
            if size > UPLOAD_LIMIT {
                return Err(error(413, "the file is too large"));
            }
            tokio::io::AsyncWriteExt::write_all(&mut file, &data)
                .await
                .map_err(|e| error(400, &format!("could not write the file: {e}")))?;
        }
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(|e| error(400, &format!("could not write the file: {e}")))?;
        file.sync_all()
            .await
            .map_err(|e| error(400, &format!("could not write the file: {e}")))
    })
    .await;
    drop(file);
    let failed = match streamed {
        Ok(Ok(())) => None,
        Ok(Err(res)) => Some(res),
        Err(_) => Some(error(408, "the upload came too slowly")),
    };
    if let Some(res) = failed {
        let _ = std::fs::remove_file(dir.join(&name));
        return res;
    }
    json_reply(
        200,
        json!(crate::uploads::Saved {
            path: format!("{shown}{name}"),
            name,
            size: size as u64
        }),
    )
}

/// The most a recording sent for transcription holds: the size of the longest the terminal records.
pub(crate) const TRANSCRIBE_LIMIT: usize = 10 * 1024 * 1024;

/// `POST /api/transcribe`: the body is a WAV recording; the answer is `{"text"}`. Control devices
/// only, and only where speech-to-text is set up. The page puts the text in the input; nothing is
/// sent as a prompt from here.
async fn transcribe(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    let device = match controller(shared, &req).await {
        Ok(device) => device,
        Err(res) => return *res,
    };
    if !shared.sessions.can_transcribe() {
        return error(501, "voice input is not set up on this machine");
    }
    let too_large = req
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|n| n > TRANSCRIBE_LIMIT);
    if too_large {
        return error(413, "the recording is too large");
    }
    // Transcriptions cost money and time: one at a time per device, two per server.
    let Some(_slot) = shared.transcribing.slot(&device.id) else {
        return error(429, "a transcription is already running: wait for it");
    };
    let wav = match body_up_to(req, TRANSCRIBE_LIMIT, UPLOAD_WAIT).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    match shared.sessions.transcribe(wav).await {
        Ok(text) => json_reply(200, json!({ "text": text })),
        Err(StartError::Failed(why)) => {
            tracing::warn!("transcription failed: {why}");
            error(500, "the transcription failed on the server")
        }
        Err(why) => start_error(why),
    }
}

/// The `key=value` pairs of a query string, percent-decoded.
fn url_query(query: &str) -> std::collections::HashMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| {
            (
                crate::uploads::percent_decode(k),
                crate::uploads::percent_decode(v),
            )
        })
        .collect()
}

/// The permission modes a session knows.
const MODES: [&str; 5] = ["plan", "manual", "accept-edits", "auto", "bypass"];

async fn start(shared: &Arc<Shared>, req: Request<Incoming>) -> Res {
    let device = match controller(shared, &req).await {
        Ok(device) => device,
        Err(res) => return *res,
    };
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(mut new) = serde_json::from_slice::<NewSession>(&bytes) else {
        return error(
            400,
            "send {\"cwd\": \"<folder>\"}, with `prompt` and `mode` if you like",
        );
    };
    // Once, here: what is checked below is what the session is started with.
    new.mode = new
        .mode
        .map(|mode| mode.trim().to_string())
        .filter(|mode| !mode.is_empty());
    if let Some(mode) = &new.mode
        && !MODES.contains(&mode.as_str())
    {
        return error(400, "`mode` is plan, manual, accept-edits, auto or bypass");
    }
    if new.cwd.trim().is_empty() && new.resume.is_none() {
        return error(400, "`cwd` names the folder the session works in");
    }
    if new.machine.is_some()
        && let Err(why) = crate::policy::machines_allowed(device.access, shared.grants)
    {
        return error(403, &why);
    }
    if let Some(mode) = &new.mode
        && let Err(why) = crate::check(
            Access::Control,
            &json!({ "type": "set_mode", "mode": mode }),
            shared.grants,
        )
    {
        return error(403, &why);
    }
    if !shared.may_start(&device.id) {
        let mut res = error(429, "too many sessions started: wait a minute");
        res.headers_mut().insert(RETRY_AFTER, value("60"));
        return res;
    }
    match shared.sessions.start(new).await {
        Ok(id) => json_reply(200, json!({ "id": id })),
        Err(why) => start_error(why),
    }
}

async fn resume(shared: &Arc<Shared>, req: Request<Incoming>, id: &str) -> Res {
    let device = match controller(shared, &req).await {
        Ok(device) => device,
        Err(res) => return *res,
    };
    if !shared.may_start(&device.id) {
        let mut res = error(429, "too many sessions started: wait a minute");
        res.headers_mut().insert(RETRY_AFTER, value("60"));
        return res;
    }
    match shared.sessions.resume(id).await {
        Ok(id) => json_reply(200, json!({ "id": id })),
        Err(why) => start_error(why),
    }
}

/// The signed-in device of a machine route, when it may use machines at all.
async fn machine_user(shared: &Shared, req: &Request<Incoming>, changes: bool) -> Result<Device, Box<Res>> {
    let (_, device) = signed_in(shared, req, changes).await?;
    crate::policy::machines_allowed(device.access, shared.grants)
        .map_err(|why| Box::new(error(403, &why)))?;
    Ok(device)
}

async fn machines(shared: &Arc<Shared>, req: &Request<Incoming>) -> Res {
    if let Err(res) = machine_user(shared, req, false).await {
        return *res;
    }
    match shared.sessions.machines().await {
        Ok(rows) => json_reply(200, json!({ "machines": rows })),
        Err(why) => start_error(why),
    }
}

async fn machine_code(shared: &Arc<Shared>, req: &Request<Incoming>) -> Res {
    if let Err(res) = machine_user(shared, req, true).await {
        return *res;
    }
    match shared.sessions.machine_code().await {
        Ok(code) => json_reply(200, serde_json::to_value(code).unwrap_or_default()),
        Err(why) => start_error(why),
    }
}

async fn machine_revoke(shared: &Arc<Shared>, req: &Request<Incoming>, id: &str) -> Res {
    if let Err(res) = machine_user(shared, req, true).await {
        return *res;
    }
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return error(404, "no such route");
    }
    match shared.sessions.machine_revoke(id).await {
        Ok(()) => reply(204, "application/json", Bytes::new()),
        Err(why) => start_error(why),
    }
}

async fn machine_folders(shared: &Arc<Shared>, req: &Request<Incoming>) -> Res {
    if let Err(res) = machine_user(shared, req, false).await {
        return *res;
    }
    let query = query_pairs(req.uri().query());
    let Some(machine) = query["machine"]
        .as_str()
        .filter(|m| !m.is_empty() && m.len() <= 64)
    else {
        return error(400, "give `?machine=<id>`");
    };
    let under = query["path"]
        .as_str()
        .or_else(|| query["under"].as_str())
        .filter(|u| !u.trim().is_empty() && u.len() <= 4096);
    match shared.sessions.machine_folders(machine, under).await {
        Ok(folders) => json_reply(200, serde_json::to_value(folders).unwrap_or_default()),
        Err(why) => start_error(why),
    }
}

#[derive(Deserialize)]
struct MachinePairBody {
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    os: String,
}

/// The connector trades a code for its token. Not a browser, so there is no cookie and no `Origin`;
/// guessing is limited like `/api/pair`.
async fn machine_pair(shared: &Arc<Shared>, peer: IpAddr, req: Request<Incoming>) -> Res {
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<MachinePairBody>(&bytes) else {
        return error(400, "send {\"code\": \"…\", \"name\": \"…\"}");
    };
    if !shared.auth.machine_open(peer) {
        let mut res = error(429, "too many attempts: wait a minute");
        res.headers_mut().insert(RETRY_AFTER, value("60"));
        return res;
    }
    let name: String = wanted.name.chars().take(64).collect();
    let os: String = wanted.os.chars().take(32).collect();
    match shared.sessions.machine_pair(&wanted.code, &name, &os).await {
        Ok(paired) => json_reply(200, serde_json::to_value(paired).unwrap_or_default()),
        Err(StartError::Invalid(_)) => {
            shared.auth.machine_failed(peer);
            error(
                401,
                "that code does not work: it was used, it expired, or it is wrong",
            )
        }
        Err(why) => start_error(why),
    }
}

/// The connector's WebSocket: a machine token as `Authorization: Bearer`, no cookie, no `Origin`.
async fn machine_socket(shared: &Arc<Shared>, req: &mut Request<Incoming>) -> Res {
    let Some(token) = header(req, "authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim().to_string())
    else {
        return error(
            401,
            "a machine connects with `Authorization: Bearer <machine token>`",
        );
    };
    let wants = |name: &str, wanted: &str| {
        header(req, name).is_some_and(|v| v.split(',').any(|part| part.trim().eq_ignore_ascii_case(wanted)))
    };
    let Some(key) = header(req, "sec-websocket-key").map(str::to_string) else {
        return error(400, "this route is a WebSocket");
    };
    if !wants("upgrade", "websocket")
        || !wants("connection", "upgrade")
        || header(req, "sec-websocket-version") != Some("13")
    {
        return error(400, "this route is a WebSocket (version 13)");
    }
    let link = match shared.sessions.machine_attach(&token).await {
        Ok(link) => link,
        Err(StartError::Invalid(_)) => return error(401, "that machine is not paired, or was revoked"),
        Err(why) => return start_error(why),
    };
    let accept = derive_accept_key(key.as_bytes());
    let upgraded = hyper::upgrade::on(&mut *req);
    let shared = shared.clone();
    tokio::spawn(async move {
        let Ok(upgraded) = upgraded.await else { return };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MESSAGE_LIMIT))
            .max_frame_size(Some(MESSAGE_LIMIT));
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await;
        ws::machine(shared, socket, link).await;
    });
    let mut res = Response::new(Full::default());
    *res.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = res.headers_mut();
    headers.insert(UPGRADE, value("websocket"));
    headers.insert(CONNECTION, value("Upgrade"));
    headers.insert("sec-websocket-accept", value(&accept));
    res
}

/// `terminal`: the socket carries a shell (`/api/term/`), which only a device the grants allow may open.
async fn socket(
    shared: &Arc<Shared>,
    place: Arc<Place>,
    peer: IpAddr,
    req: &mut Request<Incoming>,
    id: &str,
    terminal: bool,
    project: bool,
) -> Res {
    // A browser always sends `Origin` on an upgrade; with accounts one without it is refused.
    if shared.accounts.is_some() && header(req, ORIGIN).is_none() {
        return error(403, "a WebSocket must say where it comes from (`Origin`)");
    }
    let device = match authenticate(shared, req, true).await {
        Ok(device) => device.map(|(_, device)| device),
        Err(res) => return *res,
    };
    let mut size = (24, 80);
    let mut shell = String::new();
    if terminal {
        if let Some(device) = &device
            && let Err(why) = crate::policy::terminal_allowed(device.access, shared.grants)
        {
            return error(403, &why);
        }
        if !shared.sessions.can_terminal() {
            return error(404, "this server has no terminals");
        }
        let query = req.uri().query().unwrap_or_default();
        let number = |name: &str, default: u16| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                .and_then(|n| n.parse::<u16>().ok())
                .map_or(default, |n| n.clamp(1, 500))
        };
        size = (number("rows", 24), number("cols", 80));
        if let Some(named) = query.split('&').find_map(|pair| pair.strip_prefix("shell=")) {
            if !crate::term::valid_shell(named) {
                return error(400, "`shell` is one to eight letters, digits, `-` or `_`");
            }
            shell = named.to_string();
        }
    }
    let wants = |name: &str, wanted: &str| {
        header(req, name).is_some_and(|v| v.split(',').any(|part| part.trim().eq_ignore_ascii_case(wanted)))
    };
    let Some(key) = header(req, "sec-websocket-key").map(str::to_string) else {
        return error(400, "this route is a WebSocket");
    };
    if !wants("upgrade", "websocket")
        || !wants("connection", "upgrade")
        || header(req, "sec-websocket-version") != Some("13")
    {
        return error(400, "this route is a WebSocket (version 13)");
    }
    let accept = derive_accept_key(key.as_bytes());
    let upgraded = hyper::upgrade::on(&mut *req);
    let (shared, id) = (shared.clone(), id.to_string());
    tokio::spawn(async move {
        // Keeps the connection's places for as long as the socket is open.
        let _place = place;
        let Ok(upgraded) = upgraded.await else { return };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MESSAGE_LIMIT))
            .max_frame_size(Some(MESSAGE_LIMIT));
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await;
        if terminal {
            let open = crate::term::Open { size, shell, project };
            crate::term::run(shared, socket, device, id, open, peer).await;
        } else {
            ws::run(shared, socket, device, id).await;
        }
    });
    let mut res = Response::new(Full::default());
    *res.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = res.headers_mut();
    headers.insert(UPGRADE, value("websocket"));
    headers.insert(CONNECTION, value("Upgrade"));
    headers.insert("sec-websocket-accept", value(&accept));
    res
}
/// An empty answer that also removes the sign-in cookie.
fn cleared(shared: &Shared) -> Res {
    let mut res = reply(204, "application/json", Bytes::new());
    res.headers_mut().insert(
        SET_COOKIE,
        value(&format!(
            "{}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0",
            shared.cookie_name()
        )),
    );
    res
}

#[derive(Deserialize)]
struct LoginBody {
    user: String,
    password: String,
    #[serde(default)]
    totp: Option<String>,
    /// A recovery code, typed in place of the code of the app.
    #[serde(default)]
    recovery: Option<String>,
    #[serde(default)]
    bearer: bool,
}

#[derive(Deserialize)]
struct PasswordBody {
    old: String,
    new: String,
}

async fn login(shared: &Arc<Shared>, client: IpAddr, forwarded_https: bool, req: Request<Incoming>) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    let host = header(&req, HOST).unwrap_or_default().to_ascii_lowercase();
    let secure = shared.secure(&host, forwarded_https);
    let agent = header(&req, "user-agent").unwrap_or_default().to_string();
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<LoginBody>(&bytes) else {
        return error(400, "send {\"user\": \"…\", \"password\": \"…\"}");
    };
    let signed = accounts
        .sign_in(
            &wanted.user,
            &wanted.password,
            wanted
                .totp
                .as_deref()
                .filter(|c| !c.trim().is_empty())
                .or(wanted.recovery.as_deref().filter(|c| !c.trim().is_empty())),
            client,
            &agent,
        )
        .await;
    match signed {
        Ok(signed) => {
            let seconds = signed
                .session
                .expires
                .duration_since(shared.auth.now())
                .map(|left| left.as_secs())
                .unwrap_or_default();
            let mut answer = json!({
                "user": accounts.user(),
                "expires": rfc3339(signed.session.expires),
            });
            if wanted.bearer {
                answer["token"] = Value::String(signed.token);
                return json_reply(200, answer);
            }
            let mut res = json_reply(200, answer);
            res.headers_mut().insert(
                SET_COOKIE,
                value(&session_cookie(shared, &signed.token, seconds, secure)),
            );
            res
        }
        Err(SignInError::Wrong) => error(401, "the user name or the password is wrong"),
        Err(SignInError::NeedsTotp) => json_reply(
            401,
            json!({ "error": "enter the code of your authenticator app", "needs_totp": true }),
        ),
        Err(SignInError::NoAccount) => json_reply(
            409,
            json!({
                "error": "there is no account yet: start the server with AZAZEL_ADMIN_USER and AZAZEL_ADMIN_PASSWORD (or AZAZEL_ADMIN_PASSWORD_FILE) set",
                "no_account": true,
            }),
        ),
        Err(SignInError::Limited { retry_after }) => {
            let seconds = retry_after.as_secs().max(1);
            let mut res = error(429, &format!("too many attempts: wait {seconds} seconds"));
            res.headers_mut().insert(RETRY_AFTER, value(&seconds.to_string()));
            res
        }
        Err(SignInError::Failed(why)) => error(500, &why),
    }
}

async fn account_info(shared: &Shared, req: &Request<Incoming>) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    match signed_in(shared, req, false).await {
        Ok((_, me)) => {
            let (user, totp) = tokio::task::spawn_blocking(move || (accounts.user(), accounts.has_totp()))
                .await
                .unwrap_or_default();
            json_reply(200, json!({ "user": user, "session": me.id, "totp": totp }))
        }
        Err(res) => *res,
    }
}

/// Whether the account exists, read on a blocking thread.
async fn setup_exists(shared: &Shared) -> bool {
    let Some(accounts) = shared.accounts.clone() else {
        return false;
    };
    tokio::task::spawn_blocking(move || accounts.exists())
        .await
        .unwrap_or_default()
}

async fn change_password(
    shared: &Arc<Shared>,
    client: IpAddr,
    forwarded_https: bool,
    req: Request<Incoming>,
) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    if let Err(res) = signed_in(shared, &req, true).await {
        return *res;
    }
    let agent = header(&req, "user-agent").unwrap_or_default().to_string();
    let secure = shared.secure(
        &header(&req, HOST).unwrap_or_default().to_ascii_lowercase(),
        forwarded_https,
    );
    let (_, cookie) = token(shared, &req).unzip();
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<PasswordBody>(&bytes) else {
        return error(400, "send {\"old\": \"…\", \"new\": \"…\"}");
    };
    match accounts
        .set_password(client, &agent, &wanted.old, &wanted.new)
        .await
    {
        Ok(signed) => {
            // Every session ended, this one too: the caller gets a new token, as a cookie when the
            // request came on one and in the body when it came with a bearer token.
            let mut answer = json_reply(200, json!({ "expires": rfc3339(signed.session.expires) }));
            if cookie == Some(true) {
                let seconds = signed
                    .session
                    .expires
                    .duration_since(shared.auth.now())
                    .map(|left| left.as_secs())
                    .unwrap_or_default();
                answer.headers_mut().insert(
                    SET_COOKIE,
                    value(&session_cookie(shared, &signed.token, seconds, secure)),
                );
            } else {
                *answer.body_mut() = Full::new(Bytes::from(
                    json!({ "expires": rfc3339(signed.session.expires), "token": signed.token }).to_string(),
                ));
            }
            answer
        }
        Err(AccountError::Invalid(why)) => error(400, &why),
        Err(AccountError::Limited { retry_after }) => {
            let seconds = retry_after.as_secs().max(1);
            let mut res = error(429, &format!("too many attempts: wait {seconds} seconds"));
            res.headers_mut().insert(RETRY_AFTER, value(&seconds.to_string()));
            res
        }
        // Not 401: the page takes that for being signed out.
        Err(AccountError::Wrong) => error(403, "that is not the current password"),
        Err(AccountError::Failed(why)) => error(500, &why),
    }
}

fn limited_reply(retry_after: std::time::Duration) -> Res {
    let seconds = retry_after.as_secs().max(1);
    let mut res = error(429, &format!("too many attempts: wait {seconds} seconds"));
    res.headers_mut().insert(RETRY_AFTER, value(&seconds.to_string()));
    res
}

/// `POST /api/account/totp`: a new secret, as text and as a QR code; not in force until confirmed.
async fn totp_start(shared: &Arc<Shared>, client: IpAddr, req: Request<Incoming>) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    if let Err(res) = signed_in(shared, &req, true).await {
        return *res;
    }
    let agent = header(&req, "user-agent").unwrap_or_default().to_string();
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<StopBody>(&bytes) else {
        return error(400, "send {\"password\": \"…\"}");
    };
    match accounts.totp_start(client, &agent, &wanted.password).await {
        Ok(secret) => {
            let user = accounts.user().unwrap_or_default();
            let uri = crate::totp::uri(&secret, &user);
            json_reply(
                200,
                json!({
                    "secret": crate::totp::base32(&secret),
                    "uri": uri,
                    "qr": crate::qr::qr_matrix(&uri),
                }),
            )
        }
        Err(AccountError::Invalid(why)) => error(409, &why),
        Err(AccountError::Limited { retry_after }) => limited_reply(retry_after),
        // Not 401: the page takes that for being signed out.
        Err(AccountError::Wrong) => error(403, "that is not the current password"),
        Err(e) => error(500, &e.to_string()),
    }
}

#[derive(Deserialize)]
struct CodeBody {
    code: String,
}

#[derive(Deserialize)]
struct StopBody {
    password: String,
    #[serde(default)]
    code: String,
}

async fn totp_confirm(shared: &Arc<Shared>, client: IpAddr, req: Request<Incoming>) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    let me = match signed_in(shared, &req, true).await {
        Ok((_, me)) => me,
        Err(res) => return *res,
    };
    let agent = header(&req, "user-agent").unwrap_or_default().to_string();
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<CodeBody>(&bytes) else {
        return error(400, "send {\"code\": \"…\"}");
    };
    match accounts.totp_confirm(client, &agent, &wanted.code, &me.id).await {
        Ok(codes) => json_reply(200, json!({ "recovery": codes })),
        Err(AccountError::Invalid(why)) => error(400, &why),
        Err(AccountError::Limited { retry_after }) => limited_reply(retry_after),
        Err(e) => error(500, &e.to_string()),
    }
}

async fn totp_stop(shared: &Arc<Shared>, client: IpAddr, req: Request<Incoming>) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    let me = match signed_in(shared, &req, true).await {
        Ok((_, me)) => me,
        Err(res) => return *res,
    };
    let agent = header(&req, "user-agent").unwrap_or_default().to_string();
    let bytes = match body(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let Ok(wanted) = serde_json::from_slice::<StopBody>(&bytes) else {
        return error(400, "send {\"password\": \"…\", \"code\": \"…\"}");
    };
    match accounts
        .totp_stop(client, &agent, &wanted.password, &wanted.code, &me.id)
        .await
    {
        Ok(()) => reply(204, "application/json", Bytes::new()),
        Err(AccountError::Limited { retry_after }) => limited_reply(retry_after),
        // Not 401: the page takes that for being signed out.
        Err(AccountError::Invalid(why)) => error(400, &why),
        Err(AccountError::Wrong) => error(403, "that is not the current password"),
        Err(e) => error(500, &e.to_string()),
    }
}

async fn account_sessions(shared: &Shared, req: &Request<Incoming>) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    let (_, me) = match signed_in(shared, req, false).await {
        Ok(found) => found,
        Err(res) => return *res,
    };
    let store = accounts.clone();
    let listed = tokio::task::spawn_blocking(move || (store.sessions(), store.history()))
        .await
        .unwrap_or_default();
    let (listed, recent) = listed;
    let sessions: Vec<Value> = listed
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "created": rfc3339(s.created),
                "last_used": rfc3339(s.last_used),
                "expires": rfc3339(s.expires),
                "agent": s.agent,
                "address": s.address,
                "current": s.id == me.id,
            })
        })
        .collect();
    let history: Vec<Value> = recent
        .iter()
        .map(|h| {
            json!({
                "at": rfc3339(h.at),
                "ok": h.ok,
                "address": h.address,
                "agent": h.agent,
                "why": h.why,
            })
        })
        .collect();
    json_reply(200, json!({ "sessions": sessions, "history": history }))
}

/// `DELETE /api/account/sessions` (every session, this one too) or `.../<id>`.
async fn revoke_sessions(shared: &Shared, req: &Request<Incoming>, id: Option<&str>) -> Res {
    let Some(accounts) = shared.accounts.clone() else {
        return error(404, "no such route");
    };
    if let Err(res) = signed_in(shared, req, true).await {
        return *res;
    }
    if let Some(push) = &shared.push {
        match id {
            Some(id) => push.unsubscribe(id),
            None => push.clear(),
        }
    }
    let id = id.map(str::to_string);
    let done = tokio::task::spawn_blocking(move || match id {
        None => accounts.revoke_all().map(|()| None),
        Some(id) => accounts.revoke(&id).map(Some),
    })
    .await;
    match done.unwrap_or_else(|e| Err(std::io::Error::other(e))) {
        Ok(None) => cleared(shared),
        Ok(Some(true)) => reply(204, "application/json", Bytes::new()),
        Ok(Some(false)) => error(404, "no such session"),
        Err(e) => error(500, &e.to_string()),
    }
}
