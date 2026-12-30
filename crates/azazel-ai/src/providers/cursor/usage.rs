//! What a Cursor account has used: the dashboard's usage summary, or the request counts of
//! older plans. Neither endpoint is documented.

use std::time::Duration;

use serde_json::Value;

use crate::credentials::{Credentials, now_ms};
use crate::limits::{REJECTED, Window};
use crate::oauth::map::claims;
use crate::providers::presets::ProviderConfig;
use crate::providers::usage::{Login, UsageReport, unix_seconds};

const TIMEOUT: Duration = Duration::from_secs(10);
const API: &str = "https://api2.cursor.sh";
const DASHBOARD: &str = "https://cursor.com";

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|number: &f64| number.is_finite())
}

/// Unix seconds from milliseconds or an ISO date.
fn time(value: &Value) -> Option<u64> {
    match number(value) {
        Some(ms) => (ms > 0.0).then(|| (ms / 1000.0) as u64),
        None => unix_seconds(value.as_str()?),
    }
}

fn window(name: &str, used: f64, resets_at: Option<u64>) -> Window {
    let used = used.max(0.0) as f32;
    Window {
        name: name.to_string(),
        used: used.min(1.0),
        resets_at,
        status: if used >= 1.0 { REJECTED } else { "allowed" }.to_string(),
        scope: None,
    }
}

/// The share used of a bucket counted in cents.
fn spent(bucket: &Value) -> Option<f64> {
    if bucket["enabled"].as_bool() == Some(false) {
        return None;
    }
    let limit = number(&bucket["limit"]).filter(|limit| *limit > 0.0)?;
    let remaining = number(&bucket["remaining"]).map(|left| (limit - left).max(0.0));
    let used = match (number(&bucket["used"]), remaining) {
        (Some(used), _) if used > 0.0 => used,
        (_, Some(used)) if used > 0.0 => used,
        (used, _) => used?,
    };
    Some(used / limit)
}

/// The windows of `GET /api/usage-summary`. `weekly_reset` is when the pool of a unified
/// (Grok) subscription fills again, which the summary does not say.
fn summary_windows(body: &Value, weekly_reset: Option<u64>) -> Vec<Window> {
    let individual = &body["individualUsage"];
    let plan = &individual["plan"];
    let mut windows = Vec::new();
    let resets = ["billingCycleEnd", "endOfMonth", "resetsAt", "nextReset"]
        .iter()
        .find_map(|key| time(&body[*key]));
    let extra = |resets| spent(&individual["onDemand"]).map(|used| window("overage", used, resets));
    if unified(body) {
        if plan["enabled"].as_bool() != Some(false) {
            let percent = number(&plan["totalPercentUsed"]).map(|percent| percent / 100.0);
            if let Some(used) = percent.into_iter().chain(spent(plan)).reduce(f64::max) {
                windows.push(window("7d", used, weekly_reset));
            }
        }
        // Prepaid credit, which no calendar resets.
        windows.extend(extra(None));
    } else if let Some(used) = spent(&individual["overall"]) {
        windows.push(window("30d", used, resets));
        windows.extend(extra(resets));
    } else {
        if plan["enabled"].as_bool() != Some(false) {
            for (field, name) in [("autoPercentUsed", "30d-cursor"), ("apiPercentUsed", "30d-other")] {
                if let Some(percent) = number(&plan[field]) {
                    windows.push(window(name, percent / 100.0, resets));
                }
            }
        }
        windows.extend(extra(resets));
    }
    // The pools serve different models, and a `rejected` window stops every request on the
    // account. So none says that while another has room: Cursor refuses what it must by itself.
    // shortcut: no window is scoped to the models it serves; upgrade when Cursor names them
    if windows.iter().any(|window| window.used < 1.0) {
        for window in windows.iter_mut().filter(|window| window.name != "overage") {
            window.status = "allowed".to_string();
        }
    }
    windows
}

fn unified(body: &Value) -> bool {
    body["membershipType"]
        .as_str()
        .is_some_and(|kind| kind.starts_with("unified_"))
}

/// The request count of `GET /auth/usage`, for the plans that cap requests.
fn request_windows(body: &Value) -> Vec<Window> {
    body.as_object()
        .into_iter()
        .flatten()
        .find_map(|(_, bucket)| {
            let limit = number(&bucket["maxRequestUsage"]).filter(|limit| *limit > 0.0)?;
            let used = number(&bucket["numRequests"])?;
            Some(window("30d", used / limit, None))
        })
        .into_iter()
        .collect()
}

/// The cookie the dashboard takes: the user's id and the access token.
fn session_cookie(access: &str) -> Option<String> {
    let subject = claims(access)?["sub"].as_str()?.trim().to_string();
    let user = subject.rsplit('|').next().filter(|user| !user.is_empty())?;
    let encoded: String = format!("{user}::{access}")
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect();
    Some(format!("WorkosCursorSessionToken={encoded}"))
}

