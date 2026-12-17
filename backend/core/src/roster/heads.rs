//! A removal witnesses exact signed run tips, independently per channel.

use super::*;
use crate::{history::channel::Channel, safe::Wire};
use signed::Value::{Array, Bytes, Unsigned};

pub(super) mod lists;

/// Local omissions by (conversation, device), before a vote is signed.
pub type SkippedRuns = BTreeMap<(Id, Id), usize>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub device: Id,
    pub sequence: u64,
    pub event: Id,
    pub header: Wire,
}

impl Head {
    pub(crate) fn position(&self) -> (Id, u64, Id) {
        (self.device, self.sequence, self.event)
    }
}

pub(super) const ENTRY_BYTES: usize = 2 * size_of::<Id>() + size_of::<u64>();
// The fixed CBOR fields, signer keys and signatures fit in 1 KiB.
const OVERHEAD: usize = 1024;
const MAX_TIPS: usize = (signed::MAX_BYTES - OVERHEAD) / ENTRY_BYTES;
const JSON_ID: usize = 4 * size_of::<Id>() + 2;
const JSON_HEAD: usize = 2 * JSON_ID + 20 + 64; // u64 and field names
// A full detached name, ID and JSON framing. Never rely on another
// trustee having seen the same record when allocating a vote's share.
const NAME_BYTES: usize = 4 * MAX_ACCOUNT_NAME_BYTES + JSON_ID + 64;

fn available(parents: usize) -> Result<usize, Error> {
    let limit = signed::Error::Limit;
    Ok((4 * 1024 * 1024 - OVERHEAD)
        .checked_sub(parents.checked_mul(JSON_ID).ok_or(limit)?)
        .ok_or(limit)?)
}

struct Budget {
    tips: usize,
    bytes: usize,
    repeated: usize,
}

impl Budget {
    fn reserve_name(mut self) -> Result<Self, Error> {
        self.bytes = self
            .bytes
            .checked_sub(NAME_BYTES)
            .ok_or(signed::Error::Limit)?;
        Ok(self)
    }

    fn share(parents: usize, signers: usize) -> Result<Self, Error> {
        let bytes = available(parents)?
            .checked_sub(4 * OVERHEAD)
            .ok_or(signed::Error::Limit)?;
        Ok(Self {
            tips: MAX_TIPS / signers,
            bytes: bytes / signers,
            repeated: if signers == 1 { 4 * ENTRY_BYTES } else { 0 },
        })
    }

    fn take(&mut self, header: &Wire) -> Result<bool, Error> {
        if self.tips == 0 || self.bytes < JSON_HEAD + self.repeated {
            return Ok(false);
        }
        let size = header.bytes().map_err(|_| Error::InvalidProof)?.len();
        let cost = JSON_HEAD + self.repeated + 2 * size;
        if cost > self.bytes {
            return Ok(false);
        }
        self.tips -= 1;
        self.bytes -= cost;
        Ok(true)
    }
}

// Check a contribution in isolation, before the other votes are known.
// Prior combined decisions are checked against their actual transfer size.
#[cfg(test)]
fn check_share(parents: usize, list: &[Head]) -> Result<(), Error> {
    check_vote(parents, list, false)
}

pub(super) fn check_vote(parents: usize, list: &[Head], named: bool) -> Result<(), Error> {
    let mut budget = Budget::share(parents, 3)?;
    if named {
        budget = budget.reserve_name()?;
    }
    if list.len() > budget.tips {
        return Err(signed::Error::Limit.into());
    }
    for head in list {
        if !budget.take(&head.header)? {
            return Err(signed::Error::Limit.into());
        }
    }
    Ok(())
}

pub(super) fn check_list(list: &[Head]) -> Result<(), Error> {
    if list.len() > MAX_TIPS {
        return Err(Error::Record(signed::Error::Limit));
    }
    let mut events = BTreeSet::new();
    if !list.is_sorted_by(|a, b| a.position() < b.position())
        || !list.iter().all(|head| events.insert(head.event))
    {
        return Err(Error::InvalidProof);
    }
    Ok(())
}

