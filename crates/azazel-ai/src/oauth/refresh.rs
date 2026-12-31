//! Keeping a stored login usable: a token with little time left is exchanged for a new one, once,
//! however many requests and processes want it at the same moment.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::map::NEVER;
use super::{Call, LAST_REFRESH, OAuthError, Refusal, ask_userinfo, discover, fill, token_request};
use crate::credentials::{Credential, Credentials, lock_path, now_ms};
use crate::error::AiError;
use crate::providers::presets::ProviderConfig;

/// A token with less than this left is refreshed before it is used.
pub const REFRESH_MARGIN: Duration = Duration::from_secs(5 * 60);

/// How long a renewal waits for the lock on `auth.json`: longer than an honest renewal by another
/// process takes, which is up to three requests to the login server of 30 s each. A process that
/// holds it longer is stuck.
const LOCK_WAIT: Duration = Duration::from_secs(120);

/// What a login keeps of its last renewal (`last_refresh`): when it was tried, whether it worked
/// and, when the provider turned the refresh token down, what it said.
/// A final refusal also keeps `for`, the fingerprint of what was refused.
fn refresh_note(ok: bool, refusal: Option<(&Refusal, &str)>) -> Value {
    let mut note = serde_json::json!({ "at": now_ms(), "ok": ok });
    if let (Some((refusal, print)), Some(fields)) = (refusal, note.as_object_mut())
        && let Ok(error) = serde_json::to_value(refusal)
    {
        fields.insert("error".to_string(), error);
        if refusal.is_final() {
            fields.insert("for".to_string(), Value::from(print));
        }
    }
    note
}

/// How long a refused refresh token is left alone. A refusal that was misjudged then costs one
/// request, not a new sign-in.
const LATCH: Duration = Duration::from_secs(6 * 60 * 60);

