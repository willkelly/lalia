//! Signed history layouts for the static Safe profile. New X25519 keys
//! live in signed extensions so older readers can verify the same records.

use curve25519_dalek::{edwards::CompressedEdwardsY, montgomery::MontgomeryPoint};
use serde::{Deserialize, Serialize};

use super::{
    Action, Change, DefaultChannel, Error, GeneralPolicy, Head, Id, MAX_SET_IDS, Member, Pin,
    PublicKey, Recovery, SigningKey, heads, recovery, rekey, signed,
};
use crate::labels::account_name;
use signed::Value::{self, Array, Bool, Bytes, Map, Null, Text, Unsigned};
use std::collections::{BTreeMap, BTreeSet};

mod enrollment;
pub use enrollment::Enrollment;

#[cfg(test)]
mod name_tests;

const ROLES: &[&str] = &["channel-roles", "network-trust"];
const PAGED: &[&str] = &["channel-roles", "network-trust", "paged-id-sets"];
const RUNS: &[&str] = &["channel-roles", "network-trust", "witnessed-runs"];
const WITNESSED_NAMES: &str = "witnessed-names";
const SIGN_IN: &[&str] = &["sign-in-device"];
const REMOVE_SIGN_IN: &str = "remove-sign-in";
const REVOKE_FEATURES: &[&str] = &[
    "channel-roles",
    "network-trust",
    "paged-id-sets",
    "witnessed-runs",
    REMOVE_SIGN_IN,
];
const REMOVAL_FEATURES: &[&str] = &[
    "channel-roles",
    "network-trust",
    "paged-id-sets",
    "witnessed-runs",
    WITNESSED_NAMES,
];
const SUPPORTED: &[&str] = &[
    "channel-roles",
    "network-trust",
    "paged-id-sets",
    "witnessed-runs",
];
const PAGE: usize = 256;
const RECIPIENT: &str = "x25519Recipient";
const HISTORY: &str = "x25519History";
const ORDINARY: &[&str] = &[
    "edit",
    "hide",
    "invite",
    "post",
    "react",
    "reply",
    "summarize",
    "unhide",
];

pub(super) fn public(key: &SigningKey) -> PublicKey {
    key.verifying_key().to_bytes()
}

fn bytes(id: Id) -> Value {
    Bytes(id.to_vec())
}

fn names(list: &[&str]) -> Value {
    Array(list.iter().map(|name| Text((*name).into())).collect())
}

fn hash_array(tag: &str, ids: &[Id]) -> Result<Id, Error> {
    let leaves = Array(ids.iter().copied().map(bytes).collect());
    Ok(signed::hash(tag, &leaves)?)
}

// Preserve the original flat H(tag, ids) through 256 entries. For larger
// sets hash consecutive full pages (short last page), then pages of those
// digests in the same order. The typed root cannot alias a flat ID array.
pub(super) fn set_root(tag: &str, ids: &[Id]) -> Result<Id, Error> {
    if ids.len() > MAX_SET_IDS {
        return Err(Error::Record(signed::Error::Limit));
    }
    if !ids.is_sorted_by(|a, b| a < b) {
        return Err(Error::InvalidProof);
    }
    if ids.len() <= PAGE {
        return hash_array(tag, ids);
    }
    let mut level = ids
        .chunks(PAGE)
        .map(|page| hash_array("id-page", page))
        .collect::<Result<Vec<_>, _>>()?;
    while level.len() > PAGE {
        level = level
            .chunks(PAGE)
            .map(|page| hash_array("id-branch", page))
            .collect::<Result<Vec<_>, _>>()?;
    }
    let count = u64::try_from(ids.len()).map_err(|_| signed::Error::Limit)?;
    Ok(signed::hash(
        tag,
        &Array(vec![
            Text("pages".into()),
            Unsigned(count),
            Array(level.into_iter().map(bytes).collect()),
        ]),
    )?)
}

fn commitment(tag: &str, ids: &[Id]) -> Result<Value, Error> {
    Ok(bytes(set_root(tag, ids)?))
}

#[derive(Clone)]
pub(super) struct Statement {
    kind: &'static str,
    fields: Vec<Value>,
    wire_limit: usize,
}

// Fixed-width run tips. Distinct siblings at one position sign differently.
pub(super) fn positions(list: &[Head]) -> Result<Value, Error> {
    heads::check_list(list)?;
    let mut tips = Vec::with_capacity(list.len() * heads::ENTRY_BYTES);
    for head in list {
        tips.extend(head.device);
        tips.extend(head.sequence.to_be_bytes());
        tips.extend(head.event);
    }
    Ok(Bytes(tips))
}

fn general_grant(name: &str, rights: &[&str]) -> (String, Value) {
    (
        name.into(),
        Array(vec![Text(crate::GENERAL_CHAT.into()), names(rights)]),
    )
}

const SCOPE: &str = "generalFeature";
const ADD: &str = "add";

pub(super) fn valid_bridge(bridge: Id) -> bool {
    CompressedEdwardsY(bridge).decompress_nist_full().is_some()
}

