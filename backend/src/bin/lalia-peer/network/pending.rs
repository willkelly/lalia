//! Local journal records awaiting an admission decision. The staging limits
//! apply only to new network packets, never to previously accepted posts.
use super::{Id, Wire, invalid, network_routes::MAX_LINKS};
use lalia_core::signed::{
    self,
    Value::{Array, Bytes, Unsigned},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

pub(super) use lalia::network_log::safe::{FORWARDED, HELD, UNVERIFIED, WITHDRAWN};
const MAX_PACKETS: usize = 1024;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const WEEK: i64 = 7 * 24 * 60 * 60 * 1000;

pub(super) fn forwarded(received: i64, courier: Id, wire: &Wire) -> io::Result<Vec<u8>> {
    let mut bytes = vec![FORWARDED];
    bytes.extend(received.to_be_bytes());
    bytes.extend(courier);
    bytes.extend(wire.bytes().map_err(invalid)?);
    Ok(bytes)
}

struct Record {
    bytes: Box<[u8]>,
    received: i64,
    courier: Option<Id>,
    hint: Option<Hint>,
}

// These fields can schedule verification, never authorize a packet or
// supply a receipt. Only a committed body can suppress an inventory offer
// to the exact link that sent the bytes.
struct Hint {
    device: Id,
    sequence: u64,
    event: Id,
    body: bool,
}

fn hint(packet: &[u8]) -> Option<Hint> {
    let Array(parts) = signed::decode(packet).ok()? else {
        return None;
    };
    let [_, Bytes(record), Array(objects), ..] = parts.as_slice() else {
        return None;
    };
    let Array(mut unsigned) = signed::decode(record).ok()? else {
        return None;
    };
    let [_, _, _, Bytes(fields), _] = unsigned.as_slice() else {
        return None;
    };
    let Array(fields) = signed::decode(fields).ok()? else {
        return None;
    };
    let [
        _,
        _,
        _,
        _,
        Bytes(device),
        Unsigned(sequence),
        ..,
        Bytes(commitment),
        _,
        _,
    ] = fields.as_slice()
    else {
        return None;
    };
    let body = objects.iter().any(|object| {
        matches!(object, Bytes(_))
            && signed::hash("body", object).is_ok_and(|id| id.as_slice() == commitment)
    });
    unsigned.pop();
    Some(Hint {
        device: device.as_slice().try_into().ok()?,
        sequence: *sequence,
        event: signed::hash("record", &Array(unsigned)).ok()?,
        body,
    })
}

impl Record {
    fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        let [UNVERIFIED | WITHDRAWN | FORWARDED | HELD, data @ ..] = bytes.as_slice() else {
            return Err(invalid("invalid pending tag"));
        };
        let (ms, packet) = data
            .split_first_chunk::<8>()
            .ok_or_else(|| invalid("short pending record"))?;
        let (courier, packet) = if bytes[0] == FORWARDED {
            let (id, packet) = packet
                .split_first_chunk::<32>()
                .ok_or_else(|| invalid("short courier record"))?;
            (Some(*id), packet)
        } else {
            (None, packet)
        };
        Wire::wrap(packet).ok_or_else(|| invalid("oversize pending packet"))?;
        Ok(Self {
            received: i64::from_be_bytes(*ms),
            courier,
            hint: hint(packet),
            bytes: bytes.into_boxed_slice(),
        })
    }

    fn packet(&self) -> &[u8] {
        &self.bytes[if self.courier.is_some() { 41 } else { 9 }..]
    }

    fn wire(&self) -> Wire {
        Wire::wrap(self.packet()).expect("Record::parse checked this packet's size with Wire::wrap")
    }

    fn withdrawn(&self) -> bool {
        matches!(self.bytes[0], WITHDRAWN | HELD)
    }

    fn expiry(&self) -> Option<i64> {
        (self.bytes[0] != HELD).then(|| self.received.saturating_add(WEEK))
    }
}

#[derive(Default)]
pub(super) struct Pending {
    queued: Vec<Record>,
    // Only previously accepted records can make live traffic walk a
    // device's history. In particular a courier cannot request that work
    // just by naming an active device in an unverified packet.
    withdrawals: Option<BTreeMap<Id, BTreeSet<Id>>>,
}

impl Pending {
    pub(super) fn held_from(&self, courier: &Id) -> BTreeSet<Id> {
        self.queued
            .iter()
            .filter(|record| record.courier.as_ref() == Some(courier))
            .filter_map(|record| record.hint.as_ref())
            .filter_map(|hint| hint.body.then_some(hint.event))
            .collect()
    }

    // An installed link can extend a second decision through a run already
    // held for another cut. Stop at the first missing signed predecessor.
    pub(super) fn reaches(&mut self, channel: &super::Channel, device: Id, mut event: Id) -> bool {
        let withdrawals = self.withdrawals.get_or_insert_with(|| {
            let mut index = BTreeMap::<Id, BTreeSet<Id>>::new();
            for record in &self.queued {
                if record.withdrawn()
                    && let Some(hint) = &record.hint
                {
                    index.entry(hint.device).or_default().insert(hint.event);
                }
            }
            index
        });
        let Some(waiting) = withdrawals.get(&device) else {
            return false;
        };
        let mut limit = u64::MAX;
        while let Some((previous, sequence)) = channel.held_predecessor(&event) {
            if sequence >= limit {
                break;
            }
            if channel.packet(&previous).is_none() {
                return waiting.contains(&previous);
            }
            event = previous;
            limit = sequence;
        }
        false
    }

