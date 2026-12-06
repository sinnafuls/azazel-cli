//! The device authorisation flow (RFC 8628): the user enters a short code on another page while
//! this side asks the token endpoint whether they have finished.

use std::time::Duration;

use serde::Deserialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    BodyKind, Call, LoginUi, OAuthError, OAuthSettings, Tokens, code_params, fill, post, read_answer,
    token_request,
};

/// How much longer to wait between requests each time the server says `slow_down`.
pub const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
pub(super) const DEFAULT_INTERVAL_SECS: u64 = 5;
pub(super) const DEFAULT_EXPIRES_SECS: u64 = 900;
/// A provider's own numbers are not trusted: a zero interval would hammer it and a huge expiry
/// would keep a task alive for good.
const MAX_INTERVAL_SECS: u64 = 60;
const MAX_EXPIRES_SECS: u64 = 1800;

/// The wait between polls, 5 to 60 seconds. Tests of the server may lower the floor with
/// `AZAZEL_TEST_OAUTH_MIN_INTERVAL`; no other build reads it.
pub(super) fn clamp_interval(secs: u64) -> u64 {
    #[allow(unused_mut)]
    let mut floor = DEFAULT_INTERVAL_SECS;
    #[cfg(feature = "test-support")]
    if let Some(low) = std::env::var("AZAZEL_TEST_OAUTH_MIN_INTERVAL")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        floor = low;
    }
    secs.clamp(floor, MAX_INTERVAL_SECS.max(floor))
}

pub(super) fn clamp_expires(secs: u64) -> u64 {
    secs.min(MAX_EXPIRES_SECS)
}

/// The deadline `secs` from now; a sum that does not fit is the longest a code lives.
fn deadline_in(secs: u64) -> Instant {
    let now = Instant::now();
    now.checked_add(Duration::from_secs(secs))
        .unwrap_or_else(|| now + Duration::from_secs(MAX_EXPIRES_SECS))
}

const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// What the device endpoint answers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    #[serde(alias = "verification_url")]
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    /// Seconds until the codes stop working.
    pub expires_in: Option<u64>,
    /// Seconds to wait between token requests.
    pub interval: Option<u64>,
}

/// Asks for a device code and the code the user enters.
pub async fn start(
    http: &reqwest::Client,
    settings: &OAuthSettings,
    device_url: &str,
) -> Result<DeviceCode, OAuthError> {
    let (client_id, client_secret) = settings.client()?;
    let mut params = vec![("client_id".to_string(), client_id)];
    if !client_secret.is_empty() {
        params.push(("client_secret".to_string(), client_secret));
    }
    let scope = settings.scopes.join(" ");
    if !scope.is_empty() {
        params.push(("scope".to_string(), scope));
    }
    let call = Call {
        url: device_url,
        body: settings.token_body,
        params,
        headers: &settings.device_headers,
    };
    let body = post(http, &call).await?;
    let mut code: DeviceCode =
        serde_json::from_value(body).map_err(|e| OAuthError::Protocol(format!("device endpoint: {e}")))?;
    code.expires_in = Some(clamp_expires(code.expires_in.unwrap_or(DEFAULT_EXPIRES_SECS)));
    code.interval = Some(clamp_interval(code.interval.unwrap_or(DEFAULT_INTERVAL_SECS)));
    Ok(code)
}

/// Asks the token endpoint until the user has finished, the codes expire or `cancel` fires.
/// `step` is added to the wait whenever the server answers `slow_down`.
pub async fn poll(
    http: &reqwest::Client,
    settings: &OAuthSettings,
    token_url: &str,
    code: &DeviceCode,
    step: Duration,
    cancel: &CancellationToken,
) -> Result<Tokens, OAuthError> {
    let (client_id, client_secret) = settings.client()?;
    let deadline = deadline_in(clamp_expires(code.expires_in.unwrap_or(DEFAULT_EXPIRES_SECS)));
    // `start` already held the provider's interval to its bounds; a caller may shorten it on purpose.
    let mut interval = Duration::from_secs(code.interval.unwrap_or(DEFAULT_INTERVAL_SECS));
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return Err(OAuthError::Cancelled),
            _ = tokio::time::sleep(interval) => {}
        }
        if Instant::now() >= deadline {
            return Err(OAuthError::TimedOut);
        }
        let mut params = vec![
            ("grant_type".to_string(), GRANT.to_string()),
            ("device_code".to_string(), code.device_code.clone()),
            ("client_id".to_string(), client_id.clone()),
        ];
        if !client_secret.is_empty() {
            params.push(("client_secret".to_string(), client_secret.clone()));
        }
        let call = Call {
            url: token_url,
            body: settings.token_body,
            params,
            headers: &settings.token_headers,
        };
        match token_request(http, &call, &settings.credential).await {
            Ok(tokens) => return Ok(tokens),
            Err(OAuthError::Refused { code, .. }) if code == "authorization_pending" => {}
            Err(OAuthError::Refused { code, .. }) if code == "slow_down" => {
                interval = interval.saturating_add(step)
            }
            Err(OAuthError::Refused { code, .. }) if code == "expired_token" => {
                return Err(OAuthError::TimedOut);
            }
            Err(other) => return Err(other),
        }
    }
}