impl Action {
    pub(super) fn discord_revocation(&self, genesis: Id) -> Option<Id> {
        match self {
            Self::Control {
                conversation,
                scope,
                effect,
                critical: true,
                feature,
                payload,
            } if *conversation == genesis
                && scope == "discordMirror"
                && effect == "revoke"
                && feature == "bridgeKey" =>
            {
                payload.as_slice().try_into().ok()
            }
            _ => None,
        }
    }
}

pub(super) struct Introduction {
    level: u32,
    only_extension: bool,
}

impl Introduction {
    pub(super) fn holder(&self, action: &Action, genesis: Id) -> Option<(Id, super::Holder)> {
        if self.level != super::HOLDER_LEVEL || !self.only_extension {
            return None;
        }
        action.holder_control(genesis)
    }

    pub(super) fn authenticated(extensions: &[(String, Value)]) -> Self {
        let level = extensions.iter().find_map(|(name, field)| match field {
            Unsigned(n) if name == "introduced" => u32::try_from(*n).ok(),
            _ => None,
        });
        Self {
            level: level.unwrap_or_default(),
            only_extension: extensions.len() == 1,
        }
    }
}

// Local projection only. Adding a feature never changes the proof grammar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Feature {
    Files,
    Notes,
    Calendar,
    Reactions,
    Replies,
    Watch,
    Folders,
    Channels,
}

impl Feature {
    const ALL: [Self; 8] = [
        Self::Files,
        Self::Notes,
        Self::Calendar,
        Self::Reactions,
        Self::Replies,
        Self::Watch,
        Self::Folders,
        Self::Channels,
    ];

    fn grant(self) -> (String, Value) {
        match self {
            Self::Files => general_grant("generalFiles", &["offer", "fetch", "serve"]),
            Self::Notes => general_grant("generalNotes", &["edit"]),
            Self::Calendar => {
                general_grant("generalCalendar", &["create", "edit", "cancel", "rsvp"])
            }
            Self::Reactions => general_grant("generalReactions", &["react"]),
            Self::Replies => general_grant("generalReplies", &["reply"]),
            Self::Watch => general_grant("generalWatch", &["host", "join", "control"]),
            Self::Folders => general_grant("generalFolders", &["list", "fetch", "serve", "stop"]),
            Self::Channels => general_grant("generalChannels", &["create", "post"]),
        }
    }

    pub(super) fn control(self, conversation: Id) -> Result<Action, Error> {
        let (feature, grant) = self.grant();
        Ok(Action::Control {
            conversation,
            scope: SCOPE.into(),
            effect: ADD.into(),
            critical: false,
            feature,
            payload: signed::encode(&grant)?,
        })
    }

    fn addition(feature: &str, payload: &[u8]) -> Result<Option<Self>, Error> {
        for known in Self::ALL {
            let (name, grant) = known.grant();
            if feature == name {
                if signed::decode(payload)? != grant {
                    return Err(Error::Unsupported);
                }
                return Ok(Some(known));
            }
        }
        Ok(None)
    }
}

impl GeneralPolicy {
    // Only after checking the founder signature, kind and every detached
    // input. Legacy statements checked their exact grant in extensions.
    pub(super) fn apply_authenticated(
        &mut self,
        change: &Change,
        introduced: Introduction,
        genesis: Id,
        updates: &super::AccountUpdates,
        ancestry: &super::Ancestry,
        members: &BTreeMap<Id, Member>,
    ) -> Result<(), Error> {
        // Only a current term can designate automatic storage. A
        // retirement authenticated at its own frontier survives even
        // an unseen succession on another branch.
        if let Some((key, state)) = introduced.holder(&change.action, genesis) {
            let founder = &members[&change.issuers[0]];
            let state = if state == super::Holder::Designated
                && founder.authority_term(None, ancestry).ok()
                    != Some(founder.authority_term(Some(&change.id), ancestry)?)
            {
                super::Holder::Lapsed
            } else {
                state
            };
            self.holders
                .entry(key)
                .and_modify(|old| {
                    if state == super::Holder::Retired || *old == super::Holder::Lapsed {
                        *old = state;
                    }
                })
                .or_insert(state);
            return Ok(());
        }
        if !change.current_authority(members, None, ancestry) {
            return Ok(());
        }
        let (conversation, grant) = match &change.action {
            Action::EnableGeneralFiles { conversation } => (conversation, Some(Feature::Files)),
            Action::EnableGeneralNotes { conversation } => (conversation, Some(Feature::Notes)),
            Action::EnableGeneralCalendar { conversation } => {
                (conversation, Some(Feature::Calendar))
            }
            Action::Control {
                conversation,
                scope,
                effect,
                critical,
                feature,
                payload,
            } => {
                if feature.is_empty() {
                    return Err(Error::InvalidProof);
                }
                // A signed but unfamiliar decision from our own level is
                // a diagnostic, not authority to stop the whole network.
                if *critical || scope != SCOPE || effect != ADD {
                    if introduced.level > super::FOUNDER_CONTROL_LEVEL {
                        self.requires_update = true;
                    } else if introduced.level == super::DISCORD_REVOCATION_LEVEL
                        && introduced.only_extension
                        && let Some(bridge) = change.action.discord_revocation(genesis)
                        && valid_bridge(bridge)
                    {
                        self.revoked_discord.insert(bridge);
                    } else {
                        let report = (change.issuers[0], change.id);
                        self.ignored = Some(self.ignored.map_or(report, |prior| prior.min(report)));
                    }
                    return Ok(());
                }
                (conversation, Feature::addition(feature, payload)?)
            }
            _ => return Ok(()),
        };
        let successor = members[&change.issuers[0]]
            .successors
            .keys()
            .any(|id| ancestry.includes(&change.id, id));
        if (change.parents != [genesis] && !successor)
            || self.channel.general() != Some(*conversation)
        {
            return Err(Error::Unauthorized);
        }
        if updates.witnessed(change, None, ancestry, members) {
            self.features.extend(grant);
        }
        Ok(())
    }
}