// Sync carries at most 8 MiB of hex per control. Budget the JSON proof
// before copying any lists. Reserve 1 KiB for framing, the control ID,
// account and up to three issuers. A byte in a JSON array costs at most
// four characters including its separator; Safe frames are already hex.
pub(super) fn wire_limit<'a>(
    parents: usize,
    lists: impl Iterator<Item = &'a [Head]> + Clone,
    founder: bool,
) -> Result<usize, Error> {
    removal_limit(parents, lists, founder, 0)
}

pub(super) fn removal_limit<'a>(
    parents: usize,
    lists: impl Iterator<Item = &'a [Head]> + Clone,
    founder: bool,
    names: usize,
) -> Result<usize, Error> {
    let limit = signed::Error::Limit;
    let mut tips = MAX_TIPS;
    for list in lists.clone() {
        tips = tips.checked_sub(list.len()).ok_or(limit)?;
    }
    let mut left = available(parents)?
        .checked_sub(names * NAME_BYTES)
        .ok_or(limit)?;
    let mut seen = BTreeMap::new();
    for head in lists.flatten() {
        if let Some(first) = seen.insert(head.event, head)
            && first == head
        {
            left = left.checked_sub(JSON_ID).ok_or(limit)?;
            continue;
        }
        let bytes = head.header.bytes().map_err(|_| Error::InvalidProof)?;
        left = left.checked_sub(JSON_HEAD + 2 * bytes.len()).ok_or(limit)?;
    }
    // A founder's wire repeats the signed entries. A quorum carries just
    // the three signatures; the reader reconstructs the aggregate statement.
    let entries = if founder { MAX_TIPS - tips } else { 0 };
    if left / 4 < OVERHEAD + ENTRY_BYTES * entries {
        return Err(limit.into());
    }
    Ok(left / 4)
}

// Read only the index needed to select candidates and look up a certificate.
// Channel checks the complete signed event, even for opaque requirements.
struct Hint {
    conversation: Id,
    previous: Option<Id>,
    admission: Id,
    account: Id,
    device: Id,
}

fn hint(bytes: &[u8]) -> Result<Hint, Error> {
    if let Array(frame) = signed::decode(bytes)?
        && let [_, Bytes(record), Array(objects)] = frame.as_slice()
        && objects.is_empty()
        && let Array(statement) = signed::decode(record)?
        && let [_, _, _, Bytes(payload), _] = statement.as_slice()
        && let Array(fields) = signed::decode(payload)?
        && let [
            _,
            Bytes(conversation),
            Bytes(admission),
            Bytes(account),
            Bytes(device),
            Unsigned(_),
            previous,
            ..,
        ] = fields.as_slice()
    {
        let id = |bytes: &[u8]| bytes.try_into().map_err(|_| Error::InvalidProof);
        return Ok(Hint {
            conversation: id(conversation)?,
            previous: match previous {
                signed::Value::Null => None,
                Array(parts) => {
                    let [Bytes(event), Unsigned(_)] = parts.as_slice() else {
                        return Err(Error::InvalidProof);
                    };
                    Some(id(event)?)
                }
                _ => return Err(Error::InvalidProof),
            },
            admission: id(admission)?,
            account: id(account)?,
            device: id(device)?,
        });
    }
    Err(Error::InvalidProof)
}

impl Head {
    pub(super) fn admission(&self) -> Result<Id, Error> {
        Ok(hint(&self.header.bytes().map_err(|_| Error::InvalidProof)?)?.admission)
    }

    /// Read the conversation and predecessor of a verified removal tip.
    /// This accessor alone does not authenticate a supplied header.
    pub fn link(&self) -> Result<(Id, Option<Id>), Error> {
        let fields = hint(&self.header.bytes().map_err(|_| Error::InvalidProof)?)?;
        Ok((fields.conversation, fields.previous))
    }
}

impl Roster {
    /// Select held run tips across all revisions of the account.
    /// Include disputed and opaque packets, but never private withdrawal proofs.
    #[cfg(test)]
    pub(super) fn heads(&self, account: Id, channel: &Channel) -> Result<Vec<Head>, Error> {
        Ok(self.removal_heads(account, &[channel], None)?.0)
    }

