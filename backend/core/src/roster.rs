//! Safe mode network proofs (doc/history.md). Supply the genesis pin and
//! previously accepted control IDs independently of the directory. Membership
//! does not prove possession on a live link. History key wraps are opaque;
//! only their recipients can verify the provisioned secret.

mod ancestry;
mod authority;
mod current_names;
pub mod direct;
#[cfg(feature = "chat")]
pub mod discord;
mod governance;
mod heads;
mod holders;
mod names;
mod projection;
mod records;
mod recovery;
mod rekey;
mod removal_names;
pub mod replacement;
mod reset;
pub mod signin;
mod verify;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use crate::{
    history::{Id, PostGrant},
    signed::{self, PublicKey, SigningKey},
};
use ancestry::Ancestry;
pub use authority::AccountAuthority;
pub use current_names::{AccountName, CurrentNames, MAX_ACCOUNT_NAME_BYTES};
pub use governance::{Contribution, Decision, Proposal};
pub use heads::{Head, SkippedRuns};
pub use holders::Holder;
pub use records::{Account, Device, DeviceRequest, Enrollment};
use records::{Certificate, Feature, Introduction, Statement, public};
pub use recovery::Recovery;
pub use rekey::HistoryRekey;
use removal_names::NameWitness;
pub use reset::AccountReset;

/// Local resource budgets, independent of the signed codec's page size.
/// Count IDs before copying, sorting or hashing a detached proof.
pub const MAX_SET_IDS: usize = 1 << 20;
const MAX_DIRECTORY_IDS: usize = 4 * MAX_SET_IDS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Record(signed::Error),
    InvalidProof,
    MissingParent,
    Unsupported,
    WrongPin,
    Stale,
    Unauthorized,
    IdentityConflict,
}