impl Statement {
    fn general() -> (String, Value) {
        general_grant("defaultChannel", &["read", "post"])
    }

    pub(super) fn extensions(&mut self) -> &mut Vec<(String, Value)> {
        let Some(Map(extensions)) = self.fields.last_mut() else {
            unreachable!("statements end in an extension map")
        };
        extensions
    }

    pub(super) fn with_general(mut self) -> Self {
        // Recognizing another upgrade must not implicitly change genesis.
        self.extensions().extend([
            Self::general(),
            Feature::Files.grant(),
            Feature::Notes.grant(),
            Feature::Calendar.grant(),
            Feature::Reactions.grant(),
            Feature::Replies.grant(),
            Feature::Watch.grant(),
            Feature::Folders.grant(),
            Feature::Channels.grant(),
        ]);
        self
    }

    pub(super) fn general_policy(record: &signed::Verified<'_>) -> Result<GeneralPolicy, Error> {
        let Some([.., Map(extensions)]) = record.fields() else {
            return Err(Error::InvalidProof);
        };
        let (key, grant) = Self::general();
        let channel = match extensions.iter().find(|(name, _)| *name == key) {
            None => DefaultChannel::Absent,
            Some((_, policy)) if *policy == grant => {
                let id = signed::hash("general", &bytes(record.id()))?;
                DefaultChannel::General(id)
            }
            Some(_) => DefaultChannel::Unsupported,
        };
        Ok(GeneralPolicy {
            channel,
            revoked_discord: BTreeSet::new(),
            holders: BTreeMap::new(),
            requires_update: false,
            ignored: None,
            features: Feature::ALL
                .into_iter()
                .filter(|f| extensions.contains(&f.grant()))
                .collect(),
        })
    }

    // Each trustee signs just their own observation. The final control
    // ID commits to all three observations, not to a particular signature
    // or to whichever votes reached this reader first.
    pub(super) fn has_positions(&self) -> bool {
        self.kind == "netRemove"
    }

    pub(super) fn approvals(&self) -> Result<[Self; 3], Error> {
        let [.., Array(lists), _, _] = self.fields.as_slice() else {
            return Err(Error::InvalidProof);
        };
        if lists.len() != 3 {
            return Err(Error::InvalidProof);
        }
        Ok(std::array::from_fn(|i| {
            self.with_positions(vec![lists[i].clone()])
        }))
    }

    pub(super) fn with_positions(&self, positions: Vec<Value>) -> Self {
        let mut statement = self.clone();
        let [.., Array(lists), _, _] = statement.fields.as_mut_slice() else {
            unreachable!("removal statement has one list per signer");
        };
        *lists = positions;
        statement.removal_requirements();
        statement
    }

    // The proposal is unchanged. Each signature commits only to its own
    // observation, even in a quorum with both old and new signers.
    fn removal_requirements(&mut self) {
        let [.., Array(lists), Array(required), _] = self.fields.as_mut_slice() else {
            unreachable!("removal positions and requirements");
        };
        required.retain(|v| !matches!(v, Text(s) if s == WITNESSED_NAMES));
        if lists.iter().any(|v| matches!(v, Array(_))) {
            required.push(Text(WITNESSED_NAMES.into()));
        }
    }

    // The four original items signed.rs commits to. Independent signers
    // need the full signer set in their preimage before any signatures
    // exist. Trustee approvals commit to this same statement ID.
    pub(super) fn unsigned(&self, sorted_keys: &[PublicKey]) -> Result<Vec<Value>, Error> {
        Ok(vec![
            Text("Ed25519".into()),
            Array(sorted_keys.iter().copied().map(bytes).collect()),
            Text(self.kind.into()),
            Bytes(signed::encode(&Array(self.fields.clone()))?),
        ])
    }

    pub(super) fn new(kind: &'static str, mut fields: Vec<Value>, required: &[&str]) -> Self {
        fields.extend([names(required), Map(vec![])]);
        Self {
            kind,
            fields,
            wire_limit: signed::MAX_BYTES,
        }
    }

    pub(super) fn sign(&self, keys: &[&SigningKey]) -> Result<Vec<u8>, Error> {
        Ok(signed::sign(self.kind, &self.fields, keys)?)
    }

    pub(super) fn verify(&self, wire: &[u8], keys: &[PublicKey]) -> Result<Id, Error> {
        Ok(self.authenticate(wire, keys)?.id())
    }

