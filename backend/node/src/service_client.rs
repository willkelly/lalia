//! Asks the service at sign-in over HTTPS, for the updater and programs without the app:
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
const LARGEST_RELEASE: usize = 64 << 10;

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
    patience: Duration,
}

/// Kept only for the read that began a load. Neither the pass nor a request
/// error (which can include the URL) may be printed or sent to the window.
pub struct Download {
    http: reqwest::Client,
    address: String,
    /// Only the service at sign-in gets one.
    authorization: Option<header::HeaderValue>,
    pub release: Vec<u8>,
}

pub struct Body(reqwest::Response);

impl Download {
    pub async fn get(self, sha256: [u8; 32]) -> std::io::Result<Body> {
        let (address, file) = (self.address, hex::encode(sha256));
        let request = match self.authorization {
            Some(pass) => self
                .http
                .get(format!("{address}/download/{file}/update"))
                .header(header::AUTHORIZATION, pass),
            None => self.http.get(format!("{address}/{file}-update")),
        };
        let reply = request
            .send()
            .await
            .map_err(|_| std::io::ErrorKind::NotConnected)?;
        if reply.status() != StatusCode::OK {
            return Err(std::io::ErrorKind::NotConnected.into());
        }
        Ok(Body(reply))
    }
}

/// The release in a plain folder that a person chose: doc/design/release-key.md, section 6.
/// It learns nothing of ours, neither who asks nor with which version.
pub async fn read_folder(address: &str, patience: Duration) -> std::io::Result<Download> {
    let unreached = |_| std::io::Error::from(std::io::ErrorKind::NotConnected);
    let http = client(address, patience).map_err(std::io::Error::other)?;
    let request = http.get(format!("{address}/release.txt")).timeout(patience);
    let mut answer = request.send().await.map_err(unreached)?;
    if answer.status() != StatusCode::OK {
        return Err(std::io::ErrorKind::NotConnected.into());
    }
    let mut release = Vec::new();
    while let Some(more) = answer.chunk().await.map_err(unreached)? {
        if release.len() + more.len() > LARGEST_RELEASE {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        release.extend(more);
    }
    Ok(Download {
        http,
        address: address.to_owned(),
        authorization: None,
        release,
    })
}

/// The certificates are those that the relays are checked with.
fn client(address: &str, patience: Duration) -> anyhow::Result<reqwest::Client> {
    let tls = CaTlsConfig::embedded().client_config(default_provider())?;
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(address.starts_with("https://"))
        .redirect(redirect::Policy::none())
        .no_proxy()
        .connect_timeout(patience)
        .read_timeout(patience)
        .build()?)
}

impl Body {
    pub async fn next(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        self.0
            .chunk()
            .await
            .map(|part| part.map(|b| b.to_vec()))
            .map_err(|_| std::io::ErrorKind::ConnectionReset.into())
    }
}

impl ServiceClient {
    /// A test asks a service on its own computer, without HTTPS. `patience` is
    /// [`PATIENCE`] outside of tests.
    pub fn new(address: &str, patience: Duration) -> anyhow::Result<Self> {
        let http = client(address, patience)?;
        let host = address.split_once("://").map_or(address, |(_, host)| host);
        Ok(Self {
            address: address.to_owned(),
            host: host.to_owned(),
            http,
            patience,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// `what` is `read` or `change`, and `request` is signed.
    pub async fn post(&self, what: &str, request: &[u8]) -> Result<Reply, Unanswered> {
        Ok(self.request(what, request, false).await?.0)
    }

    async fn request(
        &self,
        what: &str,
        request: &[u8],
        updates: bool,
    ) -> Result<(Reply, Option<Download>), Unanswered> {
        let unreached = |_| Unanswered::Unreached(self.host.clone());
        let unexpected = || Unanswered::Unexpected(self.host.clone());
        let body = serde_json::json!({ "request": STANDARD.encode(request) });
        let sent = self
            .http
            .post(format!("{}/network/{what}", self.address))
            .timeout(self.patience)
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
        let download = || {
            let pass = field("pass")?;
            if pass.len() > 64
                || !pass
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                return None;
            }
            let mut authorization = header::HeaderValue::from_str(&format!("Lalia {pass}")).ok()?;
            authorization.set_sensitive(true);
            Some(Download {
                http: self.http.clone(),
                address: self.address.clone(),
                authorization: Some(authorization),
                release: STANDARD.decode(field("release")?).ok()?,
            })
        };
        let update = if updates && refused.is_none() {
            download()
        } else {
            None
        };
        Ok((
            Reply {
                refused,
                roster: roster.transpose()?,
            },
            update,
        ))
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
        Ok(self.ask_with(service, ask, false).await?.0)
    }

    /// Only the app asks for the extra fields, on an explicit click.
    pub async fn read_update(
        &self,
        service: &ServiceClient,
    ) -> Result<(Option<String>, Option<Download>), AskError> {
        self.ask_with(service, Ask::Read, true).await
    }

    async fn ask_with(
        &self,
        service: &ServiceClient,
        ask: Ask,
        updates: bool,
    ) -> Result<(Option<String>, Option<Download>), AskError> {
        let what = if matches!(ask, Ask::Read) {
            "read"
        } else {
            "change"
        };
        let unexpected = || Unanswered::Unexpected(service.host.clone());
        let mut last = None;
        loop {
            let request = self.ask(ask.clone()).await?;
            let (Reply { refused, roster }, update) =
                service.request(what, &request, updates).await?;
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
                return Ok((refused, update));
            }
            // Without anything newer it would go round for ever.
            if roster.is_none() || roster == last {
                return Err(unexpected().into());
            }
            last = roster;
        }
    }

    /// The caller asks at startup. As in the app, ask again when the first
    /// route comes or the last goes, and on each new relay refusal until the
    /// service answers. Tell of each newer roster even without a service.
    /// With the last other owner the watch ends, and says nothing.
    pub fn watch_service<T: FnMut(News) + Send + 'static>(
        self: Arc<Self>,
        service: Option<ServiceClient>,
        mut tell: T,
    ) -> anyhow::Result<impl Future<Output = ()> + Send + use<T>> {
        let (mut known, mut online, mut refusals) = self.service_state()?;
        let mut state = self.watch_state();
        let node = Arc::downgrade(&self);
        drop(self);
        Ok(async move {
            let mut told = false;
            let end = loop {
                state.borrow_and_update();
                let Some(node) = node.upgrade() else { return };
                let (newest, connected, refused) = match node.service_state() {
                    Ok(now) => now,
                    Err(error) => break error.to_string(),
                };
                if newest != known {
                    known = newest;
                    tell(News::Roster);
                }
                if refused == 0 {
                    told = false;
                }
                let ask = connected != online || refused > 0 && refused != refusals && !told;
                online = connected;
                refusals = refused;
                if let Some(service) = service.as_ref().filter(|_| ask) {
                    if let Ok(word) = node.ask_service(service, Ask::Read).await {
                        if matches!(word.as_deref(), Some("device_removed" | "person_removed")) {
                            break SAYS_REMOVED.into();
                        }
                        // A question already on its way cannot answer a later refusal.
                        if refused > 0 && node.relay_refusals().is_ok_and(|now| now == refused) {
                            told = true;
                        }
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
