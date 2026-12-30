#![allow(clippy::unwrap_used)]

//! The integration tests of the crate, one program for all of them.

use std::time::Duration;

mod cursor;
mod hosted_search;
mod http_provider;
mod oauth;
mod provider_wires;
mod sign_ins;
mod stall;
mod wire_anthropic;
mod wire_google;
mod wire_ollama;
mod wire_openai_chat;
mod wire_openai_responses;

/// Runs `flow` with tokio's clock at about five times its pace, so that the wait before each poll
/// of a device sign-in (5 seconds at the least) does not take that long. The clock is stepped
/// while it runs, not paused: a paused one would jump over the request timeouts whenever an answer
/// is still on its way. At this pace a request still has about 6 real seconds before it times out.
pub async fn hurried<T>(flow: impl Future<Output = T>) -> T {
    tokio::pin!(flow);
    loop {
        tokio::select! {
            biased;
            done = &mut flow => return done,
            _ = tokio::time::sleep(Duration::from_millis(25)) => {
                tokio::time::pause();
                tokio::time::advance(Duration::from_millis(100)).await;
                tokio::time::resume();
            }
        }
    }
}