    pub(super) fn authenticate<'a>(
        &self,
        wire: &'a [u8],
        keys: &[PublicKey],
    ) -> Result<signed::Verified<'a>, Error> {
        // Optional extensions also have to fit alongside detached evidence.
        if wire.len() > self.wire_limit {
            return Err(Error::Record(signed::Error::Limit));
        }
        let supported: &[&str] = if matches!(self.kind, "netControl" | "netAccount") {
            &[]
        } else if self.kind == "netSignInDevice" {
            SIGN_IN
        } else if self.kind == "netRevokeDevice" {
            REVOKE_FEATURES
        } else if self.has_positions() {
            REMOVAL_FEATURES
        } else {
            SUPPORTED
        };
        let record = signed::verify(wire, keys, supported)?;
        if record.kind() != self.kind {
            return Err(Error::InvalidProof);
        }
        let fields = record.fields().ok_or(Error::Unsupported)?;
        let [actual @ .., Map(extensions)] = fields else {
            return Err(Error::InvalidProof);
        };
        let [expected @ .., Map(policy)] = self.fields.as_slice() else {
            unreachable!("all statements end with an extension map")
        };
        if actual != expected {
            return Err(Error::InvalidProof);
        }
        if !policy.iter().all(|grant| extensions.contains(grant)) {
            // Match every explicit grant exactly; never expand a role by name.
            return Err(Error::Unsupported);
        }
        Ok(record)
    }

    pub(super) fn genesis(network: Id, safe: Id, admin: Id) -> Result<Self, Error> {
        if network == safe {
            return Err(Error::InvalidProof);
        }
        Ok(Self {
            kind: "genesis",
            wire_limit: signed::MAX_BYTES,
            fields: vec![
                bytes(network),
                bytes(admin),
                commitment("directory", &[admin])?,
                bytes(safe),
                names(ROLES),
                Map(vec![
                    ("memberCapabilities".into(), names(&["invite"])),
                    (
                        "founderCapabilities".into(),
                        names(&["remove", "trust", "withdrawTrust"]),
                    ),
                    (
                        "trustedCapabilities".into(),
                        names(&["remove", "trust", "withdrawTrust"]),
                    ),
                    ("trustedThreshold".into(), Unsigned(3)),
                    ("safeCapabilities".into(), names(ORDINARY)),
                ]),
            ],
        })
    }

    pub(super) fn control(
        network: Id,
        parents: &[Id],
        issuers: &[Id],
        target: &Member,
        action: &Action,
    ) -> Result<Self, Error> {
        let mut wire_limit = signed::MAX_BYTES;
        let mut fields = vec![bytes(network), commitment("parents", parents)?];
        let mut general = None;
        let kind = match action {
            Action::Invite { .. } => {
                let [issuer] = issuers else {
                    return Err(Error::Unauthorized);
                };
                fields.extend([bytes(*issuer), bytes(target.id)]);
                "netInvite"
            }
            Action::Device { device, request }
            | Action::DeviceAfter {
                device, request, ..
            } => {
                if issuers != [target.id] {
                    return Err(Error::Unauthorized);
                }
                // Both signed records share one 4 MiB JSON relay budget,
                // even if each carries optional extensions.
                let budget = if matches!(action, Action::DeviceAfter { .. }) {
                    heads::wire_limit(parents.len(), std::iter::empty(), true)?
                } else {
                    signed::MAX_BYTES
                };
                wire_limit = (budget - 1024)
                    .checked_sub(request.wire.len())
                    .ok_or(signed::Error::Limit)?;
                fields.extend([bytes(target.id), bytes(*device)]);
                if let Action::DeviceAfter { admission, .. } = action {
                    fields.push(bytes(*admission));
                    "netDeviceAfter"
                } else {
                    "netDevice"
                }
            }
            Action::SignIn {
                device,
                admission,
                evidence,
                ..
            } => {
                if issuers != [target.id] {
                    return Err(Error::Unauthorized);
                }
                fields.extend([
                    bytes(target.id),
                    bytes(*device),
                    bytes(*admission),
                    bytes(evidence.grant),
                ]);
                let mut statement = Self::new("netSignInDevice", fields, SIGN_IN);
                statement.wire_limit = super::signin::MAX_PROOF;
                return Ok(statement);
            }
            Action::Revoke { rekey, heads, .. } => {
                if issuers != [target.id] {
                    return Err(Error::Unauthorized);
                }
                wire_limit =
                    heads::wire_limit(parents.len(), std::iter::once(heads.as_slice()), true)?
                        .checked_sub(rekey.wraps.len() * rekey::wraps::WIDTH)
                        .ok_or(signed::Error::Limit)?;
                fields.extend([
                    bytes(target.id),
                    bytes(rekey.parent),
                    bytes(rekey.device),
                    bytes(rekey.public),
                    Bytes(rekey::wraps::pack(&rekey.wraps)),
                    positions(heads)?,
                ]);
                "netRevokeDevice"
            }
            Action::EnableGeneralFiles { conversation } => {
                general = Some((*conversation, Feature::Files.grant()));
                "netEnableGeneralFiles"
            }
            Action::EnableGeneralNotes { conversation } => {
                general = Some((*conversation, Feature::Notes.grant()));
                "netEnableGeneralNotes"
            }
            Action::EnableGeneralCalendar { conversation } => {
                general = Some((*conversation, Feature::Calendar.grant()));
                "netEnableGeneralCalendar"
            }
            Action::Control {
                conversation,
                scope,
                effect,
                critical,
                feature,
                payload,
            } => {
                if issuers != [target.id] {
                    return Err(Error::Unauthorized);
                }
                // Bound detached data before copying it. Leave room for
                // both copies in the JSON relay, even with extensions.
                if scope.len() > 64
                    || effect.len() > 64
                    || feature.len() > 64
                    || payload.len() > 256 * 1024
                {
                    return Err(signed::Error::Limit.into());
                }
                // Reserve the detached payload and escaped text in addition
                // to the parent IDs and framing covered by wire_limit.
                let budget = heads::wire_limit(parents.len(), std::iter::empty(), true)?
                    .checked_sub(payload.len() + 1024)
                    .ok_or(signed::Error::Limit)?;
                fields.extend([
                    bytes(target.id),
                    bytes(*conversation),
                    Text(scope.clone()),
                    Text(effect.clone()),
                    Bool(*critical),
                    Text(feature.clone()),
                    Bytes(payload.clone()),
                ]);
                let mut statement = Self::new("netControl", fields, &[]);
                statement.wire_limit = budget;
                return Ok(statement);
            }
            Action::Account {
                effect,
                critical,
                feature,
                payload,
            } => {
                if issuers != [target.id] {
                    return Err(Error::Unauthorized);
                }
                if effect.is_empty() || feature.is_empty() {
                    return Err(Error::InvalidProof);
                }
                if effect.len() > 64 || feature.len() > 64 || payload.len() > 256 * 1024 {
                    return Err(signed::Error::Limit.into());
                }
                // The relay contains both byte arrays and two possibly
                // JSON-escaped strings (at most 6 bytes per input byte).
                let budget = heads::wire_limit(parents.len(), std::iter::empty(), true)?
                    .checked_sub(payload.len() + 256)
                    .ok_or(signed::Error::Limit)?;
                fields.extend([
                    bytes(target.id),
                    Text(effect.clone()),
                    Bool(*critical),
                    Text(feature.clone()),
                    Bytes(payload.clone()),
                ]);
                let mut statement = Self::new("netAccount", fields, &[]);
                statement.wire_limit = budget.min(signed::MAX_BYTES);
                return Ok(statement);
            }
            Action::Trust(_) | Action::WithdrawTrust(_) => {
                fields.extend([
                    Array(issuers.iter().copied().map(bytes).collect()),
                    bytes(target.id),
                ]);
                if matches!(action, Action::Trust(_)) {
                    "netTrust"
                } else {
                    "netWithdrawTrust"
                }
            }
            Action::Remove { heads, names, .. } => {
                if !names.is_empty()
                    && (names.len() != heads.len() || names.iter().all(|n| n.legacy()))
                {
                    return Err(Error::InvalidProof);
                }
                wire_limit = heads::removal_limit(
                    parents.len(),
                    heads.iter().map(Vec::as_slice),
                    issuers.len() == 1,
                    names.iter().filter(|n| !n.legacy()).count(),
                )?;
                // Name both the selected revision and the stable account
                // being removed. Empty outer array = unsigned proposal;
                // empty byte string = one signer saw no posts.
                fields.extend([
                    Array(issuers.iter().copied().map(bytes).collect()),
                    bytes(stable(target.root)?),
                    bytes(target.id),
                    Array(
                        heads
                            .iter()
                            .enumerate()
                            .map(|(i, list)| match names.get(i) {
                                Some(name) => name.observation(list),
                                None => positions(list),
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                ]);
                "netRemove"
            }
        };
        let required = match (
            matches!(action, Action::Remove { .. } | Action::Revoke { .. }),
            parents.len() > PAGE,
        ) {
            (false, false) => ROLES,
            (false, true) => PAGED,
            (true, false) => RUNS,
            (true, true) => SUPPORTED,
        };
        if let Some((conversation, _)) = general {
            if issuers != [target.id] {
                return Err(Error::Unauthorized);
            }
            fields.extend([bytes(target.id), bytes(conversation)]);
        }
        let mut statement = Self::new(kind, fields, required);
        if let Action::Revoke {
            sign_in: Some((grant, sibling)),
            ..
        } = action
        {
            let [.., Array(required), Map(extensions)] = statement.fields.as_mut_slice() else {
                unreachable!("control requirements and extensions")
            };
            required.push(Text(REMOVE_SIGN_IN.into()));
            extensions.push((
                REMOVE_SIGN_IN.into(),
                Array(vec![bytes(*grant), bytes(*sibling)]),
            ));
        }
        if statement.has_positions() {
            statement.removal_requirements();
        }
        if let Some((_, grant)) = general {
            statement.extensions().push(grant);
        }
        statement.wire_limit = wire_limit;
        Ok(statement)
    }
}

/// Local inputs only. The endpoint and everyday signing key both prove
/// possession, either at account creation or in a pairing request.
pub struct Device<'a> {
    pub incarnation: Id,
    pub endpoint: &'a SigningKey,
    pub signing_key: &'a SigningKey,
}

#[derive(Clone, Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(super) struct Certificate {
    pub incarnation: Id,
    pub endpoint: PublicKey,
    pub signing_key: PublicKey,
    pub recipient_key: Option<Id>,
    // Initial certificates belong to every admission. A paired device
    // requires a root authorization for the particular admission used.
    pub pairings: Option<BTreeSet<(Id, Id)>>, // (admission, netDevice)
}

