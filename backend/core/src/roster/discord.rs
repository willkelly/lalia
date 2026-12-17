//! Detached founder authorization for an ongoing Discord mirror in General.
//! Keep the signed bytes inside the encrypted network payload: they disclose
//! the guild and channels. This is neither a directory control nor membership.

use super::{Error, Id, Roster, SigningKey, records, signed};
use signed::Value::{self, Array, Bytes, Map, Text, Unsigned};

const KIND: &str = "discordMirror";
const MAX_CHANNELS: usize = 4096;

fn check_channels(channels: impl ExactSizeIterator<Item = u64>) -> Result<(), Error> {
    if channels.len() == 0 {
        return Err(Error::InvalidProof);
    }
    if channels.len() > MAX_CHANNELS {
        return Err(Error::Record(signed::Error::Limit));
    }
    let mut previous = 0;
    for channel in channels {
        if channel <= previous {
            return Err(Error::InvalidProof);
        }
        previous = channel;
    }
    Ok(())
}

impl Roster {
    fn discord_scope(&self, bridge: Id, guild: u64) -> Result<Value, Error> {
        if self.requires_update() {
            return Err(Error::Unsupported);
        }
        let conversation = self.general_conversation().ok_or(Error::Unauthorized)?;
        if self.discord_revoked(bridge) {
            return Err(Error::Unauthorized);
        }
        if guild == 0 || !records::valid_bridge(bridge) {
            return Err(Error::InvalidProof);
        }
        // Check even retired signing keys. Unproven X25519 claims cannot
        // disable a bridge by copying its public key.
        if self.members.values().any(|m| {
            m.keys().any(|k| k == bridge)
                || m.recovery.enrollment.is_some_and(|e| e.service == bridge)
                || m.recovery.current().is_some_and(|r| r.signing == bridge)
                || m.resets.values().any(|r| r.recovery.signing == bridge)
                || m.recovery
                    .replacements
                    .values()
                    .any(|(_, r)| r.signing == bridge)
        }) {
            return Err(Error::IdentityConflict);
        }
        Ok(Array(vec![
            Bytes(self.pin.genesis.to_vec()),
            Bytes(conversation.to_vec()),
            Bytes(bridge.to_vec()),
            Unsigned(guild),
            Text("ongoing".into()),
            Array(vec![
                Text("create".into()),
                Text("edit".into()),
                Text("delete".into()),
            ]),
        ]))
    }

    /// Trust a dedicated Ed25519 bridge to mirror creates, edits and deletes
    /// without a time cutoff. Supply 1–4096 strictly increasing positive IDs.
    /// A narrower authorization does not revoke an earlier one.
    pub fn authorize_discord(
        &self,
        founder: &SigningKey,
        bridge: Id,
        guild: u64,
        channels: &[u64],
    ) -> Result<Vec<u8>, Error> {
        self.founder(founder)?;
        check_channels(channels.iter().copied())?;
        let scope = self.discord_scope(bridge, guild)?;
        // Fixed-width big-endian IDs preserve numeric order beyond the
        // signed codec's 256-element array limit.
        let packed = channels.iter().flat_map(|id| id.to_be_bytes()).collect();
        let fields = [scope, Bytes(packed), Array(vec![]), Map(vec![])];
        Ok(signed::sign(KIND, &fields, &[founder])?)
    }

