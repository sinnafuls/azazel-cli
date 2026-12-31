//! Cursor (`cursor`): the models of a Cursor or Grok Build plan, reached through Cursor's agent
//! protocol (Connect and protobuf) rather than an HTTP model API. The model is offered the
//! caller's tools; a call it makes ends the reply, and the result goes with the next request.

mod messages;
mod models;
mod proto;
mod request;
mod run;
pub(crate) mod usage;

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::catalog::ModelInfo;
use crate::credentials::{Auth, Credentials};
use crate::error::AiError;
use crate::provider::Provider;
use crate::providers::http::prepare;
use crate::providers::presets::{Discovery, ProviderConfig};
use crate::stall::{StallLimits, Watchdog};
use crate::stream::EventStream;
use crate::types::{Request, WireApi};
use crate::wire::normalize::Target;

/// The id of the provider.
pub const ID: &str = "cursor";

pub struct CursorProvider {
    config: ProviderConfig,
    client: reqwest::Client,
    credentials: Arc<Credentials>,
    declared: Vec<ModelInfo>,
    stall: StallLimits,
}

impl CursorProvider {
    /// `declared` are the models the configuration names, listed whatever Cursor reports.
    pub fn new(
        config: ProviderConfig,
        client: reqwest::Client,
        credentials: Arc<Credentials>,
        declared: Vec<ModelInfo>,
        stall: StallLimits,
    ) -> Self {
        let client = config.tls.as_ref().map_or(client, |tls| tls.client().clone());
        let stall = config.timeouts.over(stall);
        CursorProvider {
            config,
            client,
            credentials,
            declared,
            stall,
        }
    }

    async fn connect(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(run::Connection, Option<String>), AiError> {
        let (auth, account) = self
            .credentials
            .resolve_account_unless(&self.config, cancel)
            .await?;
        let token = match auth {
            Auth::ApiKey(token) => token,
            Auth::OAuth { access, .. } => access,
            Auth::None => {
                return Err(AiError::Auth(format!(
                    "no credentials for {ID}: run `azazel login {ID}`"
                )));
            }
        };
        let connection = run::Connection::new(
            self.client.clone(),
            &self.config.base_url,
            &token,
            &self.config.headers,
        )?;
        Ok((connection, account))
    }
}

#[async_trait]
impl Provider for CursorProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn stream(
        &self,
        model: &ModelInfo,
        req: &Request,
        cancel: CancellationToken,
    ) -> Result<EventStream, AiError> {
        if !req.hosted.is_empty() {
            return Err(AiError::InvalidRequest(format!(
                "provider {ID} runs no tools of its own"
            )));
        }
        let (connection, account) = self.connect(&cancel).await?;
        let target = Target {
            provider: &self.config.id,
            model,
            api: WireApi::CursorAgent,
        };
        let prepared = prepare(req, &target);
        let (run_request, blobs) = request::run_request(model, &prepared);
        let start = run::Start {
            connection,
            model: model.id.clone(),
            run_request,
            blobs,
            system: prepared.system,
            tools: prepared.tools,
            stall: self.stall,
            credentials: self.credentials.clone(),
            account,
        };
        run::start(start, cancel).await
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let mut listed = match self.config.discovery {
            Discovery::Off => Vec::new(),
            _ => {
                // Before the time limit starts: renewing a login is not the listing.
                let (connection, _) = self.connect(&CancellationToken::new()).await?;
                let watchdog = Watchdog::start(self.stall);
                let listing = models::list(&connection);
                tokio::select! {
                    biased;
                    listed = listing => listed?,
                    stalled = watchdog.expired() => return Err(stalled),
                }
            }
        };
        for declared in &self.declared {
            if listed.iter().all(|model| model.id != declared.id) {
                listed.push(declared.clone());
            }
        }
        Ok(listed)
    }
}