/// Public evidence from a new device. Verify under the independently
/// obtained pin and revision before comparing the digest on both devices.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceRequest {
    incarnation: Id,
    endpoint: PublicKey,
    signing_key: PublicKey,
    recipient: Id,
    wire: Vec<u8>,
}

impl DeviceRequest {
    pub(super) fn wire(&self) -> &[u8] {
        &self.wire
    }

    pub fn new(pin: Pin, account: Id, device: &Device<'_>, recipient: Id) -> Result<Self, Error> {
        let mut request = Self {
            incarnation: device.incarnation,
            endpoint: public(device.endpoint),
            signing_key: public(device.signing_key),
            recipient,
            wire: vec![],
        };
        request.wire = request
            .statement(pin, account)?
            .sign(&[device.endpoint, device.signing_key])?;
        Ok(request)
    }

    fn statement(&self, pin: Pin, account: Id) -> Result<Statement, Error> {
        let mut keys = BTreeSet::from([self.endpoint, self.signing_key]);
        if keys.len() != 2 {
            return Err(Error::IdentityConflict);
        }
        insert_recipient(&mut keys, self.recipient)?;
        Ok(Statement::new(
            "deviceRequest",
            vec![
                bytes(pin.network),
                bytes(pin.genesis),
                bytes(pin.initial_key),
                bytes(pin.safe_conversation),
                bytes(account),
                bytes(self.incarnation),
                bytes(self.endpoint),
                bytes(self.signing_key),
                bytes(self.recipient),
                names(&["invite", "post"]),
            ],
            &[],
        ))
    }