    /// Admissions and pairings outside the proposal snapshot neither
    /// supply tips nor extend runs witnessed inside it.
    #[cfg(test)]
    pub(super) fn proposal_heads(
        &self,
        proposal: &Proposal,
        channel: &Channel,
    ) -> Result<Vec<Head>, Error> {
        let Decision::Remove(account) = proposal.decision else {
            return Ok(Vec::new());
        };
        Ok(self.removal_heads(account, &[channel], Some(proposal))?.0)
    }

    /// Budget all conversations together. Each trustee must fit a third of
    /// both limits without knowing the other two signers' observations.
    /// Count omitted tips by conversation and device. Never trim a signed list.
    pub fn removal_heads(
        &self,
        account: Id,
        channels: &[&Channel],
        proposal: Option<&Proposal>,
    ) -> Result<(Vec<Head>, SkippedRuns), Error> {
        self.budget_removal(account, channels, proposal, false)
    }

    /// Select runs for `remove_with_names` or `contribute_with_names`,
    /// reserving space even if a different winner arrives before signing.
    pub fn removal_heads_with_names(
        &self,
        account: Id,
        channels: &[&Channel],
        proposal: Option<&Proposal>,
    ) -> Result<(Vec<Head>, SkippedRuns), Error> {
        self.budget_removal(account, channels, proposal, true)
    }

    fn budget_removal(
        &self,
        account: Id,
        channels: &[&Channel],
        proposal: Option<&Proposal>,
        named: bool,
    ) -> Result<(Vec<Head>, SkippedRuns), Error> {
        if proposal.is_some_and(|p| p.decision != Decision::Remove(account)) {
            return Err(Error::InvalidProof);
        }
        let controls = proposal.map(|p| self.proposal_controls(p)).transpose()?;
        let observed = |id: &Id| {
            controls
                .as_ref()
                .map_or_else(|| self.has_control(id), |set| set.contains(id))
        };
        let (parents, signers) = match proposal {
            Some(p) => (p.parents.len(), p.trustees.len()),
            None => (self.ancestry.frontier().len(), 1),
        };
        let budget = Budget::share(parents, signers)?;
        self.select_heads(
            account,
            None,
            channels,
            observed,
            if named {
                budget.reserve_name()?
            } else {
                budget
            },
        )
    }

    /// Budget only this paired device's runs, reserving space for both
    /// signed and detached copies of the survivors' key wraps.
    pub fn revocation_heads(
        &self,
        account: Id,
        device: Id,
        channels: &[&Channel],
    ) -> Result<(Vec<Head>, SkippedRuns), Error> {
        let member = self
            .members
            .get(&account)
            .filter(|m| self.eligible(m))
            .ok_or(Error::Unauthorized)?;
        let bytes = member.survivors(device, &self.disputed)?.count() * rekey::wraps::WIDTH;
        let mut budget = Budget::share(self.history_frontier().len(), 1)?;
        budget.bytes = budget
            .bytes
            .checked_sub(8 * bytes)
            .ok_or(signed::Error::Limit)?;
        self.select_heads(
            account,
            Some(device),
            channels,
            |id| self.has_control(id),
            budget,
        )
    }