/// A hash of what a refusal was about: the refresh token, the client and the token endpoint. A
/// changed token or configuration is a different question and is asked.
fn fingerprint(refresh: &str, client_id: &str, url: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(format!("{refresh}\0{client_id}\0{url}").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// What an answer the server gave says, for an error text: a refusal in the words it was kept
/// with, an unexpected answer by its status only (the body may be a proxy's page or hold a token).
fn why_text(error: &OAuthError, secrets: &[&str]) -> String {
    match error {
        OAuthError::Refused {
            status,
            code,
            description,
        } => Refusal::new(*status, code, description, secrets).to_string(),
        OAuthError::Protocol(text) => text.chars().take_while(|c| *c != ':').take(12).collect(),
        other => other.to_string(),
    }
}

/// The refusal that a failed renewal left in the login's note, when asking again is pointless:
/// the provider said `invalid_grant` to this very token, client and endpoint, less than [`LATCH`]
/// ago. A new sign-in replaces the login, and a renewal that works replaces the note.
fn standing_refusal(extra: &BTreeMap<String, Value>, print: &str) -> Option<Refusal> {
    let note = extra.get(LAST_REFRESH)?;
    if note.get("ok")?.as_bool()? || note.get("for")?.as_str()? != print {
        return None;
    }
    // A note from the future (a clock set back) counts as lapsed.
    let age = now_ms().checked_sub(note.get("at")?.as_u64()?)?;
    if u128::from(age) >= LATCH.as_millis() {
        return None;
    }
    let refusal: Refusal = serde_json::from_value(note.get("error")?.clone()).ok()?;
    refusal.is_final().then_some(refusal)
}

/// Notes on the stored login that its renewal failed, so that `azazel login --status` can say so,
/// with the provider's refusal when there was one. The token itself is left as it is. The caller
/// holds the lock on `auth.json`.
fn note_failed(
    credentials: &Credentials,
    entries: &mut BTreeMap<String, Credential>,
    key: &str,
    refusal: Option<(&Refusal, &str)>,
) {
    if let Some(Credential::OAuth { extra, .. }) = entries.get_mut(key) {
        extra.insert(LAST_REFRESH.to_string(), refresh_note(false, refusal));
        if let Err(e) = credentials.write_entries(entries) {
            tracing::warn!("could not note the failed refresh of {key}: {e}");
        }
    }
}

/// The account fields of a stored login, as a header can use them.
fn fields(extra: &BTreeMap<String, Value>) -> BTreeMap<String, String> {
    extra
        .iter()
        .filter_map(|(name, value)| match value {
            Value::String(text) => Some((name.clone(), text.clone())),
            other => other.as_i64().map(|number| (name.clone(), number.to_string())),
        })
        .collect()
}

/// The access token of the login stored under `key` and the account fields kept with it, as
/// they are: `None` when there is no login there or its token has run out (or does within
/// half a minute). Nothing is renewed.
pub(crate) fn stored_login(
    credentials: &Credentials,
    key: &str,
) -> Option<(String, BTreeMap<String, String>)> {
    match credentials.load().get(key) {
        Some(Credential::OAuth {
            access,
            expires,
            extra,
            ..
        }) if *expires > now_ms() + 30_000 => Some((access.clone(), fields(extra))),
        _ => None,
    }
}

/// What `refresh_login` found or did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renewal {
    /// The access token had more than the asked time left and was left alone. `expires` is when it
    /// runs out, in Unix milliseconds (as stored).
    NotDue { expires: u64 },
    /// The refresh token was exchanged and the new login written. `expires` is the new token's end.
    Renewed { expires: u64 },
    /// The token is inside the asked time and still works, but there is nothing to renew it
    /// with: no refresh token, or no `[oauth]` settings. It stops working at `expires`.
    CannotRenew { expires: u64 },
}

/// The access token of the login stored under `key` (an account of `provider`) and the account
/// fields kept with it, refreshed first when the token is about to expire.
pub(crate) async fn fresh_login(
    credentials: &Credentials,
    provider: &ProviderConfig,
    key: &str,
    cancel: &CancellationToken,
) -> Result<(String, BTreeMap<String, String>), AiError> {
    renew(credentials, provider, key, REFRESH_MARGIN, false, cancel)
        .await
        .map(|(access, fields, _)| (access, fields))
}

/// Renews the login stored under `key` when its access token has `within` or less left, with no
/// request to a model: what `azazel auth refresh` does. Unlike a request's renewal it never
/// answers from a token that still works: a refused or failed renewal is an error, because the
/// point of asking early is to learn that the refresh token is still good while there is time to
/// sign in again. A login that has nothing to renew with is not a failed renewal: while its token
/// works it is [`Renewal::CannotRenew`]. It takes the same lock as every other renewal and reads
/// the file again once it holds it, so it cannot race a request in this or another process.
pub async fn refresh_login(
    credentials: &Credentials,
    provider: &ProviderConfig,
    key: &str,
    within: Duration,
) -> Result<Renewal, AiError> {
    renew(
        credentials,
        provider,
        key,
        within,
        true,
        &CancellationToken::new(),
    )
    .await
    .map(|(_, _, renewal)| renewal)
}

/// `fresh_login` and `refresh_login`: `strict` is the second's refusal to fall back on a token that
/// still works.
async fn renew(
    credentials: &Credentials,
    provider: &ProviderConfig,
    key: &str,
    within: Duration,
    strict: bool,
    cancel: &CancellationToken,
) -> Result<(String, BTreeMap<String, String>, Renewal), AiError> {
    let margin = u64::try_from(within.as_millis()).unwrap_or(u64::MAX);
    if let Some(login) = usable(credentials.load().get(key), margin) {
        return Ok(login);
    }

    // One refresh at a time in this process, and the file lock keeps other processes out. Whoever
    // waited reads the file again: the one that held the lock has usually refreshed already.
    let turn = async {
        let turn = credentials.refreshing().lock_owned().await;
        credentials.lock_file().await.map(|lock| (turn, lock))
    };
    let turn = tokio::select! {
        biased;
        turn = tokio::time::timeout(LOCK_WAIT, turn) => turn,
        () = cancel.cancelled() => return Err(AiError::Aborted),
    };
    let Ok(turn) = turn else {
        // Never renewed without the lock: a refresh token used twice can sign the user out.
        return usable(credentials.load().get(key), 0)
            .filter(|_| !strict)
            .ok_or_else(|| {
                AiError::Auth(format!(
                    "gave up after {} s waiting for {}: another azazel process holds it; end that process and try again",
                    LOCK_WAIT.as_secs(),
                    lock_path(credentials.auth_file()).display()
                ))
            });
    };
    let locks = turn.map_err(|e| {
        AiError::Auth(format!(
            "could not lock {}: {e}",
            credentials.auth_file().display()
        ))
    })?;
    // A token exchange that is cut off loses a rotated refresh token, which signs the user out.
    // It runs as a task of its own, so that a caller that is dropped (a time limit, Esc) does
    // not end it, and it holds the locks until the new login is saved.
    let exchange = exchange(
        credentials.for_exchange(),
        provider.clone(),
        key.to_string(),
        margin,
        strict,
        locks,
    );
    tokio::spawn(exchange).await.map_err(|e| {
        AiError::Auth(format!(
            "the renewal of the login for {} failed: {e}",
            provider.id
        ))
    })?
}

/// The stored login when its access token is good for at least `margin` more milliseconds,
/// answered as it is: not renewed, and when it runs out.
fn usable(entry: Option<&Credential>, margin: u64) -> Option<(String, BTreeMap<String, String>, Renewal)> {
    match entry {
        Some(Credential::OAuth {
            access,
            expires,
            extra,
            ..
        }) if *expires >= NEVER || *expires > now_ms().saturating_add(margin) => Some((
            access.clone(),
            fields(extra),
            Renewal::NotDue { expires: *expires },
        )),
        _ => None,
    }
}

/// The part of [`renew`] that talks to the login server, with `auth.json` locked.
async fn exchange(
    credentials: Credentials,
    provider: ProviderConfig,
    key: String,
    margin: u64,
    strict: bool,
    (_turn, lock): (tokio::sync::OwnedMutexGuard<()>, std::fs::File),
) -> Result<(String, BTreeMap<String, String>, Renewal), AiError> {
    let id = &provider.id;
    let key = key.as_str();
    // `cause` is what the provider said when it refused the refresh token, which the person is
    // told so that a dead sign-in names its reason.
    let expired = |cause: Option<&Refusal>| {
        let (who, command) = match key
            .strip_prefix(id.as_str())
            .and_then(|rest| rest.strip_prefix('#'))
        {
            Some(label) => (
                format!("{id} (account {label})"),
                format!("azazel login {id} --as {label}"),
            ),
            None => (id.to_string(), format!("azazel login {id}")),
        };
        AiError::Auth(match cause {
            Some(refusal) => {
                format!("login for {who} was refused by the provider ({refusal}); run `{command}`")
            }
            None => format!("login for {who} has expired: run `{command}`"),
        })
    };
    let mut entries = credentials.load();
    let stored = entries.get(key);
    if let Some(login) = usable(stored, margin) {
        return Ok(login);
    }
    // What a failed renewal may fall back on: nothing when the caller asked to know.
    let still_good = usable(stored, 0).filter(|_| !strict);
    // A login with nothing to renew it with lasts as long as its token does.
    let unrenewable = || match usable(stored, 0) {
        Some((access, fields, Renewal::NotDue { expires })) if strict => {
            Ok((access, fields, Renewal::CannotRenew { expires }))
        }
        found => found.ok_or_else(|| expired(None)),
    };
    let (Some(Credential::OAuth { refresh, access, .. }), Some(settings)) = (stored, &provider.oauth) else {
        return unrenewable();
    };
    if refresh.is_empty() {
        return unrenewable();
    }
    let (refresh, access) = (refresh.clone(), access.clone());
    let (client_id, client_secret) = settings
        .client()
        .map_err(|why| AiError::Auth(format!("[providers.{id}.oauth]: {why}")))?;
    let (configured, body, headers) = settings.refresh_call();
    // What a refusal is about: it is not repeated while the token, the client and the endpoint
    // stay as they were.
    let print = fingerprint(&refresh, &client_id, configured);
    // A refresh token the provider has refused with `invalid_grant` is not sent again for a while:
    // every try is another failed request against the provider's limits. The note says why.
    if let Some(Credential::OAuth { extra, .. }) = stored
        && let Some(refusal) = standing_refusal(extra, &print)
    {
        return still_good.ok_or_else(|| expired(Some(&refusal)));
    }
    // A provider that publishes a discovery document is asked again: the token endpoint it hands
    // out can move between the login and the first refresh.
    let discovered =
        settings.discovery_url.is_some() && settings.refresh.as_ref().is_none_or(|r| r.url.is_none());
    let url = match discovered {
        true => match discover(credentials.http(), settings).await {
            Ok((token, _)) => token,
            Err(e) => {
                note_failed(&credentials, &mut entries, key, None);
                // Nothing was sent to the token endpoint: the token in hand is as good as before.
                return still_good.ok_or_else(|| {
                    AiError::Network(format!(
                        "could not reach the login server of {id}: {}",
                        why_text(&e, &[])
                    ))
                });
            }
        },
        false => configured.to_string(),
    };
    // A token endpoint that depends on what the login was told (a Snowflake account) is filled
    // from the fields kept with it.
    let held = match stored {
        Some(Credential::OAuth { extra, .. }) => fields(extra),
        _ => BTreeMap::new(),
    };
    let vars: Vec<(&str, &str)> = held.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
    let url = fill(&url, &vars);
    let mut params = vec![
        ("grant_type".to_string(), "refresh_token".to_string()),
        ("refresh_token".to_string(), refresh.clone()),
        ("client_id".to_string(), client_id.clone()),
    ];
    if !client_secret.is_empty() {
        params.push(("client_secret".to_string(), client_secret.clone()));
    }
    if let Some(extra) = &settings.refresh {
        let vars = [
            ("refresh_token", refresh.as_str()),
            ("client_id", client_id.as_str()),
        ];
        for (name, template) in &extra.params {
            params.push((name.clone(), fill(template, &vars)));
        }
    }
    let call = Call {
        url: &url,
        body,
        params,
        headers,
    };
    match token_request(credentials.http(), &call, settings.refresh_credential()).await {
        Ok(mut tokens) => {
            // The account endpoint is asked again only when the provider says a refreshed token
            // can belong to a different account or region than the one stored.
            if let Some(userinfo) = settings.refresh.as_ref().and_then(|r| r.userinfo.as_ref())
                && let Err(e) = ask_userinfo(credentials.http(), userinfo, &mut tokens).await
            {
                // The exchange worked, so the old refresh token may be spent: the new one is
                // kept. The account fields beside it may be another account's or region's, so
                // the login is stored as run out: no request sends it until a renewal has read
                // the account.
                let mut sent = vec![refresh, access, client_secret, tokens.access.clone()];
                sent.extend(tokens.refresh.clone());
                let sent: Vec<&str> = sent.iter().map(String::as_str).collect();
                let why = why_text(&e, &sent);
                tokens.expires = 0;
                let mut unread = tokens.into_credential(stored);
                if let Credential::OAuth { extra, .. } = &mut unread {
                    extra.insert(LAST_REFRESH.to_string(), refresh_note(false, None));
                }
                entries.insert(key.to_string(), unread);
                credentials.write_entries(&entries).map_err(|e| {
                    AiError::Auth(format!(
                        "could not write {}: {e}",
                        credentials.auth_file().display()
                    ))
                })?;
                // Every retry spends another token exchange, so an answer that will not change
                // by itself is not retried.
                let status = match &e {
                    OAuthError::Refused { status, .. } => *status,
                    OAuthError::Protocol(text) => text
                        .strip_prefix("HTTP ")
                        .and_then(|rest| rest.get(..3)?.parse().ok()),
                    _ => None,
                };
                return Err(match status {
                    Some(400 | 401 | 403 | 404) => AiError::Auth(format!(
                        "could not read the account of {id} ({why}); sign in again with `azazel login {id}` \
                         or check [providers.{id}.oauth]"
                    )),
                    _ => AiError::Network(format!("could not read the account of {id}: {why}")),
                });
            }
            let (access, expires) = (tokens.access.clone(), tokens.expires);
            let mut renewed = tokens.into_credential(stored);
            let mut held = BTreeMap::new();
            if let Credential::OAuth { extra, .. } = &mut renewed {
                extra.insert(LAST_REFRESH.to_string(), refresh_note(true, None));
                held = fields(extra);
            }
            let login = (access, held, Renewal::Renewed { expires });
            entries.insert(key.to_string(), renewed);
            credentials.write_entries(&entries).map_err(|e| {
                AiError::Auth(format!(
                    "could not write {}: {e}",
                    credentials.auth_file().display()
                ))
            })?;
            drop(lock);
            Ok(login)
        }
        // Whatever went wrong, the token in hand still works for a while. After that, a refresh
        // token the server no longer accepts means signing in again; anything else may pass.
        Err(why) => {
            // The server's words may echo what was sent to it: nothing of that is kept or shown.
            let sent = [refresh.as_str(), access.as_str(), client_secret.as_str()];
            let refusal = match &why {
                OAuthError::Refused {
                    status,
                    code,
                    description,
                } => Some(Refusal::new(*status, code, description, &sent)),
                _ => None,
            };
            if let Some(refusal) = &refusal {
                tracing::warn!("the refresh token of {key} was refused: {refusal}");
            }
            note_failed(
                &credentials,
                &mut entries,
                key,
                refusal.as_ref().map(|refusal| (refusal, print.as_str())),
            );
            still_good.ok_or_else(|| match &refusal {
                Some(refusal) if refusal.is_final() => expired(Some(refusal)),
                // Not a verdict on the token: the router may try again.
                // A request waits and tries again; a person asking early is told what was said.
                Some(refusal) if refusal.status == Some(429) && !strict => {
                    AiError::RateLimit { retry_after: None }
                }
                Some(refusal) if refusal.status == Some(429) => AiError::Network(format!(
                    "could not refresh the login for {id}: {refusal}"
                )),
                // Not retried and not latched: the request or the configuration may be wrong.
                Some(refusal) if matches!(refusal.status, Some(400 | 401 | 403)) => AiError::Auth(format!(
                    "the provider refused the renewal of the login for {id} ({refusal}); sign in again with                      `azazel login {id}` or check [providers.{id}.oauth]"
                )),
                _ => AiError::Network(format!(
                    "could not refresh the login for {id}: {}",
                    why_text(&why, &sent)
                )),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::types::WireApi;

    fn login(expires: u64) -> Credential {
        Credential::OAuth {
            access: "current".into(),
            refresh: "r".into(),
            expires,
            extra: BTreeMap::new(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_lock_that_is_never_let_go_is_waited_for_only_so_long() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("auth.json");
        let credentials = Credentials::new(file.clone());
        let store = |expires| {
            credentials
                .modify(|entries| drop(entries.insert("p".into(), login(expires))))
                .unwrap();
        };
        store(now_ms() + 60_000);
        let provider = ProviderConfig::new("p", WireApi::OpenAiChat, "http://localhost:9/v1");
        let held = crate::credentials::open_lock(&file).unwrap();
        let renewal =
            async |cancel: &CancellationToken| fresh_login(&credentials, &provider, "p", cancel).await;
        let never = CancellationToken::new();

        // What is only worth keeping is skipped rather than waited for.
        assert!(credentials.set_login_field("p", "project", "x").is_err());

        // A token that still works is used.
        assert_eq!(renewal(&never).await.unwrap().0, "current");

        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(renewal(&cancel).await.unwrap_err(), AiError::Aborted);

        drop(held);
        store(1);
        let held = crate::credentials::open_lock(&file).unwrap();
        // Without a limit this would wait for ever; the clock is the test's own.
        let gave_up = tokio::time::timeout(LOCK_WAIT + LOCK_WAIT, renewal(&never)).await;
        let error = gave_up.expect("the wait has an end").unwrap_err();
        assert!(
            matches!(&error, AiError::Auth(why) if why.contains("auth.json.lock")),
            "{error}"
        );

        // Nothing that gave up takes the lock afterwards.
        drop(held);
        assert!(crate::credentials::open_lock(&file).unwrap().unlock().is_ok());
    }

    /// The fingerprint is kept in `auth.json`: a change of it forgets every standing refusal.
    #[test]
    fn the_fingerprint_is_the_hash_of_its_parts_with_a_nul_between() {
        let expected: String = Sha256::digest(b"a\0b\0c")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(super::fingerprint("a", "b", "c"), expected);
    }
}