    /// The authenticated statement ID doubles as the device ID. This
    /// proves possession of both signing keys, not account authorization.
    pub fn verify(&self, pin: Pin, account: Id) -> Result<Id, Error> {
        self.statement(pin, account)?
            .verify(&self.wire, &[self.endpoint, self.signing_key])
    }

    pub fn endpoint(&self) -> Id {
        self.endpoint
    }

    pub fn signing_key(&self) -> Id {
        self.signing_key
    }

    pub fn recipient(&self) -> Id {
        self.recipient
    }

    pub(super) fn certificate(&self) -> Certificate {
        Certificate {
            incarnation: self.incarnation,
            endpoint: self.endpoint,
            signing_key: self.signing_key,
            recipient_key: Some(self.recipient),
            pairings: Some(BTreeSet::new()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceProof {
    incarnation: Id,
    endpoint: PublicKey,
    signing_key: PublicKey,
    // Only interim proofs repeat the signed positional key in JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipient_key: Option<Id>,
    wire: Vec<u8>,
}

impl DeviceProof {
    fn statement(&self, network: Id, account: Id) -> Statement {
        Statement::new(
            "device",
            vec![
                bytes(network),
                bytes(account),
                bytes(self.incarnation),
                bytes(self.endpoint),
                bytes(self.signing_key),
                self.recipient_key.map_or(Null, bytes),
                names(&["invite", "post"]),
            ],
            &[],
        )
    }

    fn issue(
        network: Id,
        account: Id,
        root: &SigningKey,
        device: &Device<'_>,
        recipient_key: Option<Id>,
    ) -> Result<Self, Error> {
        let mut cert = Self {
            incarnation: device.incarnation,
            endpoint: public(device.endpoint),
            signing_key: public(device.signing_key),
            recipient_key: None,
            wire: vec![],
        };
        let mut statement = cert.statement(network, account);
        if let Some(key) = recipient_key {
            statement.extensions().push((RECIPIENT.into(), bytes(key)));
        }
        cert.wire = statement.sign(&[root, device.endpoint, device.signing_key])?;
        Ok(cert)
    }
}

/// A signed initial revision and all of its certified devices. Can be sent
/// to an inviter without disclosing any private key.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub(super) root: PublicKey,
    // Only interim proofs need this detached input to archiveKeysRoot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_key: Option<Id>,
    record: Vec<u8>,
    devices: Vec<DeviceProof>,
}

fn stable(root: PublicKey) -> Result<Id, Error> {
    Ok(signed::hash("account", &bytes(root))?)
}

// The interim key, if present, has already been checked against the signed
// positional fields. Never treat a malformed or second claim as absent.
fn recipient(
    extensions: &[(String, Value)],
    name: &str,
    interim: Option<Id>,
) -> Result<Option<Id>, Error> {
    match extensions.iter().find(|(key, _)| key == name) {
        None => Ok(interim),
        Some((_, Bytes(key))) if interim.is_none() => Ok(Some(
            key.as_slice().try_into().map_err(|_| Error::InvalidProof)?,
        )),
        Some(_) => Err(Error::InvalidProof),
    }
}

pub(super) fn insert_recipient(keys: &mut BTreeSet<Id>, key: Id) -> Result<(), Error> {
    if !keys.insert(key) {
        return Err(Error::IdentityConflict);
    }
    #[cfg(all(
        feature = "recovery-worker",
        target_arch = "wasm32",
        target_os = "unknown"
    ))]
    return signed::worker::recipient(key, || validate_recipient(key));
    #[cfg(not(all(
        feature = "recovery-worker",
        target_arch = "wasm32",
        target_os = "unknown"
    )))]
    validate_recipient(key)
}