    fn select_heads(
        &self,
        account: Id,
        device: Option<Id>,
        channels: &[&Channel],
        observed: impl Fn(&Id) -> bool,
        mut budget: Budget,
    ) -> Result<(Vec<Head>, SkippedRuns), Error> {
        let target = self.members.get(&account).ok_or(Error::Unauthorized)?;
        let mut held = BTreeMap::new();
        for &channel in channels {
            for (grant, sequence, event) in channel.held_positions() {
                if device.is_none_or(|id| id == grant.device)
                    && self.same_account(&account, &grant.account)
                    && self.members[&grant.account].observed(grant, &observed)
                {
                    held.insert((grant.device, sequence, event), channel);
                }
            }
        }
        // Predecessors sort first. Measure actual links, not a writer's
        // claimed sequence, and count shared prefixes only once per path.
        let mut lengths = BTreeMap::new();
        let mut tips = BTreeSet::new();
        for (&position, channel) in &held {
            let (device, _, event) = position;
            let mut length = 1usize;
            if let Some((previous, sequence)) = channel.held_predecessor(&event) {
                let parent = (device, sequence, previous);
                if channel.packet(&previous).is_some()
                    && let Some(n) = lengths.get(&parent)
                {
                    length += n;
                    tips.remove(&parent);
                }
            }
            lengths.insert(position, length);
            tips.insert(position);
        }
        // Forks share prefixes. A thousand siblings of one long chain
        // must not outrank another device's sole run or another chat.
        // Give each stream one turn first. Among those representatives,
        // defer unusually large extension records until normal ones fit.
        let mut tips: Vec<_> = tips.into_iter().collect();
        tips.sort_unstable_by_key(|p| (std::cmp::Reverse(lengths[p]), p.2));
        let mut represented = BTreeSet::new();
        let mut ranked = [Vec::new(), Vec::new(), Vec::new()];
        for position in tips {
            let (device, _, event) = position;
            let (conversation, size) = held[&position].witness_info(&event);
            let stream = (conversation, device);
            let tier = if represented.insert(stream) {
                usize::from(size > 4096)
            } else {
                2
            };
            ranked[tier].push((position, stream));
        }
        let mut heads = Vec::new();
        let mut skipped = SkippedRuns::new();
        for (position, stream) in ranked.into_iter().flatten() {
            let (device, sequence, event) = position;
            let channel = held[&position];
            let (_, size) = channel.witness_info(&event);
            // Even the unframed record would not fit.
            if budget.tips == 0 || budget.bytes < JSON_HEAD + budget.repeated + 2 * size {
                *skipped.entry(stream).or_default() += 1;
                continue;
            }
            let header = channel.header(&event).map_err(|_| Error::InvalidProof)?;
            if budget.take(&header)? {
                heads.push(Head {
                    device,
                    sequence,
                    event,
                    header,
                });
            } else {
                *skipped.entry(stream).or_default() += 1;
            }
        }
        heads.sort_unstable_by_key(Head::position);
        verify(
            &self.pin,
            self.general_conversation(),
            &self.members,
            target,
            &heads,
            observed,
        )?;
        Ok((heads, skipped))
    }
}