impl From<signed::Error> for Error {
    fn from(error: signed::Error) -> Self {
        Self::Record(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub network: Id,
    pub safe_conversation: Id,
    pub initial_key: PublicKey,
    pub genesis: Id,
}

/// Portable, untrusted evidence. Keep signed bytes, including optional
/// extensions. Neither the signer hint nor the detached inputs are authority.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Directory {
    initial: Account,
    genesis: Vec<u8>,
    changes: Vec<Change>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    id: Id,
    issuers: Vec<Id>,
    parents: Vec<Id>,
    action: Action,
    wire: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Action {
    Invite {
        device: Id,
        proof: Account,
    },
    Device {
        device: Id,
        request: DeviceRequest,
    },
    DeviceAfter {
        device: Id,
        request: DeviceRequest,
        admission: Id,
    },
    Revoke {
        rekey: HistoryRekey,
        heads: Vec<Head>,
        /// Service grant and the older sibling signing this cut.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sign_in: Option<(Id, Id)>,
    },
    EnableGeneralFiles {
        conversation: Id,
    },
    Trust(Id),
    WithdrawTrust(Id),
    // One sorted list per signer, in public root order. The witnesses
    // travel with the control; each signer commits to exact event IDs.
    Remove {
        account: Id,
        #[serde(with = "heads::lists")]
        heads: Vec<Vec<Head>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        names: Vec<NameWitness>,
    },
    EnableGeneralNotes {
        conversation: Id,
    },
    EnableGeneralCalendar {
        conversation: Id,
    },
    // Frozen envelope for future founder actions. Extend the signed
    // feature/payload, not this enum: every Safe reader must decode it.
    Control {
        conversation: Id,
        scope: String,
        effect: String,
        critical: bool,
        feature: String,
        payload: Vec<u8>,
    },
    Account {
        effect: String,
        critical: bool,
        feature: String,
        payload: Vec<u8>,
    },
    SignIn {
        device: Id,
        request: DeviceRequest,
        admission: Id,
        evidence: Box<signin::Evidence>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Proof {
    Genesis { initial: Account, genesis: Vec<u8> },
    Change(Change),
}

impl Directory {
    /// Return the remaining detached-ID budget for local batch preparation.
    fn check_budget(&self) -> Result<usize, Error> {
        let limit = Error::Record(signed::Error::Limit);
        if self.changes.len() >= MAX_SET_IDS {
            return Err(limit);
        }
        let mut left = MAX_DIRECTORY_IDS - self.changes.len() - 1;
        for change in &self.changes {
            let detached = match &change.action {
                Action::Remove { heads, .. } => {
                    if heads.len() != change.issuers.len() {
                        return Err(Error::InvalidProof);
                    }
                    heads.iter().map(Vec::len).sum()
                }
                Action::Revoke {
                    rekey,
                    heads,
                    sign_in,
                } => rekey.wraps.len() + heads.len() + 2 * usize::from(sign_in.is_some()),
                Action::SignIn {
                    request, evidence, ..
                } => evidence.charge(change.parents.len(), request, change.wire.len())?,
                _ => 0,
            };
            if change.parents.len() > MAX_SET_IDS
                || detached > MAX_SET_IDS
                || change.issuers.len() > 3
            {
                return Err(limit);
            }
            left = left
                .checked_sub(change.parents.len() + detached)
                .ok_or(limit)?;
        }
        Ok(left)
    }

    /// Generate `network` and `safe_conversation` independently at random.
    /// Readers can obtain the pin directly from their trusted inviter.
    pub fn genesis(
        network: Id,
        safe_conversation: Id,
        root: &SigningKey,
        initial: Account,
    ) -> Result<(Pin, Self), Error> {
        let initial_key = public(root);
        if initial.root != initial_key {
            return Err(Error::WrongPin);
        }
        let admin = initial.verify(network)?;
        let statement = Statement::genesis(network, safe_conversation, admin)?.with_general();
        let genesis = statement.sign(&[root])?;
        let pin = Pin {
            network,
            safe_conversation,
            initial_key,
            genesis: statement.verify(&genesis, &[initial_key])?,
        };
        Ok((
            pin,
            Self {
                initial,
                genesis,
                changes: vec![],
            },
        ))
    }

    /// Pass `pin.genesis` for first provisioning or an exact saved set digest
    /// for reopening. To accept additions, use `verify_extending` instead.
    pub fn verify(&self, pin: &Pin, saved_tip: Id) -> Result<Roster, Error> {
        let roster = self.verify_extending(pin, &[pin.genesis])?;
        if saved_tip != pin.genesis && saved_tip != roster.tip() {
            return Err(Error::Stale);
        }
        Ok(roster)
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
struct Member {
    id: Id,
    stable: Id,
    signup_name: Option<String>,
    display_name: Option<String>,
    root: PublicKey,
    successors: BTreeMap<Id, PublicKey>,
    resets: BTreeMap<Id, AccountReset>,
    history_key: Option<Id>,
    recovery: recovery::Evidence,
    rotation: rekey::Rotation,
    devices: BTreeMap<Id, Certificate>,
    admissions: BTreeSet<Id>,
    trust: BTreeSet<Id>,
    // netRemove covers every revision of this root, with one shared cut.
    removal: Option<Arc<Removal>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Removal {
    notice: Id,
    name: removal_names::CutName,
    // Only causally independent decisions can supply run tips.
    decisions: BTreeSet<Id>,
    // A mixed trustee list can lose some tips. The founder may have
    // witnessed the very same event, so suppress only the trustee's path.
    overridden: BTreeSet<(Id, Id)>,
}

impl Removal {
    fn new(notice: Id) -> Self {
        Self {
            notice,
            name: Default::default(),
            decisions: BTreeSet::new(),
            overridden: BTreeSet::new(),
        }
    }

    fn include(&mut self, change: &Change) {
        self.decisions.insert(change.id);
    }
}

impl Certificate {
    fn keys(&self) -> impl Iterator<Item = PublicKey> {
        [self.endpoint, self.signing_key].into_iter()
    }

    fn all_keys(&self) -> impl Iterator<Item = Id> {
        self.keys().chain(self.recipient_key)
    }

    // The issuer of a paired invitation cites the authorization directly;
    // the authorization identifies the admission that goes on posts.
    fn paths<'a>(&'a self, member: &'a Member) -> impl Iterator<Item = (Id, Id)> + 'a {
        let initial = self.pairings.is_none().then_some(&member.admissions);
        let paired = self
            .pairings
            .iter()
            .flatten()
            .filter(|(id, _)| member.admissions.contains(id))
            .copied();
        initial
            .into_iter()
            .flatten()
            .map(|&id| (id, id))
            .chain(paired)
    }

    fn authorized(&self, admission: &Id, observed: impl Fn(&Id) -> bool) -> bool {
        self.pairings.as_ref().is_none_or(|paths| {
            paths
                .iter()
                .any(|(id, control)| id == admission && observed(control))
        })
    }
}

impl Member {
    fn reset_keys(&self) -> impl Iterator<Item = Id> + '_ {
        self.resets
            .values()
            .map(|r| &r.recovery)
            .chain(self.recovery.replacements.values().map(|(_, r)| r))
            .flat_map(|r| [r.signing, r.recipient])
    }

    // Only keys that signed a proof of possession can dispute another
    // revision's authority. Anyone can copy an X25519 public key.
    fn keys(&self) -> impl Iterator<Item = PublicKey> + '_ {
        std::iter::once(self.root)
            .chain(self.successors.values().copied())
            .chain(self.devices.values().flat_map(Certificate::keys))
    }

    fn observed(&self, grant: &PostGrant, includes: impl Fn(&Id) -> bool) -> bool {
        self.admissions.contains(&grant.membership)
            && includes(&grant.membership)
            && self.devices.get(&grant.device).is_some_and(|device| {
                device.signing_key == grant.signing_key
                    && device.authorized(&grant.membership, includes)
            })
    }

    // Concurrent authorizations are independent. Check a received pairing
    // against the original revision; project conflicts between siblings
    // after authentication. Local signers reject even known sibling reuse.
    fn check_device(&self, new: &Certificate, local: bool) -> Result<(), Error> {
        let keys = BTreeSet::from_iter(new.all_keys());
        if keys.contains(&self.root)
            || local && self.successors.values().any(|k| keys.contains(k))
            || local && self.reset_keys().any(|k| keys.contains(&k))
            || self.recovery.anchor_conflicts(&keys)
            || self.generations().any(|id| keys.contains(&id))
            || self.devices.values().any(|d| {
                (local || d.pairings.is_none())
                    && (d.incarnation == new.incarnation || d.all_keys().any(|k| keys.contains(&k)))
            })
        {
            return Err(Error::IdentityConflict);
        }
        Ok(())
    }

    fn admitted(&self) -> bool {
        self.removal.is_none() && !self.admissions.is_empty()
    }

    fn is_founder(&self, pin: &Pin) -> bool {
        self.root == pin.initial_key && self.admissions.contains(&pin.genesis)
    }

    fn grant(&self, membership: Id, device: Id) -> PostGrant {
        PostGrant {
            membership,
            account: self.id,
            device,
            signing_key: self.devices[&device].signing_key,
        }
    }
}

/// The pinned genesis's optional `defaultChannel` policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultChannel {
    /// Legacy genesis with Safe mode alone.
    Absent,
    /// The exact read-and-post grant, with its derived conversation ID.
    General(Id),
    /// A signed policy this reader cannot apply. Safe mode remains available.
    Unsupported,
}

impl DefaultChannel {
    fn general(self) -> Option<Id> {
        match self {
            Self::General(id) => Some(id),
            Self::Absent | Self::Unsupported => None,
        }
    }
}

/// Highest introduction level understood for critical founder decisions.
/// Independent of chat transport negotiation and account controls.
pub const FOUNDER_CONTROL_LEVEL: u32 = 3;
const DISCORD_REVOCATION_LEVEL: u32 = 2;
const HOLDER_LEVEL: u32 = 3;

/// Only genesis can open General. Founder controls can add independent
/// rights to that channel, never change its identity or its text policy.
#[derive(Clone, Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
struct GeneralPolicy {
    channel: DefaultChannel,
    features: BTreeSet<Feature>,
    revoked_discord: BTreeSet<Id>,
    holders: BTreeMap<Id, Holder>,
    requires_update: bool,
    ignored: Option<(Id, Id)>,
}

/// Independent first freezes of each revision, never a stable-root cut.
#[derive(Clone, Debug, Default)]
struct AccountUpdates(BTreeMap<Id, BTreeSet<Id>>);

impl AccountUpdates {
    // A stale writer can omit the freeze from its parents. Only authority
    // already observed by every applicable freeze can survive the union.
    fn witnessed(
        &self,
        change: &Change,
        snapshot: Option<&Id>,
        ancestry: &Ancestry,
        members: &BTreeMap<Id, Member>,
    ) -> bool {
        change.issuers.iter().all(|issuer| {
            self.0.get(issuer).is_none_or(|ids| {
                ids.iter().all(|id| {
                    !members[issuer].freeze_active(id, snapshot, ancestry)
                        || ancestry.includes(id, &change.id)
                })
            })
        })
    }

    // Dispatch only after authenticating the root and resolving its signed
    // snapshot. Descendants of an opaque freeze are themselves relay-only.
    fn apply(&mut self, change: &Change, ancestry: &Ancestry, members: &BTreeMap<Id, Member>) {
        let Action::Account {
            critical, effect, ..
        } = &change.action
        else {
            unreachable!()
        };
        let account = change.issuers[0];
        if change.enrollment().is_none()
            && change.succession().is_none()
            && change.reset().is_none()
            && change.replacement().is_none()
            && (*critical || effect != "add")
        {
            let freezes = self.0.entry(account).or_default();
            if !freezes
                .iter()
                .any(|id| members[&account].freeze_active(id, Some(&change.id), ancestry))
            {
                freezes.insert(change.id);
            }
        }
    }
}

/// A verified set, never a deserialized projection.
#[derive(Clone, Debug)]
pub struct Roster {
    pin: Pin,
    sign_ins: BTreeMap<Id, signin::Notice>,
    general: GeneralPolicy,
    updates: AccountUpdates,
    directory: Directory,
    controls: Vec<Id>,
    ancestry: Ancestry,
    tip: Id,
    members: BTreeMap<Id, Member>,
    disputed: BTreeSet<PublicKey>,
}

impl Roster {
    pub fn pin(&self) -> Pin {
        self.pin
    }

    pub fn network(&self) -> Id {
        self.pin.network
    }

    pub fn safe_conversation(&self) -> Id {
        self.pin.safe_conversation
    }

    pub fn default_channel(&self) -> DefaultChannel {
        self.general.channel
    }

    /// A newer critical founder control pauses sending outside Safe.
    /// The frozen audience rules still apply to Safe text.
    pub fn requires_update(&self) -> bool {
        self.general.requires_update
    }

    /// Founder account and an example record to identify a reader bug.
    /// The signed record stays available under its full ID for reporting.
    pub fn ignored_founder_control(&self) -> Option<(Id, Id)> {
        self.general.ignored
    }

    /// A critical or unrecognized effect suspends this revision alone.
    pub fn account_requires_update(&self, account: &Id) -> bool {
        self.updates.0.contains_key(account)
    }

    /// Frozen revision IDs in byte order, including any later removed.
    pub fn accounts_requiring_update(&self) -> impl Iterator<Item = Id> + '_ {
        self.updates.0.keys().copied()
    }

    /// A writer with less feature support may have had to exclude these
    /// revisions. This is evidence for an omission, never authorization.
    pub fn potential_account_holds(&self) -> BTreeSet<Id> {
        self.directory
            .changes
            .iter()
            .filter_map(|c| match &c.action {
                Action::Account {
                    critical, effect, ..
                } if *critical || effect != "add" => Some(c.issuers[0]),
                _ => None,
            })
            .collect()
    }

    /// Only the signed invitation policy can enable the public channel.
    pub fn general_conversation(&self) -> Option<Id> {
        self.default_channel().general()
    }

    /// A text grant alone never authorizes file offers or transfers.
    pub fn general_files(&self) -> bool {
        self.has_feature(Feature::Files)
    }

    /// Shared notes require an explicit edit grant in General.
    pub fn general_notes(&self) -> bool {
        self.has_feature(Feature::Notes)
    }

    /// General events and RSVPs require the full signed calendar grant.
    pub fn general_calendar(&self) -> bool {
        self.has_feature(Feature::Calendar)
    }

    /// Safe's react capability does not grant reactions in General.
    pub fn general_reactions(&self) -> bool {
        self.has_feature(Feature::Reactions)
    }

    /// Posting in General and replying in Safe do not grant replies in General.
    pub fn general_replies(&self) -> bool {
        self.has_feature(Feature::Replies)
    }

    /// Watch sessions require the full signed host, join and control grant.
    pub fn general_watch(&self) -> bool {
        self.has_feature(Feature::Watch)
    }

    /// File rights alone do not authorize shared folders in General.
    pub fn general_folders(&self) -> bool {
        self.has_feature(Feature::Folders)
    }

    /// Public channel creation and posting require their own signed grant.
    pub fn general_channels(&self) -> bool {
        self.has_feature(Feature::Channels)
    }

    /// A revoked bridge cannot mirror any guild on this network, even
    /// with a new authorization. Other uses of the key are unaffected.
    pub fn discord_revoked(&self, bridge: Id) -> bool {
        self.general.revoked_discord.contains(&bridge)
    }

    /// Permanently retire a Discord bridge key. The public control binds
    /// the network genesis and key, never a guild or channel list.
    /// Like other founder controls it must be observed by a subsequent
    /// founder rotation or recovery to survive that change of authority.
    pub fn revoke_discord(&self, founder: &SigningKey, bridge: Id) -> Result<Self, Error> {
        if self.requires_update() {
            return Err(Error::Unsupported);
        }
        let signer = self.founder(founder)?;
        if self.discord_revoked(bridge) {
            return Ok(self.clone());
        }
        if !records::valid_bridge(bridge) {
            return Err(Error::InvalidProof);
        }
        self.extend(
            &[founder],
            vec![signer.id],
            self.history_frontier(),
            signer,
            Action::Control {
                conversation: self.pin.genesis,
                scope: "discordMirror".into(),
                effect: "revoke".into(),
                critical: true,
                feature: "bridgeKey".into(),
                payload: bridge.to_vec(),
            },
        )
    }

    fn has_feature(&self, feature: Feature) -> bool {
        self.general_conversation().is_some() && self.general.features.contains(&feature)
    }

    /// Add file rights to the pinned General channel.
    pub fn enable_general_files(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Files)
    }

    /// Allow members to edit shared notes in the pinned General channel.
    pub fn enable_general_notes(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Notes)
    }

    /// Allow members to use the calendar in the pinned General channel.
    pub fn enable_general_calendar(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Calendar)
    }