fn validate_recipient(key: Id) -> Result<(), Error> {
    // Require the canonical encoding of a nonzero prime-order point, as
    // produced by X25519 key generation. Clamping would erase a torsion
    // component, letting a different encoding act as the same recipient.
    let point = MontgomeryPoint(key)
        .to_edwards(0)
        .ok_or(Error::InvalidProof)?;
    let canonical = point.to_montgomery().to_bytes();
    if canonical != key || point.is_small_order() || !point.is_torsion_free() {
        return Err(Error::InvalidProof);
    }
    Ok(())
}

impl Account {
    /// New admissions require recovery even when joining a legacy network.
    pub fn verify_signup(&self, network: Id) -> Result<Id, Error> {
        let member = self.member(network)?;
        if !member.recovery.is_anchored() {
            return Err(Error::Unauthorized);
        }
        Ok(member.id)
    }

    // Avoid a circular commitment: the code signs the *complete* account
    // statement minus just the anchor. The root then signs both together.
    fn initial_context(network: Id, revision: Id) -> Result<(Id, Id), Error> {
        Ok((signed::hash(recovery::ANCHOR, &bytes(network))?, revision))
    }

    pub fn recovery_context(&self, network: Id) -> Result<(Id, Id), Error> {
        let member = self.member(network)?;
        if member.history_key.is_none() || member.recovery.current().is_some() {
            return Err(Error::InvalidProof);
        }
        Self::initial_context(network, member.id)
    }

    /// Install the offline authority before handing this revision to
    /// genesis or an inviter. A different anchor changes the admitted ID.
    pub fn pin_recovery(
        mut self,
        network: Id,
        root: &SigningKey,
        signing: &SigningKey,
        recovery_recipient: Id,
        wrap: [u8; 80],
    ) -> Result<Self, Error> {
        let (domain, revision) = self.recovery_context(network)?;
        let record = signed::verify(&self.record, &[public(root)], SUPPORTED)?;
        let mut fields = record.fields().ok_or(Error::Unsupported)?.to_vec();
        let Some(Map(extensions)) = fields.last_mut() else {
            return Err(Error::InvalidProof);
        };
        let generation =
            recipient(extensions, HISTORY, self.history_key)?.ok_or(Error::InvalidProof)?;
        let authority = Recovery {
            signing: public(signing),
            recipient: recovery_recipient,
            wraps: BTreeMap::from([(generation, wrap)]),
        };
        let payload = authority.payload(domain, revision, &[], signing)?;
        extensions.push((recovery::ANCHOR.into(), Bytes(payload)));
        self.record = signed::sign("account", &fields, &[root])?;
        self.verify(network)?;
        Ok(self)
    }