    pub(super) fn insert(&mut self, bytes: Vec<u8>) -> io::Result<bool> {
        let mut record = Record::parse(bytes)?;
        if record.withdrawn() {
            self.withdrawals = None;
        }
        let mut count = 0;
        let mut used = 0;
        let mut forwarded = 0;
        let mut charged = 0;
        for old in &mut self.queued {
            if old.packet() == record.packet() {
                // A network copy cannot displace a withdrawn post or renew
                // its lease, even if it came first during journal replay.
                if record.withdrawn()
                    && (!old.withdrawn() || record.bytes[0] == HELD && old.bytes[0] != HELD)
                {
                    record.received = old.received.min(record.received);
                    record.bytes[1..9].copy_from_slice(&record.received.to_be_bytes());
                    *old = record;
                    return Ok(true);
                }
                return Ok(false);
            }
            if !old.withdrawn() {
                count += 1;
                used += old.bytes.len();
                if record.courier.is_some() && old.courier == record.courier {
                    forwarded += 1;
                    charged += old.bytes.len();
                }
            }
        }
        if !record.withdrawn()
            && (count >= MAX_PACKETS
                || used + record.bytes.len() > MAX_BYTES
                || record.courier.is_some()
                    && (forwarded >= MAX_PACKETS / MAX_LINKS
                        || charged + record.bytes.len() > MAX_BYTES / MAX_LINKS))
        {
            return Ok(false);
        }
        self.queued.push(record);
        Ok(true)
    }

    pub(super) fn records(&self) -> impl Iterator<Item = &[u8]> {
        self.queued.iter().map(|record| record.bytes.as_ref())
    }

    // Run after all receipts have been replayed, before either expiry or
    // promotion. Older journals have no explicit hold marker.
    pub(super) fn restore_withdrawals(
        &mut self,
        channel: &mut super::Channel,
        directory: &super::Directory,
        local: super::EndpointId,
        sent: &BTreeSet<Id>,
    ) -> bool {
        let mut valid = true;
        for record in self.queued.iter_mut().filter(|record| record.withdrawn()) {
            match channel.restore_withdrawn(&record.wire(), record.received, |device, id| {
                !sent.contains(id)
                    && (record.bytes[0] == HELD || super::local_author(directory, local, device))
            }) {
                Ok(true) => record.bytes[0] = HELD,
                Ok(false) => record.bytes[0] = WITHDRAWN,
                Err(_) => valid = false,
            }
        }
        valid
    }

    pub(super) fn next_expiry(&self) -> Option<i64> {
        self.queued.iter().filter_map(Record::expiry).min()
    }

    pub(super) fn expire(&mut self, now: i64) -> bool {
        let before = self.queued.len();
        self.queued
            .retain(|record| record.expiry().is_none_or(|end| end > now));
        let changed = self.queued.len() != before;
        if changed {
            self.withdrawals = None;
        }
        changed
    }