    /// Allow members to react in the pinned General channel.
    pub fn enable_general_reactions(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Reactions)
    }

    /// Allow members to reply in the pinned General channel.
    pub fn enable_general_replies(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Replies)
    }

    /// Allow members to use watch sessions in the pinned General channel.
    pub fn enable_general_watch(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Watch)
    }

    /// Allow members to share folders in the pinned General channel.
    pub fn enable_general_folders(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Folders)
    }

    /// Add the public channel grant to the pinned General conversation.
    pub fn enable_general_channels(&self, founder: &SigningKey) -> Result<Self, Error> {
        self.enable_general(founder, Feature::Channels)
    }

    // The initial founder can cite genesis alone. Later keys must also
    // demonstrate their authority through the succession chain.
    fn enable_general(&self, founder: &SigningKey, feature: Feature) -> Result<Self, Error> {
        if self.requires_update() {
            return Err(Error::Unsupported);
        }
        let conversation = self.general_conversation().ok_or(Error::Unauthorized)?;
        let signer = self.founder(founder)?;
        if self.general.features.contains(&feature) {
            return Ok(self.clone());
        }
        self.extend(
            &[founder],
            vec![signer.id],
            if signer.successors.is_empty() {
                vec![self.pin.genesis]
            } else {
                self.history_frontier()
            },
            signer,
            feature.control(conversation)?,
        )
    }

    /// General and Safe have independent writer sequences. A Safe removal
    /// position cannot authorize a newly offered General post.
    pub fn permits_general(&self, grant: &PostGrant) -> bool {
        !self.requires_update() && self.recognizes_general(grant)
    }

    /// Check incoming epoch evidence using the membership we understand.
    /// Never use this to authorize a new signature, relay or key release.
    pub fn recognizes_general(&self, grant: &PostGrant) -> bool {
        self.general_conversation().is_some() && self.allows(grant, false, || false)
    }

    /// Commitment to the set, **not** an author's membership ID.
    pub fn tip(&self) -> Id {
        self.tip
    }

    /// Genesis first, followed by all other statement IDs in byte order.
    /// Compare by set inclusion, not prefix or length.
    pub fn controls(&self) -> &[Id] {
        &self.controls
    }

    pub fn directory(&self) -> &Directory {
        &self.directory
    }

    /// Send each proof only after its parents. The set order used for
    /// rollback checking is independent of transmission order.
    pub fn relay_order(&self) -> &[Id] {
        self.ancestry.relay_order()
    }

    pub fn has_control(&self, id: &Id) -> bool {
        self.ancestry.contains(id)
    }

    // A certificate binds both signing keys. Even reuse across roles disables
    // the whole device, without withdrawing its account's other devices.
    fn usable(&self, device: &Certificate) -> bool {
        !self.disputed.contains(&device.endpoint) && !self.disputed.contains(&device.signing_key)
    }

    // A dispute suspends the ability to act, not the admission or the
    // trust term that administrators must be able to end. Only genesis
    // has a pin independent of the directory's key bindings.
    fn clear_authority(&self, member: &Member) -> Option<AccountAuthority> {
        let clear = |key: Id| key == self.pin.initial_key || !self.disputed.contains(&key);
        if self.account_requires_update(&member.id) || member.rotation.forked || !clear(member.root)
        {
            return None;
        }
        let authority = member.authority_term(None, &self.ancestry).ok()?;
        clear(authority.root).then_some(authority)
    }

    fn clear_root(&self, member: &Member) -> bool {
        self.clear_authority(member).is_some()
    }

    fn eligible(&self, member: &Member) -> bool {
        member.admitted() && self.clear_root(member)
    }

    fn cut(&self, member: &Member, device: &Id) -> Option<Id> {
        member
            .rotation
            .revoked
            .get(device)
            .and_then(|cuts| cuts.first().copied())
            .or_else(|| member.removal.as_ref().map(|cut| cut.notice))
            .or_else(|| self.updates.0.get(&member.id)?.first().copied())
    }

    /// Index passive proof candidates without expanding each cut's ancestry.
    /// Even a second claim without a cut disqualifies the endpoint.
    pub fn removal_notices(&self) -> impl Iterator<Item = (PublicKey, Id)> {
        let mut cuts = BTreeMap::new();
        for member in self.members.values() {
            if self.disputed.contains(&member.root) {
                continue;
            }
            for (device, cert) in &member.devices {
                if self.usable(cert) {
                    cuts.entry(cert.endpoint)
                        .and_modify(|cut| *cut = None)
                        .or_insert_with(|| self.cut(member, device));
                }
            }
        }
        cuts.into_iter().filter_map(|(key, cut)| Some((key, cut?)))
    }

    /// One effective device cut, removal or freeze and its exact ancestry.
    /// Never advertise concurrent branches or later admissions on a retired link.
    pub fn removal_notice(&self, endpoint: &PublicKey) -> Option<Vec<Id>> {
        let (_, id) = self.removal_notices().find(|(key, _)| key == endpoint)?;
        let mut notice: Vec<_> = self
            .ancestry
            .observed(&id)
            .map(|i| self.relay_order()[i])
            .collect();
        notice.push(id);
        Some(notice)
    }

    /// Detached local proof bundle, preserving the original signed wires.
    pub fn control(&self, id: &Id) -> Option<Vec<u8>> {
        let proof = if *id == self.pin.genesis {
            Proof::Genesis {
                initial: self.directory.initial.clone(),
                genesis: self.directory.genesis.clone(),
            }
        } else {
            let changes = &self.directory.changes;
            Proof::Change(changes[changes.binary_search_by_key(id, |c| c.id).ok()?].clone())
        };
        Some(serde_json::to_vec(&proof).expect("proof contains only byte arrays and records"))
    }

    pub fn append(&self, proof: &[u8]) -> Result<Self, Error> {
        self.append_all([proof])
    }

    /// A batch can supply dependencies in any order. A missing parent
    /// refuses the entire candidate; retain the bytes for a later union.
    pub fn append_all<'a>(
        &self,
        proofs: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, Error> {
        let mut directory = None;
        for bytes in proofs {
            match serde_json::from_slice(bytes).map_err(|_| Error::InvalidProof)? {
                Proof::Genesis { initial, genesis } => {
                    Directory {
                        initial,
                        genesis,
                        changes: vec![],
                    }
                    .check_genesis(&self.pin)?;
                }
                // An ID alone is not proof. Only the exact bytes already
                // verified here may bypass signature and projection checks.
                Proof::Change(change) if self.control(&change.id).as_deref() == Some(bytes) => {}
                Proof::Change(change) => directory
                    .get_or_insert_with(|| self.directory.clone())
                    .changes
                    .push(change),
            }
        }
        match directory {
            Some(directory) => directory.verify_extending(&self.pin, &self.controls),
            None => Ok(self.clone()),
        }
    }

    pub fn merge(&self, other: &Directory) -> Result<Self, Error> {
        self.merge_with_cache_words(other, ancestry::CACHE_WORDS)
    }

    fn merge_with_cache_words(&self, other: &Directory, words: usize) -> Result<Self, Error> {
        other.check_budget()?;
        other.check_genesis(&self.pin)?;
        let mut directory = self.directory.clone();
        directory.changes.extend_from_slice(&other.changes);
        directory.verify_extending_with_cache_words(&self.pin, &self.controls, words)
    }

    /// When the same revision has several valid invitations, any one
    /// suffices. Choose deterministically for new posts; keep all for replay.
    pub fn active(&self, endpoint: &PublicKey) -> Option<PostGrant> {
        self.members
            .values()
            .filter(|m| self.eligible(m))
            .find_map(|member| {
                member.devices.iter().find_map(|(&id, device)| {
                    if device.endpoint != *endpoint {
                        return None;
                    }
                    self.active_grant(member, id, device)
                })
            })
    }

    /// Stable account and endpoint, using the same admission, authority
    /// and device checks as `active`. Historical certificates do not suffice.
    pub fn active_endpoints(&self) -> impl Iterator<Item = (Id, PublicKey)> + '_ {
        self.members
            .values()
            .filter(|m| self.eligible(m))
            .flat_map(move |member| {
                member.devices.iter().filter_map(move |(&id, device)| {
                    self.active_grant(member, id, device)
                        .map(|_| (member.stable, device.endpoint))
                })
            })
    }

    fn active_grant(&self, member: &Member, id: Id, device: &Certificate) -> Option<PostGrant> {
        if !self.usable(device) || member.rotation.disabled(&id) {
            return None;
        }
        let (admission, _) = device.paths(member).next()?;
        Some(member.grant(admission, id))
    }

    /// Historical identity, including devices no longer allowed to connect.
    pub fn endpoint(&self, device: &Id) -> Option<PublicKey> {
        self.members
            .values()
            .find_map(|m| m.devices.get(device).map(|d| d.endpoint))
    }

    /// Pin the signer before interpreting historical evidence. This also
    /// finds retired devices; check the grant separately in the signed view.
    #[cfg(feature = "chat")]
    pub(crate) fn certified_signer(&self, revision: &Id, device: &Id) -> Option<PublicKey> {
        Some(self.members.get(revision)?.devices.get(device)?.signing_key)
    }

    /// Historical upper bound, including revoked devices. Removal changes
    /// eligibility, never the set of certificates already witnessed here.
    #[cfg(feature = "chat")]
    pub(crate) fn certified_device_count(&self, revision: &Id) -> usize {
        self.members.get(revision).map_or(0, |m| m.devices.len())
    }

    /// Recovery fences even a surviving device's old voice tenure. Root
    /// rotations are not resets, and conflicting recoveries have no winner.
    #[cfg(feature = "chat")]
    pub(crate) fn voice_term(&self, revision: &Id) -> Option<Id> {
        let member = self.members.get(revision)?;
        if member.rotation.conflicting_resets() {
            return None;
        }
        Some(
            member
                .latest_reset(None, &self.ancestry)
                .ok()?
                .unwrap_or(*revision),
        )
    }

    /// Certified directly in the account record. This does not imply
    /// possession of the current root, which may have moved in recovery.
    pub fn signup_device(&self, account: &Id, device: &Id) -> bool {
        self.members
            .get(account)
            .and_then(|m| m.devices.get(device))
            .is_some_and(|cert| cert.pairings.is_none())
    }

    /// Certified X25519 recipient, including historical devices. This does
    /// not grant access. Legacy and unknown devices have no recipient key.
    pub fn recipient_key(&self, device: &Id) -> Option<Id> {
        self.members
            .values()
            .find_map(|m| m.devices.get(device)?.recipient_key)
    }

    /// Resolve an endpoint to a unique historical account revision, even
    /// when the device can no longer connect. Never choose between claims.
    /// This identifies a governance target; it grants no authority.
    pub fn historical_account(&self, endpoint: &PublicKey) -> Option<Id> {
        let mut matches = self
            .members
            .values()
            .filter(|m| m.devices.values().any(|d| d.endpoint == *endpoint));
        let id = matches.next()?.id;
        matches.next().is_none().then_some(id)
    }

    /// Certified endpoints for review, including unusable devices. An
    /// unknown revision has no endpoints.
    pub fn historical_endpoints(&self, account: &Id) -> Vec<PublicKey> {
        self.members
            .get(account)
            .into_iter()
            .flat_map(|m| m.devices.values().map(|d| d.endpoint))
            .collect()
    }

    /// All certified revisions, including those without a usable endpoint.
    pub fn revisions(&self) -> impl Iterator<Item = Id> + '_ {
        self.members.keys().copied()
    }

    /// A removal binds the stable root, even across conflicting revisions.
    pub fn same_account(&self, left: &Id, right: &Id) -> bool {
        self.members
            .get(left)
            .is_some_and(|a| self.members.get(right).is_some_and(|b| a.root == b.root))
    }

    pub fn stable_account(&self, account: &Id) -> Option<Id> {
        Some(self.members.get(account)?.stable)
    }

    /// The account's own claim, not the local user's name for this person.
    pub fn display_name(&self, account: &Id) -> Option<&str> {
        let member = self.members.get(account)?;
        match member.removal.as_ref().map(|cut| &cut.name) {
            Some(removal_names::CutName::Witnessed(name)) => {
                name.as_deref().or(member.signup_name.as_deref())
            }
            _ => member.display_name.as_deref(),
        }
    }

    /// Verification keys for replay and review, never proof of current
    /// authority. A device certificate binds one stable root and signing
    /// key, even if two competing revisions carry the same certificate.
    pub fn historical_grants(&self) -> Vec<PostGrant> {
        self.collect_grants(true)
    }

    /// Candidate grants only. Use the channel's exact run check on admission.
    pub fn grants(&self) -> Vec<PostGrant> {
        self.collect_grants(false)
    }

    fn collect_grants(&self, historical: bool) -> Vec<PostGrant> {
        let mut grants = vec![];
        for member in self
            .members
            .values()
            .filter(|m| historical || self.clear_root(m))
        {
            let start = grants.len();
            for (&device, cert) in &member.devices {
                if historical || self.usable(cert) && !member.rotation.disabled(&device) {
                    grants.extend(cert.paths(member).map(|(id, _)| member.grant(id, device)));
                }
            }
            // Preserve admission order without crossing every pairing with
            // every invitation. Different controls can prove the same grant.
            if member.admissions.len() > 1 {
                grants[start..].sort_unstable_by_key(|g| (g.membership, g.device));
            }
        }
        grants.dedup();
        grants
    }

    pub(crate) fn witnessed_tips(&self) -> impl Iterator<Item = (Id, &Head)> {
        self.directory
            .changes
            .iter()
            .filter_map(|change| {
                let (lists, cut) = match &change.action {
                    Action::Remove { account, heads, .. } => {
                        let cut = self.members[account].removal.as_deref()?;
                        if !cut.decisions.contains(&change.id) {
                            return None;
                        }
                        (
                            heads.as_slice(),
                            Some((cut, &self.members[account].rotation)),
                        )
                    }
                    Action::Revoke { heads, .. } => (std::slice::from_ref(heads), None),
                    Action::Account { .. } if change.reset().is_some() => {
                        let reset = &self.members[&change.issuers[0]].resets[&change.id];
                        (std::slice::from_ref(&reset.heads), None)
                    }
                    _ => return None,
                };
                Some(
                    lists
                        .iter()
                        .flatten()
                        .filter(move |head| {
                            cut.is_none_or(|(c, rotation)| {
                                !c.overridden.contains(&(change.id, head.event))
                                    && !rotation.revoked.contains_key(&head.device)
                            })
                        })
                        .map(move |head| (change.id, head)),
                )
            })
            .flatten()
    }

    // A predecessor reached via two concurrent cuts must not inherit the
    // admission set of a third. Check the same decision at every step.
    pub(crate) fn witnessed_grant(&self, decision: &Id, grant: &PostGrant) -> bool {
        let Some(member) = self.members.get(&grant.account) else {
            return false;
        };
        // An account removal cannot reopen a device's own earlier cut.
        let decisions = member
            .rotation
            .revoked
            .get(&grant.device)
            .or_else(|| member.removal.as_ref().map(|cut| &cut.decisions));
        decisions.is_some_and(|cuts| cuts.contains(decision))
            && member.observed(grant, |id| self.ancestry.includes(decision, id))
    }

    pub(crate) fn allows(
        &self,
        grant: &PostGrant,
        accepted: bool,
        witnessed: impl FnOnce() -> bool,
    ) -> bool {
        let Some(member) = self.members.get(&grant.account) else {
            return false;
        };
        if !member.observed(grant, |_| true) {
            return false;
        }
        if member.removal.is_some() || member.rotation.revoked.contains_key(&grant.device) {
            return witnessed();
        }
        !member.rotation.disabled(&grant.device)
            && (accepted || self.clear_root(member) && self.usable(&member.devices[&grant.device]))
    }

    fn check_new_device(&self, target: &Member, request: &DeviceRequest) -> Result<(), Error> {
        let cert = request.certificate();
        self.check_not_holder(cert.all_keys())?;
        target.check_device(&cert, true)?;
        if self
            .recovery(&target.id)
            .is_some_and(|r| cert.all_keys().any(|k| k == r.signing || k == r.recipient))
            || self
                .members
                .values()
                .flat_map(Member::keys)
                .any(|key| cert.keys().any(|k| k == key))
        {
            return Err(Error::IdentityConflict);
        }
        Ok(())
    }

    /// Authorize a verified request under this exact account revision.
    /// Only the existing device needs the account root; it signs the request
    /// independently under each currently surviving admission.
    /// Retrying an already active request returns the same evidence.
    pub fn pair_device(
        &self,
        root: &SigningKey,
        account: Id,
        request: DeviceRequest,
    ) -> Result<Self, Error> {
        let target = self
            .members
            .get(&account)
            .filter(|_| self.account_root(&account) == Some(public(root)))
            .ok_or(Error::Unauthorized)?;
        let device = request.verify(self.pin, account)?;
        if let Some(existing) = target.devices.get(&device) {
            // The digest binds every requested field. A retry cannot
            // reauthorize a disputed device or change its admission.
            if target.rotation.disabled(&device)
                || !self.usable(existing)
                || existing.paths(target).next().is_none()
            {
                return Err(Error::Unauthorized);
            }
            return Ok(self.clone());
        }
        self.check_new_device(target, &request)?;
        // Keep the controls siblings: a concurrent veto can cut any one
        // path. After rotation they must all see the same unpaired snapshot.
        let frontier = (!target.rotation.rekeys.is_empty() || !target.successors.is_empty())
            .then(|| self.history_frontier());
        let mut paired = None;
        for &admission in &target.admissions {
            let request = request.clone();
            let (parents, action) = match &frontier {
                None => (vec![admission], Action::Device { device, request }),
                Some(parents) => (
                    parents.clone(),
                    Action::DeviceAfter {
                        device,
                        request,
                        admission,
                    },
                ),
            };
            let current = paired.as_ref().unwrap_or(self);
            paired = Some(current.extend(&[root], vec![account], parents, target, action)?);
        }
        paired.ok_or(Error::Unauthorized)
    }

    /// Use the everyday signing key of a currently admitted device.
    pub fn invite(&self, key: &SigningKey, account: Account) -> Result<Self, Error> {
        let public_key = public(key);
        let (issuer, device, parent) = self
            .members
            .values()
            .filter(|m| self.eligible(m))
            .find_map(|m| {
                m.devices.iter().find_map(|(&id, d)| {
                    if d.signing_key != public_key || !self.usable(d) || m.rotation.disabled(&id) {
                        return None;
                    }
                    let (_, parent) = d.paths(m).next()?;
                    Some((m, id, parent))
                })
            })
            .ok_or(Error::Unauthorized)?;
        let member = account.member(self.network())?;
        self.check_not_holder(member.role_keys())?;
        if !member.recovery.is_anchored() && self.requires_recovery() {
            return Err(Error::Unauthorized);
        }
        if self
            .members
            .get(&member.id)
            .is_some_and(|m| m.admitted() || m.removal.is_some())
        {
            return Err(Error::Unauthorized);
        }
        // Check before signing. An independent path to the same parked
        // revision is fine; even retired keys of other revisions are not.
        let keys: BTreeSet<_> = member.keys().collect();
        if self
            .members
            .values()
            .filter(|m| m.id != member.id)
            .flat_map(Member::keys)
            .any(|key| keys.contains(&key))
        {
            return Err(Error::IdentityConflict);
        }
        self.extend(
            &[key],
            vec![issuer.id],
            vec![parent],
            &member,
            Action::Invite {
                device,
                proof: account,
            },
        )
    }

    /// `account` is the signed revision ID, as in `PostGrant::account`.
    pub fn trust(&self, founder: &SigningKey, account: Id) -> Result<Self, Error> {
        self.govern(founder, account, Action::Trust(account))
    }

    /// Withdraw the governance role only. The account remains a member.
    pub fn withdraw_trust(&self, founder: &SigningKey, account: Id) -> Result<Self, Error> {
        self.govern(founder, account, Action::WithdrawTrust(account))
    }

    /// Witness the selected signed run tips across conversations.
    /// Removes the entire stable account. Withdraw trust from every
    /// trusted revision of the root first.
    pub fn remove(&self, founder: &SigningKey, account: Id, heads: &[Head]) -> Result<Self, Error> {
        self.remove_observed(founder, account, heads, vec![])
    }

    /// Sign this register's winning name (or explicit absence) with the run tips.
    pub fn remove_with_names(
        &self,
        founder: &SigningKey,
        account: Id,
        heads: &[Head],
        names: &CurrentNames,
    ) -> Result<Self, Error> {
        self.remove_observed(
            founder,
            account,
            heads,
            vec![NameWitness::observe(names.get(self, &account))],
        )
    }

    fn remove_observed(
        &self,
        founder: &SigningKey,
        account: Id,
        heads: &[Head],
        names: Vec<NameWitness>,
    ) -> Result<Self, Error> {
        let target = self.members.get(&account).ok_or(Error::Unauthorized)?;
        heads::verify(
            &self.pin,
            self.general_conversation(),
            &self.members,
            target,
            heads,
            |id| self.has_control(id),
        )?;
        self.govern(
            founder,
            account,
            Action::Remove {
                account,
                heads: vec![heads.to_vec()],
                names,
            },
        )
    }

    fn governance_target(&self, account: Id, action: &Action) -> Result<&Member, Error> {
        self.members
            .get(&account)
            .filter(|m| m.admitted() && m.root != self.pin.initial_key)
            .filter(|m| match action {
                Action::Trust(_) => self.clear_root(m) && m.trust.is_empty(),
                Action::WithdrawTrust(_) => !m.trust.is_empty(),
                Action::Remove { .. } => !self
                    .members
                    .values()
                    .any(|other| other.root == m.root && !other.trust.is_empty()),
                _ => unreachable!(),
            })
            .ok_or(Error::Unauthorized)
    }

    fn founder(&self, founder: &SigningKey) -> Result<&Member, Error> {
        self.members
            .values()
            .find(|m| m.is_founder(&self.pin) && self.account_root(&m.id) == Some(public(founder)))
            .ok_or(Error::Unauthorized)
    }

    fn govern(&self, founder: &SigningKey, account: Id, action: Action) -> Result<Self, Error> {
        let target = self.governance_target(account, &action)?;
        let signer = self.founder(founder)?;
        self.extend(
            &[founder],
            vec![signer.id],
            self.ancestry.frontier(),
            target,
            action,
        )
    }

    fn extend(
        &self,
        keys: &[&SigningKey],
        issuers: Vec<Id>,
        parents: Vec<Id>,
        target: &Member,
        action: Action,
    ) -> Result<Self, Error> {
        if matches!(action, Action::Account { .. })
            && (!self.eligible(target)
                || !matches!(keys, [root] if self.account_root(&target.id) == Some(public(root)))
                || parents != self.history_frontier())
        {
            return Err(Error::Unauthorized);
        }
        let mut statement =
            Statement::control(self.network(), &parents, &issuers, target, &action)?;
        // Stamp local decisions only. Received controls may carry a newer
        // rule with the same detached fields; authenticate it before dispatch.
        let level = if action.discord_revocation(self.pin.genesis).is_some() {
            Some(DISCORD_REVOCATION_LEVEL)
        } else if action.holder_control(self.pin.genesis).is_some() {
            Some(HOLDER_LEVEL)
        } else {
            None
        };
        if let Some(level) = level {
            statement
                .extensions()
                .push(("introduced".into(), signed::Value::Unsigned(level.into())));
        }
        let wire = statement.sign(keys)?;
        let expected: Vec<_> = keys.iter().map(|key| public(key)).collect();
        let id = statement.verify(&wire, &expected)?;
        self.apply_local(Change {
            id,
            issuers,
            parents,
            action,
            wire,
        })
    }
}

#[cfg(test)]
mod tests;
