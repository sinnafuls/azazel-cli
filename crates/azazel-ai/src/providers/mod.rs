//! Concrete providers and the built-in endpoint presets.

pub mod azure;
#[cfg(feature = "bedrock")]
pub mod bedrock;
mod cloud_code;
pub mod cursor;
mod discovery;
mod generated;
pub mod http;
mod logins;
pub mod presets;
pub mod resets;
mod table;
pub mod usage;
#[cfg(feature = "vertex")]
pub mod vertex;

use std::sync::Arc;

use crate::catalog::ModelInfo;
use crate::credentials::Credentials;
use crate::provider::Provider;
use crate::stall::StallLimits;

/// The provider that serves `config`: Cursor speaks a protocol of its own, every other one is an
/// HTTP endpoint. `declared` are the models the configuration names.
pub fn for_config(
    config: presets::ProviderConfig,
    client: reqwest::Client,
    credentials: Arc<Credentials>,
    declared: Vec<ModelInfo>,
    stall: StallLimits,
) -> Arc<dyn Provider> {
    if config.id == cursor::ID {
        return Arc::new(cursor::CursorProvider::new(
            config,
            client,
            credentials,
            declared,
            stall,
        ));
    }
    Arc::new(
        http::HttpProvider::new(config, client, credentials)
            .with_declared(declared)
            .with_stall(stall),
    )
}