pub(super) fn verify(
    pin: &Pin,
    general: Option<Id>,
    members: &BTreeMap<Id, Member>,
    target: &Member,
    heads: &[Head],
    observed: impl Fn(&Id) -> bool,
) -> Result<(), Error> {
    wire_limit(0, std::iter::once(heads), false)?;
    check_list(heads)?;
    for head in heads {
        let bytes = head.header.bytes().map_err(|_| Error::InvalidProof)?;
        let hint = hint(&bytes)?;
        let member = members
            .get(&hint.account)
            .filter(|m| {
                m.root == target.root
                    && m.admissions.contains(&hint.admission)
                    && m.devices.contains_key(&hint.device)
            })
            .ok_or(Error::Unauthorized)?;
        // One certificate can occur in competing revisions. Use only the
        // named grant and never install this evidence as incoming traffic.
        let grant = member.grant(hint.admission, hint.device);
        let ordinary = general == Some(hint.conversation);
        if (!ordinary && hint.conversation != pin.safe_conversation)
            || !member.observed(&grant, &observed)
        {
            return Err(Error::InvalidProof);
        }
        let position = Channel::verify_witness(
            pin.network,
            hint.conversation,
            ordinary,
            grant,
            &head.header,
        )
        .map_err(|_| Error::InvalidProof)?;
        if position != head.position() {
            return Err(Error::InvalidProof);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Envelope, GENERAL_CHAT, SAFE_CHAT, history::SlotState, history::channel::General};
    use signed::Value::{Map, Null, Text};

    mod model;

    const NETWORK: Id = [90; 32];
    const SAFE: Id = [91; 32];

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn account(root: u8, devices: &[u8]) -> Account {
        let keys: Vec<_> = devices.iter().map(|&d| (d, key(d + 10), key(d))).collect();
        let devices: Vec<_> = keys
            .iter()
            .map(|(d, endpoint, signing_key)| Device {
                incarnation: [*d; 32],
                endpoint,
                signing_key,
            })
            .collect();
        Account::certify(NETWORK, &key(root), &devices).unwrap()
    }

    fn founder() -> Roster {
        let (pin, directory) =
            Directory::genesis(NETWORK, SAFE, &key(21), account(21, &[1])).unwrap();
        directory.verify(&pin, pin.genesis).unwrap()
    }

    fn grant(roster: &Roster, d: u8) -> PostGrant {
        roster.active(&public(&key(d + 10))).unwrap()
    }

    fn message(chat: &str, id: &str) -> Envelope {
        Envelope {
            chat: chat.into(),
            id: id.into(),
            text: "private body".into(),
            ts: Some(0),
            reply: None,
            extensions: Default::default(),
        }
    }

    fn compose(channel: &Channel, grant: &PostGrant, d: u8, id: &str) -> Wire {
        channel
            .compose(grant, &key(d), &message(SAFE_CHAT, id))
            .unwrap()
    }

    fn ordinary(room: &General, roster: &Roster, d: u8, id: &str) -> Vec<u8> {
        room.compose(
            roster,
            &grant(roster, d),
            &key(d),
            &message(GENERAL_CHAT, id),
        )
        .unwrap()
    }

    fn deliver(room: &mut General, roster: &Roster, wire: &[u8]) -> Id {
        let post = room.stage(roster, wire, 0).unwrap();
        let event = post.id();
        post.install();
        event
    }

    fn receive(channel: &mut Channel, wire: Wire) -> Id {
        let post = channel.stage(wire, 0, |_, _, _| true).unwrap();
        let event = post.id();
        post.install();
        event
    }

    fn post(channel: &mut Channel, grant: &PostGrant, d: u8, id: &str) -> Id {
        let wire = compose(channel, grant, d, id);
        receive(channel, wire)
    }

    fn head(channel: &Channel, grant: &PostGrant, sequence: u64, event: Id) -> Head {
        Head {
            device: grant.device,
            sequence,
            event,
            header: channel.header(&event).unwrap(),
        }
    }

    #[test]
    fn one_stream_cannot_fill_the_proof_with_forks_of_a_long_prefix() {
        let roster = founder().invite(&key(1), account(22, &[2, 3])).unwrap();
        let a = grant(&roster, 2);
        let b = grant(&roster, 3);
        let mut safe = Channel::from_roster(&roster).unwrap();
        let mut writer = Channel::from_roster(&roster).unwrap();
        for text in ["one", "two", "three"] {
            let wire = compose(&writer, &a, 2, text);
            receive(&mut writer, wire.clone());
            receive(&mut safe, wire);
        }
        let mut forks: Vec<_> = (0..6)
            .map(|n| receive(&mut safe, compose(&writer, &a, 2, &format!("fork-{n}"))))
            .collect();
        forks.sort_unstable();
        // A higher sequence beyond a gap has length one, not six.
        for text in ["four", "five"] {
            post(&mut writer, &a, 2, text);
        }
        let distant = receive(&mut safe, compose(&writer, &a, 2, "six"));
        let other = post(&mut safe, &b, 3, "other-device");
        let mut general = General::open(&roster).unwrap();
        let wire = ordinary(&general, &roster, 2, "ordinary");
        let ordinary = deliver(&mut general, &roster, &wire);
        for limit in 3..=9 {
            let choose = |channels: &[&Channel]| {
                roster
                    .select_heads(
                        a.account,
                        None,
                        channels,
                        |_| true,
                        Budget {
                            tips: limit,
                            ..Budget::share(1, 1).unwrap()
                        },
                    )
                    .unwrap()
            };
            let (tips, skipped) = choose(&[&safe, general.history()]);
            assert_eq!(
                (tips.clone(), skipped.clone()),
                choose(&[general.history(), &safe])
            );
            let mut expected = BTreeSet::from([other, ordinary]);
            expected.extend(forks.iter().copied().chain([distant]).take(limit - 2));
            assert_eq!(
                tips.iter().map(|h| h.event).collect::<BTreeSet<_>>(),
                expected
            );
            assert_eq!(
                skipped.get(&(SAFE, a.device)).copied().unwrap_or(0),
                9 - limit
            );
            assert_eq!(skipped.values().sum::<usize>(), 9 - limit);
        }
    }

    #[test]
    fn both_witnessed_branches_keep_links_to_a_late_shared_body() {
        let roster = founder().invite(&key(1), account(22, &[2])).unwrap();
        let author = grant(&roster, 2);
        let mut reader = Channel::from_roster(&roster).unwrap();
        let shared = compose(&reader, &author, 2, "shared");
        let mut bridges = Vec::new();
        for fork in ["left", "right"] {
            let mut writer = Channel::from_roster(&roster).unwrap();
            receive(&mut writer, shared.clone());
            for index in 2..=4 {
                let id = post(&mut writer, &author, 2, &format!("{fork}-{index}"));
                receive(&mut reader, writer.header(&id).unwrap());
                if index < 4 {
                    bridges.push(id);
                }
            }
        }
        let tips = roster.heads(author.account, &reader).unwrap();
        assert_eq!(tips.len(), 2);
        let removed = roster.remove(&key(21), author.account, &tips).unwrap();
        reader.update_roster(&removed).unwrap();
        let week = 7 * 24 * 60 * 60 * 1000;
        reader
            .stage_roster(&removed, &shared, 8 * week, false)
            .unwrap()
            .unwrap()
            .install();
        reader.expire(8 * week);
        for id in &bridges {
            assert!(reader.relay_at(id, 8 * week).is_some());
        }
        reader.expire(9 * week);
        assert!(bridges.iter().all(|id| reader.packet(id).is_none()));
    }

    #[test]
    fn a_gap_leaves_two_tips_until_the_missing_header_arrives() {
        let roster = founder().invite(&key(1), account(22, &[2])).unwrap();
        let author = grant(&roster, 2);
        let mut writer = Channel::from_roster(&roster).unwrap();
        let first = post(&mut writer, &author, 2, "one");
        let missing = post(&mut writer, &author, 2, "two");
        let last = post(&mut writer, &author, 2, "three");
        let mut reader = Channel::from_roster(&roster).unwrap();
        for event in [last, first] {
            receive(&mut reader, writer.packet(&event).unwrap().clone());
        }
        let one = head(&writer, &author, 1, first);
        let three = head(&writer, &author, 3, last);
        assert_eq!(
            roster.heads(author.account, &reader).unwrap(),
            [one, three.clone()]
        );
        receive(&mut reader, writer.header(&missing).unwrap());
        assert_eq!(roster.heads(author.account, &reader).unwrap(), [three]);
    }

    #[test]
    fn skipped_admissions_break_runs_inside_the_proposal_snapshot() {
        let base = founder();
        let mut original = base.invite(&key(1), account(22, &[2])).unwrap();
        let author = grant(&original, 2);
        let trustees = [3, 4, 5].map(|d| {
            original = original.invite(&key(1), account(20 + d, &[d])).unwrap();
            let trustee = grant(&original, d).account;
            original = original.trust(&key(21), trustee).unwrap();
            trustee
        });
        let proposal = original
            .propose(trustees, Decision::Remove(author.account))
            .unwrap();
        let other = base
            .invite(&key(1), account(23, &[3]))
            .unwrap()
            .invite(&key(3), account(22, &[2]))
            .unwrap();
        let alternate = grant(&other, 2);
        assert_ne!(alternate.membership, author.membership);
        let current = original.merge(other.directory()).unwrap();
        let mut channel = Channel::from_roster(&current).unwrap();
        let first = post(&mut channel, &author, 2, "one");
        post(&mut channel, &alternate, 2, "two");
        let last = post(&mut channel, &author, 2, "three");
        let one = head(&channel, &author, 1, first);
        let three = head(&channel, &author, 3, last);
        assert_eq!(
            current.proposal_heads(&proposal, &channel).unwrap(),
            [one, three.clone()]
        );
        assert_eq!(current.heads(author.account, &channel).unwrap(), [three]);
    }

    #[test]
    fn disputed_siblings_across_revisions_are_independent_tips() {
        let base = founder();
        let left = base.invite(&key(1), account(22, &[2, 3])).unwrap();
        let right = base.invite(&key(1), account(22, &[2, 4])).unwrap();
        let a = grant(&left, 2);
        let b = grant(&right, 2);
        assert_eq!(a.device, b.device);
        assert_ne!(a.account, b.account);
        let both = left.merge(right.directory()).unwrap();
        assert!(both.active(&public(&key(12))).is_none());
        let mut channel = Channel::from_roster(&both).unwrap();
        post(&mut channel, &a, 2, "first");
        let x = compose(&channel, &a, 2, "left");
        let y = compose(&channel, &b, 2, "right");
        let left_id = receive(&mut channel, x);
        let continuation = compose(&channel, &b, 2, "continue left");
        let right_id = receive(&mut channel, y);
        let rows = channel.rows().unwrap();
        assert_eq!(rows.iter().filter(|r| r.disputed).count(), 2);
        let mut expected = vec![
            head(&channel, &a, 2, left_id),
            head(&channel, &b, 2, right_id),
        ];
        expected.sort_by_key(Head::position);
        assert_eq!(both.heads(a.account, &channel).unwrap(), expected);
        let third = receive(&mut channel, continuation);
        expected.retain(|h| h.event != left_id);
        expected.push(head(&channel, &b, 3, third));
        for (roster, d) in [(&base, 1), (&left, 3), (&right, 4)] {
            let grant = grant(roster, d);
            let event = post(&mut channel, &grant, d, "other device");
            if d != 1 {
                expected.push(head(&channel, &grant, 1, event));
            }
        }
        expected.sort_by_key(Head::position);
        for revision in [a.account, b.account] {
            assert_eq!(both.heads(revision, &channel).unwrap(), expected);
        }
        let target = &both.members[&a.account];
        let check = |heads: &[Head]| {
            verify(
                &both.pin,
                both.general_conversation(),
                &both.members,
                target,
                heads,
                |_| true,
            )
        };
        assert!(check(&expected).is_ok());
        assert!(check(&[expected[0].clone(), expected[0].clone()]).is_err());
        expected.reverse();
        assert!(check(&expected).is_err());
        // A second revision of the root does not stand in for the original admission.
        let alternate = grant(&right, 4).device;
        let other = expected.iter().find(|h| h.device == alternate).unwrap();
        let heads = std::slice::from_ref(other);
        assert!(
            verify(
                &both.pin,
                both.general_conversation(),
                &both.members,
                target,
                heads,
                |id| left.has_control(id)
            )
            .is_err()
        );

        // Even a real signature from the shared device can't mix one
        // revision's admission with the other revision's account ID.
        let mixed = PostGrant {
            membership: b.membership,
            ..a
        };
        let mut forged = Channel::new(NETWORK, SAFE, vec![mixed.clone()]).unwrap();
        let id = post(&mut forged, &mixed, 2, "mixed");
        let invalid = head(&forged, &mixed, 1, id);
        assert!(check(&[invalid]).is_err());
    }

    fn resign(wire: Wire, edit: impl FnOnce(&mut [signed::Value])) -> Wire {
        let Array(mut frame) = signed::decode(&wire.bytes().unwrap()).unwrap() else {
            panic!()
        };
        let Bytes(record) = &mut frame[1] else {
            panic!()
        };
        let verified = signed::verify(record, &[public(&key(2))], &[]).unwrap();
        let mut fields = verified.fields().unwrap().to_vec();
        edit(&mut fields);
        *record = signed::sign("safeEvent", &fields, &[&key(2)]).unwrap();
        Wire::wrap(&signed::encode(&Array(frame)).unwrap()).unwrap()
    }

    #[test]
    fn signed_links_to_the_wrong_device_or_sequence_do_not_extend_a_run() {
        let roster = founder().invite(&key(1), account(22, &[2, 3])).unwrap();
        let author = grant(&roster, 2);
        let other = grant(&roster, 3);
        let mut writer = Channel::from_roster(&roster).unwrap();
        let first = post(&mut writer, &author, 2, "one");
        let second = post(&mut writer, &author, 2, "two");
        let third = post(&mut writer, &author, 2, "three");
        let mut reader = Channel::from_roster(&roster).unwrap();
        let foreign = post(&mut reader, &other, 3, "other device");
        receive(&mut reader, writer.header(&first).unwrap());
        let mut expected = vec![
            head(&reader, &author, 1, first),
            head(&reader, &other, 1, foreign),
        ];
        for (event, sequence, wrong) in [(second, 2, foreign), (third, 3, first)] {
            let wire = resign(writer.header(&event).unwrap(), |fields| {
                fields[6] = Array(vec![Bytes(wrong.to_vec()), Unsigned(sequence - 1)]);
            });
            let id = receive(&mut reader, wire);
            expected.push(head(&reader, &author, sequence, id));
        }
        expected.sort_by_key(Head::position);
        assert_eq!(roster.heads(author.account, &reader).unwrap(), expected);
    }

    #[test]
    fn opaque_extensions_fit_the_safe_frame_but_withdrawn_packets_do_not_count() {
        let roster = founder().invite(&key(1), account(22, &[2])).unwrap();
        let author = grant(&roster, 2);
        let mut channel = Channel::from_roster(&roster).unwrap();
        let first = post(&mut channel, &author, 2, "one");
        let opaque = resign(compose(&channel, &author, 2, "future"), |fields| {
            fields[11] = Array(vec![Text("future".into())]);
            fields[12] = Map(vec![("payload".into(), Bytes(vec![7; 30 * 1024]))]);
        });
        let id = receive(&mut channel, opaque);
        assert_eq!(
            channel.rows().unwrap()[1].slot.state,
            SlotState::Unsupported
        );
        assert_eq!(
            roster.heads(author.account, &channel).unwrap(),
            [head(&channel, &author, 2, id)]
        );
        let withdrawn = channel
            .update_grants(roster.grants(), |_, event, _| *event != id)
            .unwrap();
        assert_eq!(withdrawn.len(), 1);
        let expected = [head(&channel, &author, 1, first)];
        assert_eq!(roster.heads(author.account, &channel).unwrap(), expected);
        // Replay a private proof before the channel prunes unused witnesses.
        channel.remember_withdrawn(&withdrawn[0].1).unwrap();
        assert_eq!(channel.witnesses().count(), 1);
        assert_eq!(roster.heads(author.account, &channel).unwrap(), expected);
    }

    #[test]
    fn only_exact_signed_positions_in_the_pinned_scope_are_evidence() {
        let roster = founder().invite(&key(1), account(22, &[2, 3])).unwrap();
        let author = grant(&roster, 2);
        let target = &roster.members[&author.account];
        let mut channel = Channel::from_roster(&roster).unwrap();
        let full = compose(&channel, &author, 2, "one");
        receive(&mut channel, full.clone());
        let head = roster
            .heads(author.account, &channel)
            .unwrap()
            .pop()
            .unwrap();
        let check = |pin: &Pin, member: &Member, head: &Head| {
            verify(
                pin,
                roster.general_conversation(),
                &roster.members,
                member,
                std::slice::from_ref(head),
                |id| *id == author.membership,
            )
        };
        let pin = roster.pin();
        assert!(check(&pin, target, &head).is_ok());
        assert!(check(&pin, &roster.members[&grant(&roster, 1).account], &head).is_err());
        let mut network = pin;
        network.network = [0; 32];
        assert!(check(&network, target, &head).is_err());
        let mut conversation = pin;
        conversation.safe_conversation = [0; 32];
        assert!(check(&conversation, target, &head).is_err());
        let mut wrong = head.clone();
        wrong.sequence += 1;
        assert!(check(&pin, target, &wrong).is_err());
        wrong = head.clone();
        wrong.device = grant(&roster, 3).device;
        assert!(check(&pin, target, &wrong).is_err());
        wrong = head.clone();
        wrong.event[0] ^= 1;
        assert!(check(&pin, target, &wrong).is_err());

        let Array(mut frame) = signed::decode(&head.header.bytes().unwrap()).unwrap() else {
            panic!()
        };
        let mut extra = frame.clone();
        extra.push(Null);
        let Bytes(record) = &mut frame[1] else {
            panic!()
        };
        *record.last_mut().unwrap() ^= 1;
        for header in [
            full,
            Wire::wrap(&signed::encode(&Array(extra)).unwrap()).unwrap(),
            Wire::wrap(&signed::encode(&Array(frame)).unwrap()).unwrap(),
        ] {
            let wrong = Head {
                header,
                ..head.clone()
            };
            assert!(check(&pin, target, &wrong).is_err());
        }
        let mut json = serde_json::to_value(&head).unwrap();
        json["extra"] = true.into();
        assert!(serde_json::from_value::<Head>(json).is_err());
    }
}
