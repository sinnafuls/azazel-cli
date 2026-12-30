//! The models the account may use.

use std::time::Duration;

use super::messages;
use super::proto::{END_STREAM, Frames};
use super::run::{Connection, check, network};
use crate::catalog::ModelInfo;
use crate::error::AiError;

const PATH: &str = "/agent.v1.AgentService/GetUsableModels";
const TIMEOUT: Duration = Duration::from_secs(30);
/// The listing names no window, so these stand for it.
const CONTEXT_WINDOW: u64 = 200_000;
const MAX_OUTPUT: u32 = 64_000;

pub(super) async fn list(connection: &Connection) -> Result<Vec<ModelInfo>, AiError> {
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