/// What the device endpoint of a `device-auth-code` login answers.
#[derive(Debug, Deserialize)]
pub(super) struct AuthCodeDevice {
    device_auth_id: String,
    pub(super) user_code: String,
    /// Seconds between polls, as a number or as text.
    #[serde(default)]
    interval: Option<serde_json::Value>,
}

/// What its poll endpoint answers once the user has entered the code.
#[derive(Debug, Deserialize)]
struct Approved {
    authorization_code: String,
    code_verifier: String,
}

/// A `device-auth-code` login: the device endpoint hands out a code to enter on
/// `verification_url`, the poll endpoint answers 403 or 404 until the user has, and then an
/// authorisation code with its PKCE verifier, which is exchanged at `token_url` like a browser
/// login's with `redirect_uri` as its redirect.
pub(super) async fn login_auth_code(
    http: &reqwest::Client,
    settings: &OAuthSettings,
    token_url: &str,
    ui: &dyn LoginUi,
    cancel: &CancellationToken,
) -> Result<Tokens, OAuthError> {
    let device = auth_code_start(http, settings).await?;
    let page = settings.verification_url.as_deref().unwrap_or_default();
    if let Some(instructions) = &settings.instructions {
        ui.show(&fill(instructions, &[("user_code", device.user_code.as_str())]));
    }
    ui.show(&format!("Open {page} and enter the code {}", device.user_code));
    ui.open(page);
    auth_code_poll(http, settings, token_url, &device, cancel).await
}

/// Asks a `device-auth-code` server for the code the user enters.
pub(super) async fn auth_code_start(
    http: &reqwest::Client,
    settings: &OAuthSettings,
) -> Result<AuthCodeDevice, OAuthError> {
    let client = settings.client()?;
    let call = Call {
        url: &settings.device_url,
        body: BodyKind::Json,
        params: vec![("client_id".to_string(), client.0.clone())],
        headers: &settings.device_headers,
    };
    serde_json::from_value(post(http, &call).await?)
        .map_err(|e| OAuthError::Protocol(format!("device endpoint: {e}")))
}

impl AuthCodeDevice {
    pub(super) fn interval_secs(&self) -> u64 {
        self.interval
            .as_ref()
            .and_then(|value| value.as_u64().or_else(|| value.as_str()?.trim().parse().ok()))
            .map_or(DEFAULT_INTERVAL_SECS, clamp_interval)
    }
}

/// Polls until the user has entered the code, then exchanges what the server hands over.
pub(super) async fn auth_code_poll(
    http: &reqwest::Client,
    settings: &OAuthSettings,
    token_url: &str,
    device: &AuthCodeDevice,
    cancel: &CancellationToken,
) -> Result<Tokens, OAuthError> {
    let client = settings.client()?;
    let interval = Duration::from_secs(device.interval_secs());
    let deadline = deadline_in(DEFAULT_EXPIRES_SECS);
    let approved = loop {
        tokio::select! {
            _ = cancel.cancelled() => return Err(OAuthError::Cancelled),
            _ = tokio::time::sleep(interval) => {}
        }
        if Instant::now() >= deadline {
            return Err(OAuthError::TimedOut);
        }
        let mut request = http
            .post(&settings.device_poll_url)
            .header("accept", "application/json")
            .timeout(super::REQUEST_TIMEOUT)
            .json(&serde_json::json!({
                "device_auth_id": device.device_auth_id,
                "user_code": device.user_code,
            }));
        for (name, value) in &settings.device_headers {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|e| OAuthError::Network(e.to_string()))?;
        // Not entered yet.
        if matches!(response.status().as_u16(), 403 | 404) {
            continue;
        }
        let body = read_answer(response).await?;
        break serde_json::from_value::<Approved>(body)
            .map_err(|e| OAuthError::Protocol(format!("device poll endpoint: {e}")))?;
    };
    let redirect = settings.redirect_uri.as_deref().unwrap_or_default();
    let params = code_params(
        settings,
        &client,
        &approved.authorization_code,
        "",
        redirect,
        Some(&approved.code_verifier),
    );
    let call = Call {
        url: token_url,
        body: settings.token_body,
        params,
        headers: &settings.token_headers,
    };
    token_request(http, &call, &settings.credential).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_providers_numbers_are_held_to_sane_bounds() {
        assert_eq!(clamp_interval(0), 5);
        assert_eq!(clamp_interval(10_000), 60);
        assert_eq!(clamp_expires(u64::MAX), 1800);
        // A sum that overflows the clock does not panic.
        let _ = deadline_in(u64::MAX);
        assert_eq!(
            Duration::from_secs(5).saturating_add(Duration::MAX),
            Duration::MAX
        );
    }
}
