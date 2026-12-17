//! Opt-in recovery coordinator link, owned and polled by the chat driver.
//! A directory change drops the old link, including any in-flight replies.
use super::*;
use lalia_core::roster::replacement::Canceller;
use reqwest::{Client, Response, header::CONTENT_TYPE};
use serde_json::{Value, json};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::{sync::mpsc, task::block_in_place};

struct Link {
    client: Client,
    url: String,
    network: String,
    account: String,
}

impl Link {
    fn open(roster: &Roster, account: Id, origin: String) -> Result<Self> {
        let pin = std::env::var_os("LALIA_RECOVERY_SERVICE").ok_or("missing pin")?;
        let enrollment = roster
            .recovery_enrollment(&account)
            .ok_or("no enrollment")?;
        if enrollment::pin(&pin)? != enrollment.service || !lalia::invitation::valid_origin(&origin)
        {
            return Err("wrong recovery service".into());
        }
        #[expect(deprecated, reason = "use the same TLS provider as Iroh")]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never());
        if let Some(path) = std::env::var_os("LALIA_RECOVERY_CA") {
            let ca = reqwest::Certificate::from_pem(&fs::read(path)?)?;
            builder = builder.tls_certs_only([ca]);
        }
        Ok(Self {
            client: builder.build()?,
            url: format!("{origin}/recovery/device"),
            network: hex::encode(roster.pin().genesis),
            account: hex::encode(account),
        })
    }

    async fn post(&self, mut body: Value) -> Result<Response> {
        body["network"] = self.network.as_str().into();
        body["account"] = self.account.as_str().into();
        self.send(serde_json::to_vec(&body)?).await
    }

    async fn send(&self, bytes: Vec<u8>) -> Result<Response> {
        let reply = self
            .client
            .post(&self.url)
            .header(CONTENT_TYPE, "application/json")
            .body(bytes)
            .send()
            .await?;
        Ok(reply)
    }

    async fn json(&self, body: Value) -> Result<Value> {
        Self::decode(self.post(body).await?).await
    }

