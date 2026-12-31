//! The models of the account, and which of them its plan leaves out.

use std::time::Duration;

use serde_json::Value;

use super::messages;
use super::proto::{END_STREAM, Frames};
use super::run::{Connection, check, network};
use crate::catalog::ModelInfo;
use crate::error::AiError;

const PATH: &str = "/agent.v1.AgentService/GetUsableModels";
const TIMEOUT: Duration = Duration::from_secs(30);
const PLAN_TIMEOUT: Duration = Duration::from_secs(10);
/// The listing names no window, so these stand for it.
const CONTEXT_WINDOW: u64 = 200_000;
const MAX_OUTPUT: u32 = 64_000;

/// Cursor lists every model it has, whatever the plan. This is the list with those marked that
/// the plan does not include.
pub(super) async fn list(connection: &Connection) -> Result<Vec<ModelInfo>, AiError> {
    let (models, info, period) = tokio::join!(
        usable(connection),
        dashboard(connection, "GetPlanInfo"),
        dashboard(connection, "GetCurrentPeriodUsage"),
    );
    let mut models = models?;
    if let (Some(info), Some(period)) = (info, period) {
        mark(&mut models, &info, &period);
    }
    Ok(models)
}

/// What the account's dashboard answers; `None` when it does not, as the list is good without it.
async fn dashboard(connection: &Connection, method: &str) -> Option<Value> {
    let path = format!("/aiserver.v1.DashboardService/{method}");
    let request = connection.post(&path, "application/json", b"{}".to_vec());
    let response = request.timeout(PLAN_TIMEOUT).send().await.ok()?;
    response.error_for_status().ok()?.json().await.ok()
}

/// Marks the models the plan does not include. Only a merged plan (one allowance, for the models
/// it names) leaves any out, and only while there is no credit to pay for the others; whatever
/// is not known marks nothing.
fn mark(models: &mut [ModelInfo], info: &Value, period: &Value) {
    let included: Vec<&str> = period["autoBucketModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let credit = [
        "individualLimit",
        "individualRemaining",
        "pooledLimit",
        "pooledRemaining",
    ]
    .iter()
    .any(|field| {
        let value = &period["spendLimitUsage"][*field];
        let number = value.as_f64().or_else(|| value.as_str()?.parse().ok());
        number.is_some_and(|number| number > 0.0)
    });
    if info["isMerged"] != true || included.is_empty() || credit {
        return;
    }
    let reason = match info["planInfo"]["planName"].as_str().map(str::trim) {
        Some(plan) if !plan.is_empty() => format!("not included in your {plan} plan"),
        _ => "not included in your plan".to_string(),
    };
    for model in models {
        if !included.contains(&model.id.as_str()) {
            model.unavailable = Some(reason.clone());
        }
    }
}

async fn usable(connection: &Connection) -> Result<Vec<ModelInfo>, AiError> {
    let response = connection
        .post(PATH, "application/proto", Vec::new())
        .header("x-request-id", super::request::uuid())
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(network)?;
    let body = check(response).await?.bytes().await.map_err(network)?;
    let unreadable = || AiError::Network("cursor sent a model list that cannot be read".to_string());
    // A message never starts with a zero byte, so one that does is in Connect's envelope.
    let message = match body.first() {
        Some(0 | 1) => {
            let mut frames = Frames::default();
            frames.push(&body);
            loop {
                match frames.pop().map_err(|_| unreadable())? {
                    Some((flags, payload)) if flags & END_STREAM == 0 => break payload,
                    Some(_) => {}
                    None => return Err(unreadable()),
                }
            }
        }
        _ => body.to_vec(),
    };
    Ok(messages::usable_models(&message)
        .map_err(|_| unreadable())?
        .into_iter()
        .filter(|(id, _)| !id.is_empty())
        .map(|(id, name)| ModelInfo {
            name: Some(name).filter(|name| !name.is_empty()),
            context_window: CONTEXT_WINDOW,
            max_output: MAX_OUTPUT,
            limits_unknown: false,
            ..ModelInfo::unknown(super::ID, &id)
        })
        .collect())
}