    pub fn certify(network: Id, key: &SigningKey, devices: &[Device<'_>]) -> Result<Self, Error> {
        Self::certify_named(network, key, devices, None)
    }

    pub fn valid_name(name: &str) -> bool {
        account_name(name).is_some()
    }

    pub fn certify_named(
        network: Id,
        key: &SigningKey,
        devices: &[Device<'_>],
        name: Option<&str>,
    ) -> Result<Self, Error> {
        Self::issue(network, key, devices, name, &[], None)
    }

    /// Certify one X25519 public key per device, in input order, and a
    /// separate account history public key for this generation.
    pub fn certify_recipients(
        network: Id,
        key: &SigningKey,
        devices: &[Device<'_>],
        name: Option<&str>,
        recipients: &[Id],
        history_key: Id,
    ) -> Result<Self, Error> {
        if recipients.len() != devices.len() {
            return Err(Error::InvalidProof);
        }
        Self::issue(network, key, devices, name, recipients, Some(history_key))
    }

    fn issue(
        network: Id,
        key: &SigningKey,
        devices: &[Device<'_>],
        name: Option<&str>,
        recipients: &[Id],
        history_key: Option<Id>,
    ) -> Result<Self, Error> {
        let root = public(key);
        let account = stable(root)?;
        let devices = devices
            .iter()
            .enumerate()
            .map(|(i, device)| {
                DeviceProof::issue(network, account, key, device, recipients.get(i).copied())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut proof = Self {
            root,
            history_key: None,
            record: vec![],
            devices,
        };
        let certified = proof.certificates(network, account)?;
        proof.check_keys(&certified, history_key)?;
        let mut revision = proof.revision(network, account, &certified)?;
        if let Some(key) = history_key {
            revision.extensions().push((HISTORY.into(), bytes(key)));
        }
        if let Some(name) = name {
            let name = account_name(name).ok_or(Error::InvalidProof)?;
            revision
                .extensions()
                .push(("displayName".into(), Text(name.into_owned())));
        }
        proof.record = revision.sign(&[key])?;
        Ok(proof)
    }

    fn certificates(&self, network: Id, account: Id) -> Result<BTreeMap<Id, Certificate>, Error> {
        if self.devices.is_empty() || self.devices.len() > 256 {
            return Err(Error::InvalidProof);
        }
        let mut devices = BTreeMap::new();
        let mut incarnations = BTreeSet::new();
        for device in &self.devices {
            let record = device.statement(network, account).authenticate(
                &device.wire,
                &[self.root, device.endpoint, device.signing_key],
            )?;
            let Some([.., Map(extensions)]) = record.fields() else {
                return Err(Error::Unsupported);
            };
            if device.recipient_key.is_some() != self.history_key.is_some() {
                return Err(Error::InvalidProof);
            }
            if !incarnations.insert(device.incarnation) {
                return Err(Error::IdentityConflict);
            }
            devices.insert(
                record.id(),
                Certificate {
                    incarnation: device.incarnation,
                    endpoint: device.endpoint,
                    signing_key: device.signing_key,
                    recipient_key: recipient(extensions, RECIPIENT, device.recipient_key)?,
                    pairings: None,
                },
            );
        }
        Ok(devices)
    }

    fn check_keys(
        &self,
        devices: &BTreeMap<Id, Certificate>,
        history_key: Option<Id>,
    ) -> Result<(), Error> {
        let mut keys = BTreeSet::from([self.root]);
        // Detect cross-role reuse before interpreting any signing key as
        // an X25519 point, independent of certificate order.
        for device in devices.values() {
            for key in [device.endpoint, device.signing_key] {
                if !keys.insert(key) {
                    return Err(Error::IdentityConflict);
                }
            }
        }
        if let Some(key) = history_key {
            insert_recipient(&mut keys, key)?;
        }
        for device in devices.values() {
            if device.recipient_key.is_some() != history_key.is_some() {
                return Err(Error::InvalidProof);
            }
            if let Some(key) = device.recipient_key {
                insert_recipient(&mut keys, key)?;
            }
        }
        Ok(())
    }

    fn revision(
        &self,
        network: Id,
        account: Id,
        devices: &BTreeMap<Id, Certificate>,
    ) -> Result<Statement, Error> {
        let ids: Vec<_> = devices.keys().copied().collect();
        Ok(Statement::new(
            "account",
            vec![
                bytes(network),
                bytes(account),
                Unsigned(1),
                Null,
                bytes(self.root),
                commitment("devices", &ids)?,
                commitment("archiveKeys", self.history_key.as_slice())?,
            ],
            &[],
        ))
    }

    /// Authenticate the proof and return its revision ID. Only the pinned
    /// genesis or a verified member invitation grants network membership.
    pub fn verify(&self, network: Id) -> Result<Id, Error> {
        Ok(self.member(network)?.id)
    }

    pub(super) fn member(&self, network: Id) -> Result<Member, Error> {
        let account = stable(self.root)?;
        let devices = self.certificates(network, account)?;
        let mut statement = self.revision(network, account, &devices)?;
        let record = statement.authenticate(&self.record, &[self.root])?;
        let Some([.., Map(extensions)]) = record.fields() else {
            return Err(Error::Unsupported);
        };
        let history_key = recipient(extensions, HISTORY, self.history_key)?;
        self.check_keys(&devices, history_key)?;
        // Names are optional display hints, never authority. Normalize only
        // the projection; even an unusable claim stays in the signed record.
        let display_name = extensions.iter().find_map(|(key, value)| match value {
            Text(name) if key == "displayName" => Some(account_name(name)?.into_owned()),
            _ => None,
        });
        // The service signs the revision before either enrollment or the
        // offline anchor. The offline anchor in turn covers the receipt.
        statement.extensions().extend(
            extensions
                .iter()
                .filter(|(k, _)| k != recovery::ANCHOR)
                .cloned(),
        );
        let enrollment = Enrollment::verify(network, self.root, &statement)?;
        let mut member = Member {
            id: record.id(),
            stable: account,
            signup_name: display_name.clone(),
            display_name,
            root: self.root,
            successors: BTreeMap::new(),
            resets: BTreeMap::new(),
            history_key,
            recovery: Default::default(),
            rotation: Default::default(),
            devices,
            admissions: BTreeSet::new(),
            trust: BTreeSet::new(),
            removal: None,
        };
        if let Some(enrollment) = enrollment {
            member.check_service(enrollment.service)?;
            member.recovery.enrollment = Some(enrollment);
        }
        if let Some((_, value)) = extensions.iter().find(|(k, _)| k == recovery::ANCHOR) {
            let Bytes(payload) = value else {
                return Err(Error::InvalidProof);
            };
            let base = signed::hash("record", &Array(statement.unsigned(&[self.root])?))?;
            let context = Self::initial_context(network, base)?;
            member.recovery = recovery::Evidence::anchored(&member, context, payload)?;
        }
        Ok(member)
    }
}
