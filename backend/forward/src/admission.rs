//! Use the very same policy, cache and per-endpoint serialization as
//! iroh-relay. Its binary supplies these four private interface types.
//! Here the client identity comes from the authenticated QUIC connection.
use std::path::PathBuf;

use anyhow::{Context, Result};
use iroh::EndpointId;
use iroh::tls::{CaTlsConfig, default_provider};
use zeroize::Zeroizing;

#[path = "../../../deploy/relay/access.rs"]
mod access;

const X_IROH_ENDPOINT_ID: &str = "X-Iroh-Endpoint-Id";

struct HttpAccessConfig {
    url: reqwest::Url,
    bearer_token: Option<String>,
}

struct ClientRequest(EndpointId);

impl ClientRequest {
    fn endpoint_id(&self) -> EndpointId {
        self.0
    }
}

enum Access {
    Allow,
    Deny { reason: Option<String> },
}

trait AccessControl {
    async fn on_connect(&self, request: &ClientRequest) -> Access;
}

pub(super) struct Admission(access::HttpAccess);

impl Admission {
    pub fn open() -> Result<Self> {
        // Only access.rs emits these fixed diagnostics. Never enable
        // HTTP, transport, or request tracing on the public listener.
        use tracing_subscriber::{filter::filter_fn, prelude::*};
        let errors = tracing_subscriber::fmt::layer()
            .without_time()
            .with_target(false)
            .with_ansi(false)
            .with_writer(std::io::stderr)
            .with_filter(filter_fn(|meta| {
                meta.target() == concat!(module_path!(), "::access")
                    && *meta.level() == tracing::Level::ERROR
            }));
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(errors))?;
        let dir = PathBuf::from(
            std::env::var_os("CREDENTIALS_DIRECTORY").context("missing credentials")?,
        );
        let file = Zeroizing::new(std::fs::read_to_string(dir.join("relay.env"))?);
        let config = HttpAccessConfig {
            url: "https://auth.wilk.dev/relay-auth".parse()?,
            bearer_token: file
                .trim_end_matches('\n')
                .strip_prefix("IROH_RELAY_HTTP_BEARER_TOKEN=")
                .map(str::to_owned),
        };
        let tls = CaTlsConfig::system().client_config(default_provider())?;
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()?;
        Ok(Self(access::HttpAccess::new(client, config)?))
    }

    pub async fn admits(&self, id: EndpointId) -> bool {
        match self.0.on_connect(&ClientRequest(id)).await {
            Access::Allow => true,
            Access::Deny { reason } => {
                drop(reason);
                false
            }
        }
    }
}