    async fn decode(mut reply: Response) -> Result<Value> {
        check_response(&reply, "application/json")?;
        let mut bytes = Vec::new();
        while let Some(chunk) = reply.chunk().await? {
            if bytes.len() + chunk.len() > 16 * 1024 {
                return Err("oversize recovery reply".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn submit(&self, proof: impl Serialize, authorization: Option<Value>) -> Result<Value> {
        #[derive(Serialize)]
        struct Upload<'a, P> {
            kind: &'static str,
            network: &'a str,
            account: &'a str,
            proof: P,
            #[serde(skip_serializing_if = "Option::is_none")]
            authorization: Option<Value>,
        }
        let bytes = serde_json::to_vec(&Upload {
            kind: "advance",
            network: &self.network,
            account: &self.account,
            proof,
            authorization,
        })?;
        Self::decode(self.send(bytes).await?).await
    }

    async fn advance(
        &self,
        proof: impl Serialize,
        roster: &Roster,
        grant: &PostGrant,
        device: Canceller<'_>,
    ) -> Result<bool> {
        let challenge = self.json(json!({"kind":"advance_challenge"})).await?;
        let authorization = roster
            .replacement_upload(grant.account, &challenge, device)
            .map_err(invalid)?;
        let mut reply = self.submit(proof, Some(authorization)).await?;
        // Even a maximally dense 12 MiB input cannot contain more than
        // 1,536 batches of 256 distinct 32-byte checks.
        for _ in 0..=1536 {
            if let Some(ok) = reply.as_bool() {
                return Ok(ok);
            }
            if reply.as_object().is_some_and(|map| map.len() == 1)
                && reply["resume"]
                    .as_str()
                    .is_some_and(|token| token.len() == 36)
            {
                reply = self.submit(reply, None).await?;
            } else {
                return Err("invalid recovery continuation".into());
            }
        }
        Err("too many recovery steps".into())
    }

    async fn publish(
        &self,
        dir: &Path,
        roster: &Roster,
        grant: &PostGrant,
        local: EndpointId,
        signing: &SigningKey,
    ) -> Result<()> {
        let device = || Canceller::Device {
            endpoint: *local.as_bytes(),
            signing,
        };
        let path = dir.join("network.recovery-cursor");
        let full = replacement::service_proof(roster)?;
        let advanced = if let Ok(cursor) = read::<Vec<Id>>(&path)
            && let Ok(delta) = roster.recovery_delta(&cursor, None)
        {
            self.advance(delta, roster, grant, device()).await?
        } else {
            false
        };
        if !advanced && !self.advance(&full, roster, grant, device()).await? {
            // The service may have a newer directory. Still try the read:
            // an unfamiliar device could have started a replacement.
            // Or we may be a newly paired device absent from its saved
            // view. An ordinary bounded observation can introduce us.
            if self.submit(full, None).await? != true {
                return Ok(());
            }
        }
        let cursor = serde_json::to_vec(&roster.history_frontier())?;
        block_in_place(|| -> Result<()> {
            stage(&path, &cursor)?.persist(&path)?;
            sync_dir(dir)?;
            Ok(())
        })
    }
}

// Send only the signed cancellation. Check the pinned service and the exact
// pending bundle first. A retry after a lost reply can just recover its receipt.
pub(super) async fn cancel(
    roster: &Roster,
    account: Id,
    key: &SigningKey,
    operation: Value,
    mut status: Value,
) -> Result<Value> {
    let link = Link::open(roster, account, std::env::var("LALIA_RECOVERY_ORIGIN")?)?;
    let challenge = link.json(json!({"kind":"status_challenge"})).await?;
    let read = roster
        .replacement_status(account, &challenge, Canceller::OldCode(key))
        .map_err(invalid)?;
    let current = link
        .json(json!({"kind":"signed_status","read":read}))
        .await?;
    if current != status {
        // The caller checks the binding and verifies the complete receipt
        // before saving it. Never retarget a cancellation to a new attempt.
        return Ok(current);
    }
    status["latest"] = link
        .json(json!({"kind":"cancel_code","operation":operation}))
        .await?;
    Ok(status)
}

fn check_response(reply: &Response, expected: &str) -> Result<()> {
    let mime = reply
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next());
    if reply.status() != 200 || mime != Some(expected) {
        return Err("recovery service unavailable".into());
    }
    Ok(())
}

const NOTICE_LIMIT: usize = 16 * 1024;

async fn line<T: DeserializeOwned>(
    reply: &mut Response,
    bytes: &mut Vec<u8>,
    limit: usize,
) -> Result<T> {
    let mut start = 0;
    loop {
        if let Some(offset) = bytes[start..].iter().position(|b| *b == b'\n') {
            let end = start + offset;
            let value = serde_json::from_slice(&bytes[..end])?;
            bytes.drain(..=end);
            return Ok(value);
        }
        start = bytes.len();
        let chunk = reply.chunk().await?.ok_or("recovery stream closed")?;
        if bytes.len() + chunk.len() > limit {
            return Err("oversize recovery notice".into());
        }
        bytes.extend_from_slice(&chunk);
    }
}

pub(in crate::network) enum Update {
    Replacement(Value),
    Directory(Box<Roster>),
}

async fn watch_directory(
    link: &Link,
    roster: &Roster,
    account: Id,
    local: EndpointId,
    signing: &SigningKey,
    updates: &mpsc::Sender<Update>,
) -> Result<()> {
    loop {
        let challenge = link.json(json!({"kind":"status_challenge"})).await?;
        let read = roster
            .directory_read(account, &challenge, *local.as_bytes(), signing)
            .map_err(invalid)?;
        let mut reply = link
            .post(json!({"kind":"watch_directory","read":read}))
            .await?;
        check_response(&reply, "application/x-ndjson")?;
        let mut bytes = Vec::new();
        let directory: Option<roster::Directory> =
            line(&mut reply, &mut bytes, 11 * 1024 * 1024).await?;
        if let Some(directory) = directory {
            let next = block_in_place(|| roster.merge(&directory)).map_err(invalid)?;
            if next.tip() != roster.tip() {
                updates.send(Update::Directory(Box::new(next))).await?;
                return Ok(());
            }
        }
        if line::<Value>(&mut reply, &mut bytes, NOTICE_LIMIT).await? != json!({"refresh":true}) {
            return Err("invalid directory refresh".into());
        }
    }
}

async fn listen(
    dir: &Path,
    roster: &Roster,
    grant: PostGrant,
    local: EndpointId,
    signing: &SigningKey,
    link: &Link,
    updates: &mpsc::Sender<Update>,
) -> Result<()> {
    loop {
        let challenge = link.json(json!({"kind":"status_challenge"})).await?;
        let read = roster
            .replacement_status(
                grant.account,
                &challenge,
                Canceller::Device {
                    endpoint: *local.as_bytes(),
                    signing,
                },
            )
            .map_err(invalid)?;
        let mut reply = link.post(json!({"kind":"watch","read":read})).await?;
        let once = reply.status() == 403;
        let mut bytes = Vec::new();
        let status = if once {
            link.json(json!({"kind":"signed_status","read":read}))
                .await?
        } else {
            check_response(&reply, "application/x-ndjson")?;
            line(&mut reply, &mut bytes, NOTICE_LIMIT).await?
        };
        if status == json!({"latest":null, "evidence":null}) {
            updates.send(Update::Replacement(Value::Null)).await?;
        } else {
            let row = block_in_place(|| alerts::receive(dir, roster, grant.clone(), &status))?;
            updates.send(Update::Replacement(row)).await?;
        }
        if once
            || line::<Value>(&mut reply, &mut bytes, NOTICE_LIMIT).await? != json!({"refresh":true})
        {
            return Err("recovery subscription unavailable".into());
        }
    }
}

async fn own_account(
    dir: &Path,
    directory: &Directory,
    local: EndpointId,
    signing: &SigningKey,
    origin: &str,
    updates: &mpsc::Sender<Update>,
) -> Result<()> {
    let roster = &directory.roster;
    let grant = directory.check_identity(local, signing)?;
    let account = grant.account;
    let link = Link::open(roster, account, origin.to_owned())?;
    // A new device cannot read until the coordinator knows its grant.
    // The driver starts this over on every change of the local roster.
    link.publish(dir, roster, &grant, local, signing).await?;
    let status = async {
        if listen(dir, roster, grant, local, signing, &link, updates)
            .await
            .is_err()
        {
            let _ = updates
                .send(Update::Replacement(json!({"phase":"unavailable"})))
                .await;
        }
    };
    let _ = tokio::join!(
        status,
        watch_directory(&link, roster, account, local, signing, updates)
    );
    Ok(())
}

pub(in crate::network) struct Monitor<'a> {
    task: Pin<Box<dyn Future<Output = ()> + 'a>>,
    updates: mpsc::Receiver<Update>,
}

impl<'a> Monitor<'a> {
    pub(in crate::network) fn open(
        dir: &'a Path,
        directory: Arc<Directory>,
        local: EndpointId,
        signing: &SigningKey,
        active: bool,
    ) -> Self {
        let (tx, updates) = mpsc::channel(1);
        let signing = signing.clone();
        let task = Box::pin(async move {
            if active
                && let Ok(origin) = std::env::var("LALIA_RECOVERY_ORIGIN")
                && let Some(grant) = directory.local_grant(local)
            {
                let roster = &directory.roster;
                let status = async {
                    if roster.recovery_enrollment(&grant.account).is_some()
                        && own_account(dir, &directory, local, &signing, &origin, &tx)
                            .await
                            .is_err()
                    {
                        let _ = tx
                            .send(Update::Replacement(json!({"phase":"unavailable"})))
                            .await;
                    }
                };
                // Neighbor accounts do not move when they add a device.
                // Use the existing bounded ring, not a watch per member.
                let mut accounts = BTreeSet::new();
                for endpoint in neighbors::select(roster.active_endpoints(), *local.as_bytes()) {
                    if let Some(peer) = roster.active(&endpoint)
                        && peer.account != grant.account
                    {
                        accounts.insert(peer.account);
                    }
                }
                let watches = accounts.into_iter().map(async |account| {
                    if let Ok(link) = Link::open(roster, account, origin.clone()) {
                        let _ = watch_directory(&link, roster, account, local, &signing, &tx).await;
                    }
                });
                tokio::join!(status, n0_future::join_all(watches));
            }
            std::future::pending().await
        });
        Self { task, updates }
    }

    pub(in crate::network) async fn next(&mut self) -> Update {
        tokio::select! {
            () = &mut self.task => unreachable!(),
            Some(row) = self.updates.recv() => row,
        }
    }
}
