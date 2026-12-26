//! Asks the service at sign-in over HTTPS, for a program without the app:
//! doc/design/bridge-service.md, "HTTPS in Rust".
use crate::sync::Node;
use crate::sync::profile::{Ask, Refusal};
use base64::{Engine, engine::general_purpose::STANDARD};
use iroh::tls::{CaTlsConfig, default_provider};
use lalia_proto::roster::{self, RosterEffect, RosterEvent};
use lalia_proto::wire::SignedEnvelope;
use reqwest::{StatusCode, header, redirect};
use std::{fmt, sync::Arc, time::Duration};

/// Larger than any roster in base64.
const LARGEST: usize = 1 << 20;

/// A server outside of our protocol can take a question and say nothing, and
/// nothing that happens here ends that. Then it counts as unreached, and the
/// next reason to ask is the next question.
pub const PATIENCE: Duration = Duration::from_secs(15);

/// The service gave no answer that says yes or no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    Unreached(String),
    Busy(String),
    Unexpected(String),
}

impl fmt::Display for Unanswered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreached(host) => write!(f, "Cannot reach {host}."),
            Self::Busy(host) => write!(f, "{host} is busy."),
            Self::Unexpected(host) => write!(f, "{host} gave an unexpected answer."),
        }
    }
}

#[derive(Debug)]
pub enum AskError {
    Unanswered(Unanswered),
    /// This device could not ask, or not keep the answer.
    Here(Refusal),
}

impl<E: Into<Refusal>> From<E> for AskError {
    fn from(error: E) -> Self {
        Self::Here(error.into())
    }
}

impl From<Unanswered> for AskError {
    fn from(why: Unanswered) -> Self {
        Self::Unanswered(why)
    }
}

/// The word that the service has for a removed bridge is not signed. So it ends
/// this run, and the next start asks again.
pub const SAYS_REMOVED: &str = "The service says that this bridge was removed.";

/// What a bridge hears without a question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// A newer roster: people come and go, and channels get names.
    Roster,
    /// The bridge ends, and why.
    End(String),
}

/// What it said, not checked yet.
pub struct Reply {
    /// The word of the refusal.
    pub refused: Option<String>,
    pub roster: Option<SignedEnvelope>,
}

#[derive(Clone)]
pub struct ServiceClient {
    address: String,
    host: String,
    http: reqwest::Client,
}

impl ServiceClient {
    /// The certificates are those that the relays are checked with. A test
    /// asks a service on its own computer, without HTTPS. `patience` is
    /// [`PATIENCE`] outside of tests.
    pub fn new(address: &str, patience: Duration) -> anyhow::Result<Self> {
        let tls = CaTlsConfig::embedded().client_config(default_provider())?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(address.starts_with("https://"))
            .redirect(redirect::Policy::none())
            .no_proxy()
            .timeout(patience)
            .build()?;
        let host = address.split_once("://").map_or(address, |(_, host)| host);
        Ok(Self {
            address: address.to_owned(),
            host: host.to_owned(),
            http,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// `what` is `read` or `change`, and `request` is signed.
    pub async fn post(&self, what: &str, request: &[u8]) -> Result<Reply, Unanswered> {
        let unreached = |_| Unanswered::Unreached(self.host.clone());
        let unexpected = || Unanswered::Unexpected(self.host.clone());
        let body = serde_json::json!({ "request": STANDARD.encode(request) });
        let sent = self
            .http
            .post(format!("{}/network/{what}", self.address))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string());
        let mut answer = sent.send().await.map_err(unreached)?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                return Err(Unanswered::Busy(self.host.clone()));
            }
            _ => return Err(unexpected()),
        }
        let mut bytes = Vec::new();
        while let Some(more) = answer.chunk().await.map_err(unreached)? {
            if bytes.len() + more.len() > LARGEST {
                return Err(unexpected());
            }
            bytes.extend(more);
        }
        let reply: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| unexpected())?;
        let field = |name| reply.get(name).and_then(|value| value.as_str());
        let roster = field("roster").map(|text| {
            let bytes = STANDARD.decode(text).map_err(|_| unexpected())?;
            SignedEnvelope::from_bytes(&bytes).map_err(|_| unexpected())
        });
        // It goes into the terminal and between the lines of the program.
        let plain = |word: &str| {
            let letters = word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
            letters && (1..=40).contains(&word.len())
        };
        let refused = field("refused").map(|word| if plain(word) { word } else { "unknown" });
        let refused = refused.map(str::to_owned);
        if refused.is_none() && roster.is_none() {
            return Err(unexpected());
        }
        Ok(Reply {
            refused,
            roster: roster.transpose()?,
        })
    }
}

impl Node {
    /// Ask, and take the roster of the answer by the same step as from a peer.
    /// Nothing if it holds, else the word of the refusal. On an old roster the
    /// service gives the newest, and it is asked again.
    pub async fn ask_service(
        &self,
        service: &ServiceClient,
        ask: Ask,
    ) -> Result<Option<String>, AskError> {
        let what = if matches!(ask, Ask::Read) {
            "read"
        } else {
            "change"
        };
        let unexpected = || Unanswered::Unexpected(service.host.clone());
        let mut last = None;
        loop {
            let request = self.ask(ask.clone()).await?;
            let Reply { refused, roster } = service.post(what, &request).await?;
            let stale = refused.as_deref() == Some("stale");
            if let Some(roster) = &roster {
                // Looked at first: later a fault of this disk looks the same.
                let event = RosterEvent::IncomingRoster(roster.clone());
                let (_, effects) = roster::step(self.trust()?.roster().clone(), event);
                let rejected = |e: &_| matches!(e, RosterEffect::Rejected(_));
                if effects.iter().any(rejected) {
                    return Err(unexpected().into());
                }
                self.apply_roster(roster.clone()).await?;
            }
            if !stale {
                return Ok(refused);
            }
            // Without anything newer it would go round for ever.
            if roster.is_none() || roster == last {
                return Err(unexpected().into());
            }
            last = roster;
        }
    }

    /// Asks the service once when a relay newly refuses this device, and tells
    /// of each newer roster. It never asks by a clock. It holds no node open:
    /// with the last other owner it ends, and says nothing.
    pub fn watch_service<T: FnMut(News) + Send + 'static>(
        self: Arc<Self>,
        service: Option<ServiceClient>,
        mut tell: T,
    ) -> anyhow::Result<impl Future<Output = ()> + Send + use<T>> {
        let look = |node: &Self| -> anyhow::Result<_> {
            Ok((node.trust()?.roster().version(), node.relay_refusals()?))
        };
        let (mut known, _) = look(&self)?;
        let mut state = self.watch_state();
        let node = Arc::downgrade(&self);
        drop(self);
        Ok(async move {
            let mut refusals = 0;
            let end = loop {
                state.borrow_and_update();
                let Some(node) = node.upgrade() else { return };
                let (newest, refused) = match look(&node) {
                    Ok(now) => now,
                    Err(error) => break error.to_string(),
                };
                if newest != known {
                    known = newest;
                    tell(News::Roster);
                }
                let newly = refusals == 0 && refused > 0;
                refusals = refused;
                if let Some(service) = service.as_ref().filter(|_| newly) {
                    // Any other answer, or none, changes nothing here.
                    if let Ok(Some(word)) = node.ask_service(service, Ask::Read).await
                        && word == "device_removed"
                    {
                        break SAYS_REMOVED.into();
                    }
                    continue;
                }
                drop(node);
                if state.changed().await.is_err() {
                    return;
                }
            };
            tell(News::End(end));
        })
    }
}