/// The JSON a request is answered with; `None` for a failure, and the status it failed with.
async fn json(request: reqwest::RequestBuilder) -> Result<Value, Option<u16>> {
    let response = request.timeout(TIMEOUT).send().await.map_err(|_| None)?;
    let status = response.status();
    if !status.is_success() {
        return Err(Some(status.as_u16()));
    }
    response.json().await.map_err(|_| None)
}

/// Asks what `account` has used; see [`crate::providers::usage::fetch`].
pub(crate) async fn fetch(
    client: &reqwest::Client,
    provider: &ProviderConfig,
    credentials: &Credentials,
    account: &str,
    renew: bool,
) -> Result<UsageReport, String> {
    let login = Login::of(provider, credentials, account, renew).await?;
    let base = provider.base_url.trim_end_matches('/');
    // An address of the user's own stands for the dashboard as well, so that the session
    // cookie never goes anywhere the configuration did not send the token.
    let dashboard = if base == API { DASHBOARD } else { base };
    let mut windows = Vec::new();
    let mut plan = None;
    let mut refused = None;
    if let Some(cookie) = session_cookie(&login.access) {
        let request = client
            .get(format!("{dashboard}/api/usage-summary"))
            .header("accept", "application/json")
            .header("cookie", cookie);
        match json(request).await {
            Ok(body) => {
                let mut weekly_reset = None;
                if unified(&body) {
                    let request = login
                        .on(client.post(format!("{base}/aiserver.v1.DashboardService/GetPlanInfo")))
                        .header("connect-protocol-version", "1")
                        .header("content-type", "application/json")
                        .body("{}");
                    if let Ok(info) = json(request).await {
                        weekly_reset = time(&info["planInfo"]["includedUsageResetsAt"]);
                    }
                }
                plan = body["membershipType"].as_str().map(str::to_string);
                windows = summary_windows(&body, weekly_reset);
            }
            Err(status) => refused = status,
        }
    }
    if windows.is_empty() {
        match json(login.on(client.get(format!("{base}/auth/usage")))).await {
            Ok(body) => windows = request_windows(&body),
            Err(status) => refused = status.or(refused),
        }
    }
    if windows.is_empty() {
        return Err(match refused {
            Some(401 | 403) => "cursor refused the login when asked for its usage: sign in again".to_string(),
            _ => "cursor sent no usable usage data".to_string(),
        });
    }
    let now = now_ms() / 1000;
    credentials
        .limits()
        .record_report(super::ID, account, &windows, now);
    Ok(UsageReport {
        provider: super::ID.to_string(),
        account: account.to_string(),
        plan,
        windows,
        extra_usage: None,
        spend: None,
        resets: Vec::new(),
        resets_asked_at: None,
        fetched_at: now,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn told(windows: &[Window]) -> Vec<(&str, f32, Option<u64>, &str)> {
        windows
            .iter()
            .map(|w| (w.name.as_str(), w.used, w.resets_at, w.status.as_str()))
            .collect()
    }

    #[test]
    fn a_unified_subscription_has_a_weekly_pool_and_prepaid_credit() {
        let body = json!({
            "membershipType": "unified_pro",
            "billingCycleEnd": "2027-01-01T00:00:00Z",
            "individualUsage": {
                "plan": {"enabled": true, "used": 500, "limit": 2000, "totalPercentUsed": 40},
                "onDemand": {"enabled": true, "used": 300, "limit": 300},
            },
        });
        assert_eq!(
            told(&summary_windows(&body, Some(1_800_000_000))),
            [
                ("7d", 0.4, Some(1_800_000_000), "allowed"),
                ("overage", 1.0, None, "rejected"),
            ]
        );
    }

    #[test]
    fn a_legacy_plan_has_two_monthly_pools() {
        let body = json!({
            "membershipType": "pro",
            "billingCycleEnd": "1800000000000",
            "individualUsage": {
                "plan": {"enabled": true, "autoPercentUsed": 25, "apiPercentUsed": 100},
                "onDemand": {"enabled": false, "used": 0, "limit": null},
            },
        });
        assert_eq!(
            told(&summary_windows(&body, None)),
            [
                ("30d-cursor", 0.25, Some(1_800_000_000), "allowed"),
                ("30d-other", 1.0, Some(1_800_000_000), "allowed"),
            ]
        );
        let counted = json!({"gpt-4": {"numRequests": 50, "maxRequestUsage": 500}, "startOfMonth": "x"});
        assert_eq!(told(&request_windows(&counted)), [("30d", 0.1, None, "allowed")]);
    }

    #[test]
    fn the_cookie_names_the_user_behind_the_provider_prefix() {
        // {"sub":"auth0|user_1"}
        let token = "e30.eyJzdWIiOiJhdXRoMHx1c2VyXzEifQ.sig";
        assert_eq!(
            session_cookie(token),
            Some(format!("WorkosCursorSessionToken=user_1%3A%3A{token}"))
        );
    }
}