    /// Remove only resolved packets. On error keep the failed record and
    /// all untried packets, preserving the original journal order.
    pub(super) fn revisit(
        &mut self,
        mut callback: impl FnMut(Wire, i64, bool) -> io::Result<bool>,
    ) -> io::Result<bool> {
        // A signed link reaches only the preceding sequence. Try higher
        // positions first, regardless of the order of journal records or
        // event hashes. The callback still verifies every exact link.
        let mut order: Vec<_> = (0..self.queued.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.queued[i].hint.as_ref().map(|h| h.sequence)));
        let mut resolved = vec![false; self.queued.len()];
        let mut result = Ok(false);
        for i in order {
            let record = &self.queued[i];
            match callback(record.wire(), record.received, record.withdrawn()) {
                Ok(true) => {
                    result = Ok(true);
                    resolved[i] = true;
                }
                Ok(false) => {}
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        let mut resolved = resolved.into_iter();
        self.queued.retain(|_| !resolved.next().unwrap());
        self.withdrawals = None;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Directory, saved};
    use super::*;
    use lalia_core::{history::PostGrant, signed::SigningKey};

    fn offered_body(packet: &[u8]) -> Option<Id> {
        let hint = hint(packet)?;
        hint.body.then_some(hint.event)
    }

    fn record(tag: u8, ms: i64, packet: &[u8]) -> Vec<u8> {
        let mut bytes = saved(ms, &Wire::wrap(packet).unwrap()).unwrap();
        bytes[0] = tag;
        bytes
    }

    #[test]
    fn replay_preserves_bytes_and_original_deadlines() -> io::Result<()> {
        let mut queue = Pending::default();
        let first = record(2, 42, b"waiting");
        let second = record(3, -7, b"withdrawn");
        assert!(queue.insert(first.clone())?);
        assert!(queue.insert(second.clone())?);
        assert!(!queue.insert(record(2, 99, b"waiting"))?);
        assert!(!queue.insert(record(2, 99, b"withdrawn"))?);
        assert!(queue.records().eq([&first[..], &second[..]]));

        let mut replay = Pending::default();
        for bytes in queue.records() {
            assert!(replay.insert(bytes.to_vec())?);
        }
        assert_eq!(replay.next_expiry(), Some(WEEK - 7));
        assert!(!replay.expire(WEEK - 8));
        assert!(replay.expire(WEEK - 7));
        assert!(replay.records().eq([&first[..]]));
        assert_eq!(replay.next_expiry(), Some(WEEK + 42));
        assert!(replay.expire(WEEK + 42));
        assert_eq!(replay.next_expiry(), None);
        Ok(())
    }

    #[test]
    fn duplicate_relays_and_legacy_records_never_renew_the_first_receipt() -> io::Result<()> {
        let mut queue = Pending::default();
        let packet = Wire::wrap(b"pending").unwrap();
        let legacy = record(UNVERIFIED, 1, b"legacy");
        let first = forwarded(2, [1; 32], &packet)?;
        assert!(queue.insert(legacy.clone())?);
        assert!(queue.insert(first.clone())?);
        assert!(!queue.insert(forwarded(3, [2; 32], &packet)?)?);
        assert!(!queue.insert(record(UNVERIFIED, 4, b"pending"))?);
        assert!(!queue.insert(forwarded(5, [1; 32], &Wire::wrap(b"legacy").unwrap())?)?);
        assert!(queue.records().eq([&legacy[..], &first[..]]));
        assert!(queue.expire(WEEK + 1));
        assert!(queue.records().eq([&first[..]]));
        assert!(queue.expire(WEEK + 2));
        Ok(())
    }

    #[test]
    fn full_queue_never_displaces_withdrawn_posts() -> io::Result<()> {
        let mut queue = Pending::default();
        for i in 0..1024_u16 {
            assert!(queue.insert(record(2, 10, &i.to_be_bytes()))?);
        }
        let extra = record(2, 11, b"extra");
        assert!(!queue.insert(extra.clone())?);
        assert!(queue.insert(record(3, 2, b"withdrawn"))?);
        assert!(!queue.insert(extra.clone())?);
        let old = record(3, 1, &[0, 0]);
        assert!(queue.insert(old.clone())?);
        assert!(queue.insert(extra)?);
        assert_eq!(queue.records().count(), 1026);
        assert_eq!(queue.records().next(), Some(old.as_slice()));
        assert_eq!(queue.next_expiry(), Some(WEEK + 1));
        Ok(())
    }

    #[test]
    fn byte_budget_counts_whole_records_and_is_reusable() -> io::Result<()> {
        let mut queue = Pending::default();
        for i in 0..=255_u8 {
            assert!(queue.insert(record(2, i.into(), &vec![i; 16_384 - 9]))?);
        }
        let extra = record(2, 300, b"x");
        assert!(!queue.insert(extra.clone())?);
        assert!(queue.insert(record(3, 301, b"withdrawn"))?);
        assert!(queue.revisit(|_, received, _| Ok(received == 0))?);
        assert!(queue.insert(extra)?);
        Ok(())
    }

    #[test]
    fn each_courier_has_a_separate_packet_and_byte_allowance_after_replay() -> io::Result<()> {
        let push = |peer, bytes: &[u8]| forwarded(10, [peer; 32], &Wire::wrap(bytes).unwrap());
        let mut queue = Pending::default();
        for i in 0..16 {
            assert!(queue.insert(push(1, &[i])?)?);
        }
        let large = vec![42; 32000];
        assert!(queue.insert(push(2, &large)?)?);
        assert!(queue.insert(push(2, &vec![43; 32000])?)?);
        let mut replay = Pending::default();
        for bytes in queue.records() {
            assert!(replay.insert(bytes.to_vec())?);
        }
        assert!(!replay.insert(push(1, b"overflow")?)?);
        assert!(replay.insert(push(2, b"overflow")?)?);
        assert!(!replay.insert(push(2, &[5; 1500])?)?);
        assert!(replay.insert(push(3, &[5; 1500])?)?);
        assert!(replay.insert(record(WITHDRAWN, 12, &large))?);
        assert!(replay.insert(push(2, &[6; 1500])?)?);
        assert!(!replay.revisit(|wire, received, withdrawn| {
            assert_eq!(withdrawn, wire.bytes().unwrap() == large);
            assert_eq!(received, 10);
            Ok(false)
        })?);
        assert!(replay.expire(10 + WEEK));
        assert!(replay.records().next().is_none());
        Ok(())
    }

    #[test]
    fn revisit_stops_at_error_and_preserves_unresolved_packets() -> io::Result<()> {
        let mut queue = Pending::default();
        for i in 0..4_u8 {
            queue.insert(record(2, i.into(), &[i]))?;
        }
        let mut seen = Vec::new();
        let result = queue.revisit(|wire, ms, _| {
            seen.push((wire.bytes().unwrap(), ms));
            match ms {
                1 => Ok(true),
                2 => Err(io::Error::other("promotion failed")),
                _ => Ok(false),
            }
        });
        assert_eq!(result.unwrap_err().to_string(), "promotion failed");
        assert_eq!(seen, [(vec![0], 0), (vec![1], 1), (vec![2], 2)]);
        assert!(!queue.revisit(|_, _, _| Ok(false))?);
        assert!(
            queue
                .records()
                .eq([0, 2, 3].map(|i| record(2, i.into(), &[i])))
        );
        Ok(())
    }

    #[test]
    fn malformed_journal_records_are_errors() {
        let mut queue = Pending::default();
        for bytes in [
            vec![],
            vec![2; 8],
            vec![4; 40],
            record(0, 1, b"x"),
            vec![3; 65_536],
        ] {
            assert_eq!(
                queue.insert(bytes).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert_eq!(queue.records().count(), 0);
    }

    #[test]
    fn compacted_contradiction_cannot_be_offered_or_fetched_after_restart() {
        use super::super::{
            Directory, History, Journal, configure_fixture as configure, existing_identity, now,
        };
        use lalia_core::{Envelope, SAFE_CHAT, signed::Value::Unsigned};
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let open = || Journal::open(path, local, directory.roster.controls()).unwrap();
        let grant = directory.local_grant(local).unwrap();
        let mut writer = directory.channel().unwrap();
        let time = now();
        let post = |id: &str, ts| Envelope {
            id: id.into(),
            chat: SAFE_CHAT.into(),
            text: id.into(),
            ts: Some(ts),
            reply: None,
            extensions: Default::default(),
        };
        let proof = writer
            .compose(&grant, &key, &post("proof", time - WEEK))
            .unwrap();
        writer
            .stage(proof.clone(), time - WEEK, |_, _, _| true)
            .unwrap()
            .install();
        let second = writer.compose(&grant, &key, &post("claim", time)).unwrap();
        let Array(mut parts) = signed::decode(&second.bytes().unwrap()).unwrap() else {
            panic!()
        };
        let Bytes(statement) = &mut parts[1] else {
            panic!()
        };
        let verified = signed::verify(statement, &[grant.signing_key], &[]).unwrap();
        let mut fields = verified.fields().unwrap().to_vec();
        let Array(parent) = &mut fields[6] else {
            panic!()
        };
        parent[1] = Unsigned(7);
        fields[8] = Unsigned(8);
        *statement = signed::sign("safeEvent", &fields, &[&key]).unwrap();
        let packet = signed::encode(&Array(parts)).unwrap();
        let claim = offered_body(&packet).unwrap();
        // The withdrawn body is already due for deletion on the first
        // open. Only the private header can keep the second open safe.
        open()
            .writer()
            .unwrap()
            .replace([
                record(WITHDRAWN, time - WEEK, &proof.bytes().unwrap()),
                super::super::receipt(&offered_body(&proof.bytes().unwrap()).unwrap()),
                record(0, time, &packet),
            ])
            .unwrap();
        for _ in 0..2 {
            let history = History::open(&directory, open(), local).unwrap();
            assert!(history.pending.records().next().is_none());
            assert_eq!(history.channel.witnesses().count(), 1);
            assert_eq!(
                history.channel.packet(&claim).unwrap().bytes().unwrap(),
                packet
            );
            assert!(history.channel.relay_at(&claim, time).is_none());
            assert!(history.channel.rows().unwrap().is_empty());
            assert!(history.inventory(0, u64::MAX).is_empty());
        }
    }

    #[test]
    fn an_offline_post_needs_evidence_of_body_delivery_before_cleanup() {
        use super::super::{
            Delivery, History, Journal, configure_fixture as configure, existing_identity, now,
        };
        use lalia_core::{Ack, Envelope, SAFE_CHAT};

        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (directory, key) = Directory::load(path, local).unwrap();
        let grant = directory.local_grant(local).unwrap();
        let open = || {
            let log = Journal::open(path, local, directory.roster.controls()).unwrap();
            History::open(&directory, log, local).unwrap()
        };
        let mut history = open();
        let time = now();
        let old = time - 9 * WEEK;
        let mut posts = vec![];
        for text in ["acknowledged", "recovered", "only copy"] {
            let wire = history
                .channel
                .compose(
                    &grant,
                    &key,
                    &Envelope {
                        chat: SAFE_CHAT.into(),
                        id: text.into(),
                        text: text.into(),
                        ts: Some(old),
                        reply: None,
                        extensions: Default::default(),
                    },
                )
                .unwrap();
            let id = offered_body(&wire.bytes().unwrap()).unwrap();
            assert_eq!(
                history
                    .receive(&directory, wire.clone(), old, Delivery::Local)
                    .unwrap(),
                (Ack::ACCEPTED, true)
            );
            posts.push((id, wire));
        }
        history.channel.expire(time);
        history.compact().unwrap();
        drop(history);
        let mut history = open();
        for (id, wire) in &posts {
            assert_eq!(history.channel.relay_at(id, time), Some(wire));
            let header = history.channel.header(id).unwrap();
            assert!(!history.acknowledge(*id, &header).unwrap());
            history
                .receive(&directory, header, time, Delivery::Push([7; 32]))
                .unwrap();
            assert!(!history.sent.contains(id));
        }
        assert!(history.acknowledge(posts[0].0, &posts[0].1).unwrap());
        history
            .receive(
                &directory,
                posts[1].1.clone(),
                time,
                Delivery::Push([7; 32]),
            )
            .unwrap();
        assert!(history.sent.contains(&posts[1].0));
        drop(history);
        let mut history = open();
        history.channel.expire(time + WEEK);
        for (id, _) in &posts[..2] {
            assert!(!history.channel.has_body(id));
        }
        assert_eq!(
            history.channel.relay_at(&posts[2].0, time + WEEK),
            Some(&posts[2].1)
        );
        assert_eq!(history.channel.next_expiry(), None);
    }

    fn invite(before: &Directory, inviter: &SigningKey) -> (Directory, PostGrant, SigningKey) {
        use lalia_core::roster::{Account, Device};

        let mut admitted = before.clone();
        let endpoint = SigningKey::from_bytes(&[1; 32]);
        let author = SigningKey::from_bytes(&[2; 32]);
        let account = Account::certify(
            before.roster.network(),
            &SigningKey::from_bytes(&[3; 32]),
            &[Device {
                incarnation: [4; 32],
                endpoint: &endpoint,
                signing_key: &author,
            }],
        )
        .unwrap();
        admitted.roster = before.roster.invite(inviter, account).unwrap();
        let grant = admitted
            .roster
            .active(endpoint.verifying_key().as_bytes())
            .unwrap();
        (admitted, grant, author)
    }

    #[test]
    fn a_missing_safe_header_restores_the_exact_withdrawn_prefix() {
        use super::super::{
            Delivery, History, Journal, configure_fixture as configure, existing_identity, now,
            receipt,
        };
        use lalia_core::{Ack, Envelope, SAFE_CHAT};

        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (before, key) = Directory::load(path, local).unwrap();
        let (admitted, grant, author) = invite(&before, &key);
        let root = std::fs::read(path.join("network.root")).unwrap();
        let root = SigningKey::from_bytes(&root.try_into().unwrap());
        let received = now() - 1000;
        let mut source = admitted.channel().unwrap();
        let compose = |channel: &super::super::Channel, text: &str| {
            channel
                .compose(
                    &grant,
                    &author,
                    &Envelope {
                        id: text.into(),
                        text: text.into(),
                        chat: SAFE_CHAT.into(),
                        ts: Some(received),
                        reply: None,
                        extensions: Default::default(),
                    },
                )
                .unwrap()
        };
        let sibling = compose(&source, "sibling");
        let excluded = offered_body(&sibling.bytes().unwrap()).unwrap();
        let posts = ["first", "second", "third", "gap", "tip"].map(|text| {
            let wire = compose(&source, text);
            let post = source
                .stage(wire.clone(), received, |_, _, _| true)
                .unwrap();
            let id = post.id();
            post.install();
            (id, wire)
        });
        let prefix = &posts[..3];
        let gap = posts[3].0;
        let header = source.header(&gap).unwrap();
        let (heads, _) = admitted
            .roster
            .removal_heads(grant.account, &[&source], None)
            .unwrap();
        let mut cut = admitted.clone();
        cut.roster = admitted
            .roster
            .remove(&root, grant.account, &heads)
            .unwrap();
        let log = || Journal::open(path, local, cut.roster.controls()).unwrap();
        let open = || History::open(&cut, log(), local).unwrap();
        let check = |history: &History| {
            let rows = history.channel.rows().unwrap();
            assert_eq!(
                rows.iter().filter(|row| row.message.is_some()).count(),
                prefix.len()
            );
            for (id, wire) in prefix {
                assert_eq!(history.channel.relay_at(id, now()), Some(wire));
                assert_eq!(history.channel.received_ms(id), Some(received));
                assert_eq!(history.feed.ids().filter(|&event| event == id).count(), 1);
            }
            assert!(history.sent.contains(&prefix[0].0));
            assert!(history.channel.packet(&excluded).is_none());
            assert!(!history.channel.has_body(&gap));
            assert_eq!(history.pending.records().count(), 1);
        };

        let journal = Journal::open(path, local, admitted.roster.controls()).unwrap();
        let mut history = History::open(&admitted, journal, local).unwrap();
        for wire in prefix.iter().map(|(_, wire)| wire).chain([&sibling]) {
            assert_eq!(
                history
                    .receive(&admitted, wire.clone(), received, Delivery::Push([7; 32]))
                    .unwrap(),
                (Ack::ACCEPTED, true)
            );
        }
        assert!(history.acknowledge(prefix[0].0, &prefix[0].1).unwrap());
        cut.publish(path, history.log.writer().unwrap()).unwrap();
        history.recheck(&cut).unwrap();
        assert!(history.inventory(0, u64::MAX).is_empty());
        assert!(history.channel.rows().unwrap().is_empty());
        assert!(
            history
                .channel
                .missing_witnesses_at(&cut.roster, now())
                .any(|id| id == gap)
        );
        for (id, _) in prefix {
            assert!(history.channel.has_withdrawn_body(id));
            assert!(!history.channel.needs_packet(id, now()));
        }
        assert_eq!(
            history
                .receive(&cut, header.clone(), now(), Delivery::Lookup(gap))
                .unwrap(),
            (Ack::ACCEPTED, true)
        );
        check(&history);
        drop(history);
        check(&open());

        // A journal interrupted before compaction can list the entire
        // prefix oldest first, ahead of the link that makes it admissible.
        let mut records: Vec<_> = prefix
            .iter()
            .map(|(_, wire)| wire)
            .chain([&sibling])
            .map(|wire| record(WITHDRAWN, received, &wire.bytes().unwrap()))
            .collect();
        records.push(receipt(&prefix[0].0));
        records.push(saved(now(), &header).unwrap());
        log().writer().unwrap().replace(&records).unwrap();
        check(&open());

        // If the link itself was withdrawn, adopting its witnessed tip
        // must also reopen the whole prefix in the same control change.
        records.last_mut().unwrap()[0] = WITHDRAWN;
        log().writer().unwrap().replace(&records).unwrap();
        let mut history = History::open(&before, log(), local).unwrap();
        assert!(history.channel.rows().unwrap().is_empty());
        history.recheck(&cut).unwrap();
        check(&history);
    }

    #[test]
    fn another_authors_withdrawn_post_expires_without_a_receipt_after_restart() {
        use super::super::{
            History, Journal, configure_fixture as configure, existing_identity, now,
        };
        use lalia_core::{Envelope, SAFE_CHAT};
        use std::fs;

        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (before, key) = Directory::load(path, local).unwrap();
        let (admitted, grant, author) = invite(&before, &key);
        let received = now() - 1000;
        let post = Envelope {
            id: "withdrawn".into(),
            chat: SAFE_CHAT.into(),
            text: "from another device".into(),
            ts: Some(received),
            reply: None,
            extensions: Default::default(),
        };
        let packet = admitted
            .channel()
            .unwrap()
            .compose(&grant, &author, &post)
            .unwrap()
            .bytes()
            .unwrap();
        let id = offered_body(&packet).unwrap();

        // Removal preserves the author's certificate. Replay a withdrawal
        // without a delivery receipt, as this reader never sent the post.
        let root = fs::read(path.join("network.root")).unwrap();
        let root = SigningKey::from_bytes(&root.try_into().unwrap());
        let mut removed = admitted.clone();
        removed.roster = admitted.roster.remove(&root, grant.account, &[]).unwrap();
        let log = || Journal::open(path, local, removed.roster.controls()).unwrap();
        let withdrawn = record(WITHDRAWN, received, &packet);
        log().writer().unwrap().replace([&withdrawn]).unwrap();

        let end = received + WEEK;
        let mut history = History::open(&removed, log(), local).unwrap();
        assert!(history.pending.records().eq([withdrawn.as_slice()]));
        assert_eq!(history.next_expiry(), Some(end));
        assert!(!history.pending.expire(end - 1));
        history.channel.expire(end - 1);
        assert!(history.channel.has_withdrawn_body(&id));
        assert!(history.channel.packet(&id).is_none());
        assert!(history.inventory(0, u64::MAX).is_empty());
        assert!(!history.sent.contains(&id));
        history.compact().unwrap();
        drop(history);

        let mut history = History::open(&removed, log(), local).unwrap();
        assert!(history.pending.expire(end));
        history.channel.expire(end);
        assert!(!history.channel.has_withdrawn_body(&id));
        history.compact().unwrap();
        drop(history);

        // No surviving claim needs a private witness. Even restoring the
        // grant must not promote the expired post from the compacted log.
        let mut history = History::open(&removed, log(), local).unwrap();
        assert!(history.pending.records().next().is_none());
        assert!(history.channel.witnesses().next().is_none());
        assert_eq!(history.next_expiry(), None);
        history.recheck(&admitted).unwrap();
        assert!(history.channel.packet(&id).is_none());
        assert!(history.channel.rows().unwrap().is_empty());
        assert!(history.feed.ids().next().is_none());
    }

    #[test]
    fn a_post_queued_after_live_adoption_survives_withdrawal_and_restart() {
        use super::super::{
            Delivery, EndpointId, History, Journal, configure_fixture as configure,
            existing_identity, now,
        };
        use lalia_core::{Ack, Envelope, SAFE_CHAT};

        let founder = tempfile::tempdir().unwrap();
        let path = founder.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let (before, key) =
            Directory::load(path, existing_identity(path).unwrap().public()).unwrap();
        let (admitted, grant, author) = invite(&before, &key);
        let local =
            EndpointId::from_bytes(&admitted.roster.endpoint(&grant.device).unwrap()).unwrap();
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        let open = |directory: &Directory| {
            let log = Journal::open(path, local, directory.roster.controls()).unwrap();
            History::open(directory, log, local).unwrap()
        };
        let mut history = open(&before);
        history.recheck(&admitted).unwrap();
        let time = now();
        let old = time - 9 * WEEK;
        let [only, delivered] = [("only copy", old), ("delivered", time)].map(|(text, ms)| {
            let wire = history
                .channel
                .compose(
                    &grant,
                    &author,
                    &Envelope {
                        id: text.into(),
                        text: text.into(),
                        chat: SAFE_CHAT.into(),
                        ts: Some(ms),
                        reply: None,
                        extensions: Default::default(),
                    },
                )
                .unwrap();
            let id = offered_body(&wire.bytes().unwrap()).unwrap();
            assert_eq!(
                history
                    .receive(&admitted, wire.clone(), ms, Delivery::Local)
                    .unwrap(),
                (Ack::ACCEPTED, true)
            );
            (id, wire)
        });
        let (id, wire) = only;
        assert!(history.acknowledge(delivered.0, &delivered.1).unwrap());
        let header = history.channel.header(&id).unwrap();
        history.channel.expire(time);
        assert_eq!(history.channel.relay_at(&id, time), Some(&wire));

        // Simulate a reversible loss of the effective certificate. Neither
        // a header receipt nor a network copy awaiting verification counts.
        history.recheck(&before).unwrap();
        drop(history);
        history = open(&before);
        assert!(history.sent.contains(&delivered.0));
        assert_eq!(history.next_expiry(), Some(time + WEEK));
        history.channel.expire(time + WEEK);
        assert!(history.pending.expire(time + WEEK));
        for _ in 0..2 {
            history.recheck(&before).unwrap();
            assert!(history.inventory(0, u64::MAX).is_empty());
            assert!(history.channel.relay_at(&id, time).is_none());
            assert!(history.channel.packet(&id).is_none());
            assert!(history.channel.rows().unwrap().is_empty());
            assert!(!history.channel.needs_packet(&id, time));
            assert!(!history.acknowledge(id, &header).unwrap());
            assert!(matches!(
                history.receive(&before, wire.clone(), time, Delivery::Push([7; 32])),
                Ok((Ack::Deferred { .. }, false))
            ));
            assert_eq!(history.pending.records().count(), 1);
            assert_eq!(history.next_expiry(), None);
            history.compact().unwrap();
            drop(history);
            history = open(&before);
        }
        history.recheck(&admitted).unwrap();
        assert_eq!(history.channel.relay_at(&id, time), Some(&wire));
        assert_eq!(history.channel.received_ms(&id), Some(old));
        assert!(history.pending.records().next().is_none());
        history.recheck(&before).unwrap();
        drop(history);
        let mut history = open(&admitted);
        history.channel.expire(time + WEEK);
        assert_eq!(history.channel.relay_at(&id, time + WEEK), Some(&wire));
        assert_eq!(history.channel.received_ms(&id), Some(old));
        assert!(!history.sent.contains(&id));

        // A pre-hold journal can contain a bare checkpoint before the
        // withdrawn body. Its expired guard must not swallow the only copy.
        history
            .log
            .writer()
            .unwrap()
            .replace([
                saved(old, &header).unwrap(),
                record(WITHDRAWN, old, &wire.bytes().unwrap()),
            ])
            .unwrap();
        drop(history);
        let mut history = open(&admitted);
        assert_eq!(history.channel.relay_at(&id, time), Some(&wire));
        assert_eq!(history.channel.received_ms(&id), Some(old));
        assert_eq!(history.next_expiry(), None);
        assert!(history.acknowledge(id, &wire).unwrap());
        history.channel.expire(time + WEEK);
        assert!(!history.channel.has_body(&id));
    }

    #[test]
    fn a_concurrent_removal_restores_only_the_original_display_mark_after_restart() {
        use super::super::{
            Delivery, History, Journal, configure_fixture as configure, existing_identity, now,
        };
        use lalia_core::{Ack, Envelope, SAFE_CHAT};
        use std::fs;

        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (before, key) = Directory::load(path, local).unwrap();
        let root = fs::read(path.join("network.root")).unwrap();
        let root = SigningKey::from_bytes(&root.try_into().unwrap());
        let (admitted, grant, author) = invite(&before, &key);
        let open = |directory: &Directory| {
            let log = Journal::open(path, local, directory.roster.controls()).unwrap();
            History::open(directory, log, local).unwrap()
        };
        let mut history = open(&before);
        admitted
            .publish(path, history.log.writer().unwrap())
            .unwrap();
        history.recheck(&admitted).unwrap();
        let received = now() - 1000;
        let post = |id: &str| Envelope {
            id: id.into(),
            text: id.into(),
            ts: Some(received),
            chat: SAFE_CHAT.into(),
            reply: None,
            extensions: Default::default(),
        };
        let courier = *local.as_bytes();
        let first = history
            .channel
            .compose(&grant, &author, &post("first"))
            .unwrap();
        let id = offered_body(&first.bytes().unwrap()).unwrap();
        history
            .receive(&admitted, first.clone(), received, Delivery::Push(courier))
            .unwrap();
        history.channel.displayed(id, &key).unwrap();
        let hidden = history
            .channel
            .compose(&grant, &author, &post("hidden"))
            .unwrap();
        let unseen = offered_body(&hidden.bytes().unwrap()).unwrap();
        let writer = admitted.local_grant(local).unwrap();
        // The hidden post and "second" have equal depth. "third" is
        // strictly beyond them, regardless of the event ID tie-breaker.
        let [_, last] = ["second", "third"].map(|name| {
            let wire = history.channel.compose(&writer, &key, &post(name)).unwrap();
            let event = offered_body(&wire.bytes().unwrap()).unwrap();
            history
                .receive(&admitted, wire, received, Delivery::Local)
                .unwrap();
            event
        });

        // One founder cut excludes both messages. A concurrent cut
        // witnesses both, but the reader has seen only the first.
        let mut removed = admitted.clone();
        removed.roster = admitted.roster.remove(&root, grant.account, &[]).unwrap();
        let mut other = admitted.channel().unwrap();
        other
            .stage(hidden.clone(), received, |_, _, _| true)
            .unwrap()
            .install();
        let (heads, _) = admitted
            .roster
            .removal_heads(grant.account, &[&other], None)
            .unwrap();
        let concurrent = admitted
            .roster
            .remove(&root, grant.account, &heads)
            .unwrap();
        removed
            .publish(path, history.log.writer().unwrap())
            .unwrap();
        history.recheck(&removed).unwrap();
        assert!(!history.channel.needs_packet(&id, received));
        assert!(matches!(
            history.receive(&removed, hidden.clone(), received, Delivery::Push(courier)),
            Ok((Ack::Deferred { .. }, false))
        ));
        assert!(history.pending.held_from(&courier).is_empty());
        let display = path.join("network.display");
        fs::write(&display, history.channel.displayed(last, &key).unwrap()).unwrap();
        drop(history);

        let (mut directory, key) = Directory::load(path, local).unwrap();
        let mut history = open(&directory);
        history
            .channel
            .restore_display(&key, &fs::read(display).unwrap())
            .unwrap();
        assert!(!history.channel.needs_packet(&id, received));
        assert!(history.channel.relay_at(&id, received).is_none());
        assert!(history.channel.rows().unwrap().iter().all(|row| {
            row.slot.key.event() != id || (row.message.is_none() && !row.already_displayed)
        }));
        assert!(matches!(
            history.receive(&directory, first, received, Delivery::Lookup(id)),
            Ok((Ack::Deferred { .. }, false))
        ));
        assert!(history.channel.packet(&id).is_none());
        directory.roster = directory.roster.merge(concurrent.directory()).unwrap();
        directory
            .publish(path, history.log.writer().unwrap())
            .unwrap();
        history.recheck(&directory).unwrap();
        assert_eq!(history.channel.received_ms(&id), Some(received));
        assert!(history.channel.needs_packet(&unseen, received));
        history
            .receive(&directory, hidden, received, Delivery::Lookup(unseen))
            .unwrap();
        let rows = history.channel.rows().unwrap();
        let row = |id| rows.iter().find(|r| r.slot.key.event() == id).unwrap();
        assert!(row(id).already_displayed && !row(id).late);
        assert!(!row(unseen).already_displayed && row(unseen).late);
    }

    #[test]
    fn an_invitation_releases_only_verified_packets_after_restart() {
        use super::super::{
            Delivery, History, Journal, configure_fixture as configure, existing_identity, now,
        };
        use lalia_core::{Ack, Envelope, SAFE_CHAT};

        let profile = tempfile::tempdir().unwrap();
        let path = profile.path();
        configure(path, &["create".into(), "127.0.0.1:4567".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();
        let (before, inviter) = Directory::load(path, local).unwrap();
        let open = |directory: &Directory| {
            let log = Journal::open(path, local, directory.roster.controls()).unwrap();
            History::open(directory, log, local).unwrap()
        };
        let (admitted, grant, author) = invite(&before, &inviter);
        let received = now() - 1000;
        let post = Envelope {
            id: "original".into(),
            chat: SAFE_CHAT.into(),
            text: "pending".into(),
            ts: Some(received),
            reply: None,
            extensions: Default::default(),
        };
        let wire = admitted
            .channel()
            .unwrap()
            .compose(&grant, &author, &post)
            .unwrap();
        let mut changed = wire.bytes().unwrap();
        *changed.last_mut().unwrap() ^= 1;
        let invalid = Wire::wrap(&changed).unwrap();
        let mut verified = admitted.channel().unwrap();
        let original = verified
            .stage(wire.clone(), received, |_, _, _| true)
            .unwrap();
        let expected = original.id();
        assert_eq!(offered_body(&wire.bytes().unwrap()), Some(expected));
        assert_eq!(offered_body(&changed), None);
        assert_eq!(
            offered_body(&original.anchor().unwrap().bytes().unwrap()),
            None
        );
        let mut history = open(&before);
        // A reply to an isolated lookup cannot be verified by digest
        // without the grant. Do not promote it later as unsolicited work.
        assert!(matches!(
            history
                .receive(&before, wire.clone(), received, Delivery::Lookup([99; 32]))
                .unwrap(),
            (Ack::Deferred { .. }, false)
        ));
        assert_eq!(history.pending.records().count(), 0);
        for packet in [invalid.clone(), wire.clone(), wire.clone()] {
            assert!(matches!(
                history
                    .receive(&before, packet, received, Delivery::Push(*local.as_bytes()))
                    .unwrap(),
                (Ack::Deferred { .. }, false)
            ));
        }
        drop(history);
        let mut history = open(&before);
        assert_eq!(history.pending.records().count(), 2);
        assert_eq!(
            history.pending.held_from(local.as_bytes()),
            BTreeSet::from([expected])
        );
        assert!(history.pending.held_from(&[0; 32]).is_empty());
        assert!(history.channel.packet(&expected).is_none());
        assert!(history.channel.rows().unwrap().is_empty());
        assert!(history.feed.ids().next().is_none());
        admitted
            .publish(path, history.log.writer().unwrap())
            .unwrap();
        history.recheck(&admitted).unwrap();
        // Once the admission is available the damaged commitment is a
        // permanent refusal. An old author timestamp isn't.
        assert!(matches!(
            history
                .receive(
                    &admitted,
                    invalid,
                    received,
                    Delivery::Push(*local.as_bytes())
                )
                .unwrap(),
            (Ack::Rejected { .. }, false)
        ));
        let id = *history.feed.ids().next().unwrap();
        assert_eq!(id, expected);
        let original = wire.bytes().unwrap();
        assert_eq!(
            history.channel.packet(&id).unwrap().bytes().unwrap(),
            original
        );
        assert_eq!(history.channel.received_ms(&id), Some(received));
        assert_eq!(history.pending.records().count(), 0);
        drop(history);
        let mut history = open(&admitted);
        assert!(history.feed.ids().copied().eq([id]));
        let mut author_channel = admitted.channel().unwrap();
        author_channel
            .stage(wire, received, |_, _, _| true)
            .unwrap()
            .install();
        let next = author_channel
            .compose(
                &grant,
                &author,
                &Envelope {
                    id: "next".into(),
                    ts: Some(received - 3 * WEEK),
                    ..post.clone()
                },
            )
            .unwrap();
        assert!(matches!(
            history
                .receive(
                    &admitted,
                    next.clone(),
                    received,
                    Delivery::Lookup([99; 32])
                )
                .unwrap(),
            (Ack::Deferred { .. }, false)
        ));
        assert!(history.feed.ids().copied().eq([id]));
        assert_eq!(
            history.channel.rows().unwrap()[0]
                .message
                .as_ref()
                .unwrap()
                .1,
            post
        );

        // Simulate a temporary loss of the effective grant, without
        // rolling the durable control set back. The post must disappear
        // from isolated lookup as well as the public inventory.
        history.recheck(&before).unwrap();
        history.recheck(&before).unwrap();
        assert_eq!(history.pending.records().count(), 1);
        assert!(history.feed.ids().next().is_none());
        assert!(history.channel.packet(&id).is_none());
        assert!(history.channel.rows().unwrap().is_empty());
        drop(history);
        let mut history = open(&admitted);
        assert_eq!(
            history.channel.packet(&id).unwrap().bytes().unwrap(),
            original
        );
        assert_eq!(history.channel.received_ms(&id), Some(received));
        assert!(history.feed.ids().copied().eq([id]));
        assert_eq!(
            history
                .receive(&admitted, next, received, Delivery::Push([7; 32]))
                .unwrap(),
            (Ack::ACCEPTED, true)
        );
        assert_eq!(history.channel.rows().unwrap().len(), 2);
    }
}