    /// Check each mirror operation against the current verified roster.
    /// Founder root rotation requires reauthorization by the successor.
    /// The caller must separately authenticate the operation under `bridge`.
    pub fn verify_discord(
        &self,
        authorization: &[u8],
        bridge: Id,
        guild: u64,
        channel: u64,
    ) -> Result<(), Error> {
        let founder = self
            .members
            .values()
            .find(|m| m.is_founder(&self.pin))
            .and_then(|m| self.account_root(&m.id))
            .ok_or(Error::Unauthorized)?;
        let proof = signed::verify(authorization, &[founder], &[])?;
        let Some([scope, Bytes(packed), _, _]) = proof.fields() else {
            return Err(Error::InvalidProof);
        };
        if proof.kind() != KIND || *scope != self.discord_scope(bridge, guild)? {
            return Err(Error::Unauthorized);
        }
        let (channels, rest) = packed.as_chunks::<8>();
        if !rest.is_empty() {
            return Err(Error::InvalidProof);
        }
        check_channels(channels.iter().copied().map(u64::from_be_bytes))?;
        if channels.binary_search(&channel.to_be_bytes()).is_err() {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roster::{Account, Action, Device, Directory, public};
    use hegel::{TestCase, generators as gs};

    const NET: Id = [91; 32];

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn account(seed: u8) -> Account {
        let device = Device {
            incarnation: [seed; 32],
            endpoint: &key(seed + 10),
            signing_key: &key(seed + 20),
        };
        Account::certify(NET, &key(seed), &[device]).unwrap()
    }

    fn genesis(safe: u8) -> Roster {
        let (pin, directory) = Directory::genesis(NET, [safe; 32], &key(1), account(1)).unwrap();
        directory.verify(&pin, pin.genesis).unwrap()
    }

    #[test]
    fn only_the_pinned_founder_can_grant_the_exact_scope() {
        let base = genesis(92);
        let bridge = public(&key(5));
        let mut wire = base
            .authorize_discord(&key(1), bridge, 7, &[8, 10])
            .unwrap();
        let roster = base.invite(&key(21), account(2)).unwrap();
        let member = roster.active(&public(&key(12))).unwrap().account;
        let roster = roster.trust(&key(1), member).unwrap();
        for channel in [8, 10] {
            roster.verify_discord(&wire, bridge, 7, channel).unwrap();
        }
        assert!(genesis(93).verify_discord(&wire, bridge, 7, 8).is_err());
        assert!(roster.verify_discord(&wire, public(&key(6)), 7, 8).is_err());
        assert!(roster.verify_discord(&wire, bridge, 6, 8).is_err());
        assert!(roster.verify_discord(&wire, bridge, 7, 9).is_err());
        assert!(roster.authorize_discord(&key(2), bridge, 7, &[8]).is_err());

        let proof = signed::verify(&wire, &[base.pin().initial_key], &[]).unwrap();
        let fields = proof.fields().unwrap();
        let forged = signed::sign(proof.kind(), fields, &[&key(2)]).unwrap();
        assert!(roster.verify_discord(&forged, bridge, 7, 8).is_err());
        let wrong_kind = signed::sign("netAccount", fields, &[&key(1)]).unwrap();
        assert!(roster.verify_discord(&wrong_kind, bridge, 7, 8).is_err());
        *wire.last_mut().unwrap() ^= 1;
        assert!(roster.verify_discord(&wire, bridge, 7, 8).is_err());
    }

    #[test]
    fn a_different_conversation_or_limited_grant_cannot_authorize_ongoing_mirroring() {
        let base = genesis(92);
        let bridge = public(&key(5));
        let sign = |conversation: Id, duration: &str, actions: &[&str]| {
            let fields = [
                Array(vec![
                    Bytes(base.pin().genesis.to_vec()),
                    Bytes(conversation.to_vec()),
                    Bytes(bridge.to_vec()),
                    Unsigned(7),
                    Text(duration.into()),
                    Array(actions.iter().map(|s| Text((*s).into())).collect()),
                ]),
                Bytes(8u64.to_be_bytes().to_vec()),
                Array(vec![]),
                Map(vec![]),
            ];
            signed::sign("discordMirror", &fields, &[&key(1)]).unwrap()
        };
        let general = base.general_conversation().unwrap();
        let actions = &["create", "edit", "delete"];
        let ongoing = sign(general, "ongoing", actions);
        base.verify_discord(&ongoing, bridge, 7, 8).unwrap();
        for limited in [
            sign(base.safe_conversation(), "ongoing", actions),
            sign(general, "once", actions),
            sign(general, "ongoing", &["create"]),
        ] {
            assert!(base.verify_discord(&limited, bridge, 7, 8).is_err());
        }
    }

    #[test]
    fn the_bridge_must_remain_a_dedicated_signing_key() {
        let base = genesis(92);
        for bridge in [
            [0; 32],
            [255; 32],
            public(&key(1)),
            public(&key(11)),
            public(&key(21)),
        ] {
            assert!(base.authorize_discord(&key(1), bridge, 7, &[8]).is_err());
        }
        let bridge = public(&key(22));
        let wire = base.authorize_discord(&key(1), bridge, 7, &[8]).unwrap();
        let joined = base.invite(&key(21), account(2)).unwrap();
        assert!(joined.verify_discord(&wire, bridge, 7, 8).is_err());
    }

    #[test]
    fn revocation_covers_every_scope_only_on_this_network_and_survives_merge() {
        let base = genesis(92);
        let [bridge, second, other] = [5, 6, 7].map(|seed| public(&key(seed)));
        let grant = base
            .authorize_discord(&key(1), bridge, 7, &[8, 10])
            .unwrap();
        let unaffected = base.authorize_discord(&key(1), other, 7, &[8]).unwrap();
        let revoked = base.revoke_discord(&key(1), bridge).unwrap();
        assert!(revoked.discord_revoked(bridge));
        assert_eq!(
            revoked.revoke_discord(&key(1), bridge).unwrap().tip(),
            revoked.tip()
        );
        assert_eq!(
            revoked.revoke_discord(&key(2), bridge).unwrap_err(),
            Error::Unauthorized
        );
        assert_eq!(
            base.revoke_discord(&key(1), [0; 32]).unwrap_err(),
            Error::InvalidProof
        );

        let sibling = base
            .invite(&key(21), account(2))
            .unwrap()
            .revoke_discord(&key(1), second)
            .unwrap();
        let concurrent = sibling
            .authorize_discord(&key(1), bridge, 11, &[12])
            .unwrap();
        let joined = revoked.merge(sibling.directory()).unwrap();
        let reverse = sibling.merge(revoked.directory()).unwrap();
        let reopened = joined
            .directory()
            .verify(&base.pin(), joined.tip())
            .unwrap();
        for roster in [&joined, &reverse, &reopened] {
            assert_eq!(roster.tip(), joined.tip());
            assert!(!roster.requires_update() && roster.ignored_founder_control().is_none());
            assert!(roster.discord_revoked(bridge) && roster.discord_revoked(second));
            assert_eq!(
                roster.verify_discord(&grant, bridge, 7, 8),
                Err(Error::Unauthorized)
            );
            assert_eq!(
                roster.verify_discord(&concurrent, bridge, 11, 12),
                Err(Error::Unauthorized)
            );
            assert_eq!(
                roster.authorize_discord(&key(1), bridge, 13, &[14]),
                Err(Error::Unauthorized)
            );
            assert!(!roster.discord_revoked(other));
            roster.verify_discord(&unaffected, other, 7, 8).unwrap();
            roster.authorize_discord(&key(1), other, 11, &[12]).unwrap();
        }
        assert_eq!(
            sibling
                .directory()
                .verify_extending(&base.pin(), joined.controls())
                .unwrap_err(),
            Error::Stale
        );
        let separate = genesis(93);
        assert!(separate.merge(revoked.directory()).is_err());
        separate
            .authorize_discord(&key(1), bridge, 7, &[8])
            .unwrap();
    }

    #[test]
    fn a_successor_cannot_reauthorize_a_retired_bridge() {
        let base = genesis(92);
        let founder = base.founder(&key(1)).unwrap();
        let bridge = public(&key(5));
        let next = base
            .revoke_discord(&key(1), bridge)
            .unwrap()
            .rotate_root(founder.id, &key(1), &key(2))
            .unwrap();
        assert!(next.discord_revoked(bridge));
        assert_eq!(
            next.authorize_discord(&key(2), bridge, 7, &[8]),
            Err(Error::Unauthorized)
        );
        let other = public(&key(6));
        assert_eq!(
            next.revoke_discord(&key(1), other).unwrap_err(),
            Error::Unauthorized
        );
        let both = next.revoke_discord(&key(2), other).unwrap();
        let mut directory = both.directory().clone();
        directory.changes.reverse();
        let reopened = directory.verify(&base.pin(), both.tip()).unwrap();
        assert!(reopened.discord_revoked(bridge) && reopened.discord_revoked(other));
    }

    #[hegel::test(test_cases = 12)]
    fn rotation_keeps_only_witnessed_and_successor_cuts_in_either_merge_order(tc: TestCase) {
        let base = genesis(92);
        let founder = base.founder(&key(1)).unwrap().id;
        let bridges = [5, 6, 7].map(|seed| public(&key(seed)));
        let mut branch = base.clone();
        let mut successor = base;
        let mut expected = Vec::new();
        for bridge in bridges {
            // A restored old root can make the same decision as either
            // generation, or a conflicting one which the rotation never saw.
            if tc.draw(gs::booleans()) {
                branch = branch.revoke_discord(&key(1), bridge).unwrap();
            }
            let witnessed = tc.draw(gs::booleans());
            if witnessed {
                successor = successor.revoke_discord(&key(1), bridge).unwrap();
            }
            expected.push((bridge, witnessed));
        }
        successor = successor.rotate_root(founder, &key(1), &key(2)).unwrap();
        for (bridge, revoked) in &mut expected {
            if tc.draw(gs::booleans()) {
                successor = successor.revoke_discord(&key(2), *bridge).unwrap();
                *revoked = true;
            }
        }
        let left = branch.merge(successor.directory()).unwrap();
        let right = successor.merge(branch.directory()).unwrap();
        assert_eq!(left.tip(), right.tip());
        for roster in [left, right] {
            for &(bridge, revoked) in &expected {
                assert_eq!(roster.discord_revoked(bridge), revoked);
                assert_eq!(
                    roster.authorize_discord(&key(2), bridge, 7, &[8]).is_ok(),
                    !revoked
                );
            }
        }
    }

    #[test]
    fn validate_the_whole_channel_set_even_if_the_founder_signed_it() {
        let base = genesis(92);
        let bridge = public(&key(5));
        assert!(base.authorize_discord(&key(1), bridge, 0, &[1]).is_err());
        let mut channels: Vec<u64> = (1..=4096).collect();
        let wire = base
            .authorize_discord(&key(1), bridge, u64::MAX, &channels)
            .unwrap();
        base.verify_discord(&wire, bridge, u64::MAX, 4096).unwrap();
        channels.push(4097);
        let proof = signed::verify(&wire, &[base.pin().initial_key], &[]).unwrap();
        let mut fields = proof.fields().unwrap().to_vec();
        for invalid in [&[][..], &[0, 1], &[1, 1], &[2, 1], &channels] {
            assert!(
                base.authorize_discord(&key(1), bridge, u64::MAX, invalid)
                    .is_err()
            );
            fields[1] = Bytes(invalid.iter().flat_map(|id| id.to_be_bytes()).collect());
            let wire = signed::sign(KIND, &fields, &[&key(1)]).unwrap();
            assert!(base.verify_discord(&wire, bridge, u64::MAX, 1).is_err());
        }
    }

    #[test]
    fn rotation_requires_reissue_and_a_fork_or_freeze_suspends_authority() {
        let base = genesis(92);
        let founder = base.founder(&key(1)).unwrap();
        let bridge = public(&key(5));
        let issue = |roster: &Roster, seed| roster.authorize_discord(&key(seed), bridge, 7, &[8]);
        let old = issue(&base, 1).unwrap();
        let next = base.rotate_root(founder.id, &key(1), &key(2)).unwrap();
        assert!(issue(&next, 1).is_err());
        assert!(next.verify_discord(&old, bridge, 7, 8).is_err());
        let new = issue(&next, 2).unwrap();
        next.verify_discord(&new, bridge, 7, 8).unwrap();

        let sibling = base.rotate_root(founder.id, &key(1), &key(3)).unwrap();
        let fork = next.merge(sibling.directory()).unwrap();
        assert!(issue(&fork, 2).is_err());
        assert!(issue(&fork, 3).is_err());
        assert!(fork.revoke_discord(&key(2), bridge).is_err());
        assert!(fork.verify_discord(&new, bridge, 7, 8).is_err());

        let frozen = base
            .extend(
                &[&key(1)],
                vec![founder.id],
                base.history_frontier(),
                founder,
                Action::Account {
                    effect: "add".into(),
                    critical: true,
                    feature: "future".into(),
                    payload: vec![],
                },
            )
            .unwrap();
        assert!(issue(&frozen, 1).is_err());
        assert!(frozen.revoke_discord(&key(1), bridge).is_err());
        assert!(frozen.verify_discord(&old, bridge, 7, 8).is_err());
    }
}
