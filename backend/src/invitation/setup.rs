//! Acceptance can only act on this process's last successful inspection,
//! never a second input link.
use super::{Policy, link_hash};
use crate::driver::Driver;
use serde::Deserialize;
use serde_json::{Value, json};

// Recover the operation and correlation even if a payload cannot be decoded.
#[derive(Deserialize)]
struct Header {
    #[serde(default)]
    op: Value,
    #[serde(default)]
    seq: Value,
}

#[derive(Deserialize)]
struct Request {
    seq: Option<u64>,
    #[serde(flatten)]
    command: Command,
}

// Require a JSON object: serde also accepts positional arrays for structs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyObject {
    #[serde(flatten)]
    policy: Policy,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Snapshot {
        #[serde(rename = "limit")]
        _limit: Option<u64>,
    },
    InviteCreate {
        #[serde(deserialize_with = "Deserialize::deserialize")]
        policy: Option<PolicyObject>,
    },
    InviteInspect {
        link: String,
    },
    InviteAccept {
        link_hash: String,
        expected_sender: String,
        // An omitted decision is not consent to an absent registration origin.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        trusted_origin: Option<String>,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        bind: Option<String>,
    },
}

pub trait Invitations {
    type Pair;
    const SIMULATED: bool;

    fn endpoint(&self) -> String;
    fn create(&self, policy: Policy) -> Result<Value, &'static str>;
    fn inspect(&self, link: &str) -> Result<Value, &'static str>;
    fn accept(
        &mut self,
        link: &str,
        sender: &str,
        origin: Option<&str>,
        bind: Option<&str>,
    ) -> Result<Self::Pair, &'static str>;
}

// Attach the link to this request's snapshot only, never to driver state.
pub fn paired_create(
    line: &[u8],
    driver: &mut Driver,
    create: impl FnOnce(Option<Policy>) -> Result<Value, &'static str>,
) -> Option<Value> {
    let header: Header = serde_json::from_slice(line).ok()?;
    if header.op != "invite_create" {
        return None;
    }
    let result = match serde_json::from_slice(line) {
        Ok(Request {
            seq: Some(_),
            command: Command::InviteCreate { policy },
        }) => create(policy.map(|p| p.policy)),
        _ => Err("invalid_command"),
    };
    let mut view = driver.snapshot(
        header.seq.as_u64(),
        result.as_ref().err().map(|kind| kind.to_string()),
    );
    match result {
        Ok(reply) => view["invite_created"] = reply,
        Err(kind) => view["error_kind"] = json!(kind),
    }
    Some(view)
}

pub struct Setup<P> {
    profile: P,
    reviewed: Option<String>,
    storage_error: bool,
}

impl<P: Invitations> Setup<P> {
    pub fn new(profile: P) -> Self {
        Self {
            profile,
            reviewed: None,
            storage_error: false,
        }
    }

    fn apply(
        &mut self,
        command: Command,
        view: &mut Value,
    ) -> Result<Option<P::Pair>, &'static str> {
        match command {
            Command::Snapshot { .. } => Ok(None),
            // Don't export a pairing that appeared after setup started.
            Command::InviteCreate { policy: None } => Err("policy_required"),
            Command::InviteCreate { policy: Some(p) } => {
                view["invite_created"] = self.profile.create(p.policy)?;
                Ok(None)
            }
            Command::InviteInspect { link } => {
                self.reviewed = None;
                view["setup"]["invite"] = self.profile.inspect(&link)?;
                self.reviewed = Some(link);
                Ok(None)
            }
            Command::InviteAccept {
                link_hash: hash,
                expected_sender,
                trusted_origin,
                bind,
            } => {
                let link = self
                    .reviewed
                    .as_deref()
                    .filter(|s| link_hash(s) == hash)
                    .ok_or("link_changed")?;
                let pair = self.profile.accept(
                    link,
                    &expected_sender,
                    trusted_origin.as_deref(),
                    bind.as_deref(),
                )?;
                view["setup"]["state"] = json!("accepted");
                self.reviewed = None;
                self.storage_error = false;
                Ok(Some(pair))
            }
        }
    }

    pub fn line(&mut self, bytes: &[u8]) -> (Value, Option<P::Pair>) {
        let mut view = json!({
            "seq":null, "error":null, "online":false, "simulated":P::SIMULATED,
            "chats":[], "rows":[], "docs":[],
            "setup":{"state":"unpaired", "endpoint":self.profile.endpoint()},
        });
        let result = match serde_json::from_slice::<Request>(bytes) {
            Ok(Request { seq, command })
                if seq.is_some() || matches!(command, Command::Snapshot { .. }) =>
            {
                view["seq"] = json!(seq);
                self.apply(command, &mut view)
            }
            _ => {
                if let Ok(header) = serde_json::from_slice::<Header>(bytes) {
                    view["seq"] = json!(header.seq.as_u64());
                    if header.op == "invite_inspect" {
                        self.reviewed = None;
                    }
                }
                Err("invalid_command")
            }
        };
        let pair = result.unwrap_or_else(|kind| {
            // Never reflect arbitrary input or local filesystem diagnostics.
            view["error_kind"] = json!(kind);
            view["error"] = json!(kind);
            self.storage_error |= kind == "storage";
            None
        });
        if self.storage_error {
            view["storage_error"] = json!("storage");
        }
        view["setup"]["reviewed"] = json!(self.reviewed.as_deref().map(link_hash));
        (view, pair)
    }
}
