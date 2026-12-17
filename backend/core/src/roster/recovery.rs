//! A root pins one independent authority. Its public recipient lets a
//! later rotation protect the next generation without re-entering the code.
use super::*;
use signed::Value::{Array, Bytes, Map};

const ENROLL: &str = "recovery";
const PROOF: &str = "netRecovery";
const SLOT: &str = "recoveryHistory";
pub(super) const ANCHOR: &str = "initialRecovery";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    pub signing: Id,
    pub recipient: Id,
    /// Certified generation public key → HPKE encapsulation and ciphertext.
    #[serde(with = "rekey::wraps")]
    pub wraps: BTreeMap<Id, [u8; 80]>,
}

impl Recovery {
    pub(super) fn payload(
        &self,
        domain: Id,
        account: Id,
        parents: &[Id],
        key: &SigningKey,
    ) -> Result<Vec<u8>, Error> {
        let fields = [
            Bytes(domain.to_vec()),
            Bytes(account.to_vec()),
            Bytes(records::set_root("parents", parents)?.to_vec()),
            Bytes(self.recipient.to_vec()),
            Bytes(rekey::wraps::pack(&self.wraps)),
            Array(vec![]),
            Map(vec![]),
        ];
        let proof = signed::sign(PROOF, &fields, &[key])?;
        Ok(signed::encode(&Array(vec![
            Bytes(self.signing.to_vec()),
            Bytes(proof),
        ]))?)
    }

    fn verify(domain: Id, account: Id, parents: &[Id], payload: &[u8]) -> Result<Self, Error> {
        let Array(parts) = signed::decode(payload)? else {
            return Err(Error::InvalidProof);
        };
        let [Bytes(key), Bytes(wire)] = parts.as_slice() else {
            return Err(Error::InvalidProof);
        };
        let signing = key.as_slice().try_into().map_err(|_| Error::InvalidProof)?;
        let proof = signed::verify(wire, &[signing], &[])?;
        let Some(
            [
                Bytes(genesis),
                Bytes(issuer),
                Bytes(frontier),
                Bytes(recipient),
                Bytes(wraps),
                _,
                _,
            ],
        ) = proof.fields()
        else {
            return Err(Error::InvalidProof);
        };
        if proof.kind() != PROOF
            || genesis != &domain
            || issuer != &account
            || frontier != &records::set_root("parents", parents)?
        {
            return Err(Error::InvalidProof);
        }
        Ok(Self {
            signing,
            recipient: recipient
                .as_slice()
                .try_into()
                .map_err(|_| Error::InvalidProof)?,
            wraps: rekey::wraps::unpack(wraps).map_err(|_| Error::InvalidProof)?,
        })
    }

    // Check against devices and generations in the signed view only.
    pub(super) fn check(&self, member: &Member) -> Result<(), Error> {
        self.check_keys(member, self.signing, self.recipient)
    }

    // A coordinator knows the certified generation set, but only receives
    // a commitment to the proposed ciphertexts for it.
    pub(super) fn check_keys(
        &self,
        member: &Member,
        signing: Id,
        recipient: Id,
    ) -> Result<(), Error> {
        let generations = member.generations().collect::<BTreeSet<_>>();
        if member.rotation.forked
            || generations.is_empty()
            || !generations.iter().eq(self.wraps.keys())
        {
            return Err(Error::InvalidProof);
        }
        let mut keys = generations;
        keys.insert(member.root);
        keys.extend(member.recovery.enrollment.map(|e| e.service));
        keys.extend(member.successors.values().copied());
        keys.extend(member.devices.values().flat_map(Certificate::all_keys));
        if !keys.insert(signing) {
            return Err(Error::IdentityConflict);
        }
        records::insert_recipient(&mut keys, recipient)
    }
}

impl Change {
    pub(super) fn enrollment(&self) -> Option<&[u8]> {
        match &self.action {
            Action::Account {
                effect,
                critical: true,
                feature,
                payload,
            } if effect == "add" && feature == ENROLL => Some(payload),
            _ => None,
        }
    }
}

// Authentication runs in dependency order. Keep sibling claims distinct:
// a later arrival can neither replace the first code nor decide a fork.
#[derive(Clone, Debug, Default)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(super) struct Evidence {
    pub(super) enrollment: Option<Enrollment>,
    // The anchor is part of the revision itself, before any control.
    initial: Option<(Id, Id)>,
    claims: BTreeMap<Id, Recovery>,
    pub(super) replacements: BTreeMap<Id, (Id, Recovery)>,
    slots: BTreeMap<Id, (Id, [u8; 80])>,
    resolved: Option<Recovery>,
}

impl Evidence {
    pub(super) fn role_keys(&self) -> impl Iterator<Item = Id> + '_ {
        self.enrollment
            .into_iter()
            .map(|e| e.service)
            .chain(self.claims.values().flat_map(|r| [r.signing, r.recipient]))
    }

    pub(super) fn is_anchored(&self) -> bool {
        self.initial.is_some()
    }

    pub(super) fn reserved_at(&self, key: Id, at: &Id, ancestry: &Ancestry) -> bool {
        self.enrollment.is_some_and(|e| e.service == key)
            || self.replacements.iter().any(|(id, (_, r))| {
                ancestry.includes(at, id) && (key == r.signing || key == r.recipient)
            })
            || self.claims.iter().any(|(id, r)| {
                (self.initial.is_some() || ancestry.includes(at, id))
                    && (key == r.signing || key == r.recipient)
            })
    }

    pub(super) fn anchored(
        member: &Member,
        context: (Id, Id),
        payload: &[u8],
    ) -> Result<Self, Error> {
        let authority = Recovery::verify(context.0, context.1, &[], payload)?;
        authority.check(member)?;
        Ok(Self {
            enrollment: member.recovery.enrollment,
            initial: Some(context),
            claims: BTreeMap::from([(member.id, authority)]),
            replacements: BTreeMap::new(),
            slots: BTreeMap::new(),
            resolved: None,
        })
    }

    pub(super) fn anchor_conflicts(&self, keys: &BTreeSet<Id>) -> bool {
        self.enrollment.is_some_and(|e| keys.contains(&e.service))
            || self.initial.is_some()
                && self
                    .current()
                    .is_some_and(|r| keys.contains(&r.signing) || keys.contains(&r.recipient))
    }

    pub(super) fn current(&self) -> Option<&Recovery> {
        if self.claims.len() != 1 {
            return None;
        }
        self.claims.values().next()
    }

    pub(super) fn enroll(
        &mut self,
        pin: &Pin,
        change: &Change,
        payload: &[u8],
        ancestry: &Ancestry,
    ) -> Result<(), Error> {
        if self.initial.is_some()
            || self
                .claims
                .keys()
                .any(|id| id != &change.id && ancestry.includes(&change.id, id))
        {
            return Err(Error::IdentityConflict);
        }
        let recovery = Recovery::verify(pin.genesis, change.issuers[0], &change.parents, payload)?;
        self.claims.insert(change.id, recovery);
        Ok(())
    }

    pub(super) fn later_slots<'a>(
        &'a self,
        member: &Member,
        at: Option<&'a Id>,
        ancestry: &'a Ancestry,
    ) -> Result<impl Iterator<Item = (Id, [u8; 80])> + 'a, Error> {
        let reset = member.latest_backup(at, ancestry)?;
        Ok(self.slots.iter().filter_map(move |(id, &slot)| {
            (at.is_none_or(|decision| ancestry.includes(decision, id))
                && reset.is_none_or(|r| ancestry.includes(id, &r)))
            .then_some(slot)
        }))
    }
}

impl Member {
    // The code has its own succession chain. A service replacement spends
    // it without installing a new root or changing any device cut.
    fn latest_backup(&self, at: Option<&Id>, ancestry: &Ancestry) -> Result<Option<Id>, Error> {
        let mut latest = self.latest_reset(at, ancestry)?;
        for &id in self.recovery.replacements.keys() {
            if at.is_some_and(|at| !ancestry.includes(at, &id)) {
                continue;
            }
            if let Some(prior) = latest {
                if ancestry.includes(&prior, &id) {
                    continue;
                }
                if !ancestry.includes(&id, &prior) {
                    return Err(Error::IdentityConflict);
                }
            }
            latest = Some(id);
        }
        Ok(latest)
    }

    pub(super) fn recovery_at(
        &self,
        at: Option<&Id>,
        ancestry: &Ancestry,
    ) -> Result<Option<&Recovery>, Error> {
        if let Some(id) = self.latest_backup(at, ancestry)? {
            if let Some((_, replacement)) = self.recovery.replacements.get(&id) {
                return Ok(Some(replacement));
            }
            return Ok(Some(&self.resets[&id].recovery));
        }
        let mut claims = self.recovery.claims.iter().filter(|(id, _)| {
            self.recovery.initial.is_some()
                || at.is_none_or(|decision| ancestry.includes(decision, id))
        });
        let first = claims.next();
        if claims.next().is_some() {
            return Err(Error::IdentityConflict);
        }
        Ok(first.map(|(_, r)| r))
    }

    pub(super) fn record_rotation(
        &mut self,
        record: &signed::Verified<'_>,
        generation: Id,
        ancestry: &Ancestry,
    ) -> Result<(), Error> {
        let Some([.., Map(extensions)]) = record.fields() else {
            return Err(Error::InvalidProof);
        };
        let slot = extensions.iter().find(|(name, _)| name == SLOT);
        let Some(authority) = self.recovery_at(Some(&record.id()), ancestry)? else {
            return if slot.is_none() {
                Ok(())
            } else {
                Err(Error::InvalidProof)
            };
        };
        if [authority.signing, authority.recipient].contains(&generation) {
            return Err(Error::IdentityConflict);
        }
        let Some((_, Bytes(ciphertext))) = slot else {
            return Err(Error::InvalidProof);
        };
        let wrap = ciphertext
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidProof)?;
        self.recovery.slots.insert(record.id(), (generation, wrap));
        Ok(())
    }
}

impl Member {
    pub(super) fn check_enrollment(&self, change: &Change) -> Result<(), Error> {
        self.recovery
            .claims
            .get(&change.id)
            .ok_or(Error::InvalidProof)?
            .check(self)
    }

    // Run after validating the exact original coverage. Retain the slots
    // even for rival rotations, for use during recovery.
    pub(super) fn finish_recovery(&mut self, ancestry: &Ancestry) {
        if self.rotation.conflicting_resets() {
            return;
        }
        let Ok(Some(mut recovery)) = self.recovery_at(None, ancestry).map(|r| r.cloned()) else {
            return;
        };
        let Ok(slots) = self.recovery.later_slots(self, None, ancestry) else {
            return;
        };
        for (generation, ciphertext) in slots {
            recovery.wraps.entry(generation).or_insert(ciphertext);
        }
        self.recovery.resolved = Some(recovery);
    }
}

impl Roster {
    /// A backup added by the root after admission can restore history
    /// secrets, but cannot prove ownership against that very same root.
    pub fn recovery_anchored(&self, account: &Id) -> bool {
        self.members
            .get(account)
            .is_some_and(|member| member.recovery.is_anchored())
    }

    /// KDF and HPKE inputs. An initial account cannot commit to the ID of
    /// the genesis that will itself commit to this account.
    pub fn recovery_context(&self, account: &Id) -> Option<(Id, Id)> {
        let member = self.members.get(account)?;
        Some(
            member
                .recovery
                .initial
                .unwrap_or((self.pin.genesis, *account)),
        )
    }

    pub fn recovery(&self, account: &Id) -> Option<&Recovery> {
        let member = self.members.get(account)?;
        if member.resets.is_empty() && member.recovery.replacements.is_empty() {
            member
                .recovery
                .resolved
                .as_ref()
                .or_else(|| member.recovery.current())
        } else {
            member.recovery.resolved.as_ref()
        }
    }

    /// The extra wrap is an extension of the same signed device cut.
    /// It cannot be lost independently of the new survivor generation.
    pub fn revoke_with_recovery(
        &self,
        root: &SigningKey,
        account: Id,
        rekey: HistoryRekey,
        heads: &[Head],
        recovery: [u8; 80],
    ) -> Result<Self, Error> {
        if self.account_root(&account) != Some(public(root)) {
            return Err(Error::Unauthorized);
        }
        self.sign_rekey(root, (account, None), rekey, heads, recovery)
    }

    /// An older installation can reject a service addition, without
    /// acquiring general account authority. Replay verifies both parents.
    pub fn remove_sign_in(
        &self,
        signer: &SigningKey,
        grant: Id,
        rekey: HistoryRekey,
        heads: &[Head],
        recovery: [u8; 80],
    ) -> Result<Self, Error> {
        let notice = self
            .sign_ins
            .get(&grant)
            .filter(|n| n.device == rekey.device)
            .ok_or(Error::Unauthorized)?;
        let account = notice.revision;
        let key = public(signer);
        let member = &self.members[&account];
        let (&sibling, cert) = member
            .devices
            .iter()
            .find(|(id, cert)| {
                cert.signing_key == key && self.active_grant(member, **id, cert).is_some()
            })
            .ok_or(Error::Unauthorized)?;
        if !self.can_remove_sign_in(&cert.endpoint, grant) {
            return Err(Error::Unauthorized);
        }
        self.sign_rekey(
            signer,
            (account, Some((grant, sibling))),
            rekey,
            heads,
            recovery,
        )
    }

    fn sign_rekey(
        &self,
        signer: &SigningKey,
        (account, sign_in): (Id, Option<(Id, Id)>),
        rekey: HistoryRekey,
        heads: &[Head],
        recovery: [u8; 80],
    ) -> Result<Self, Error> {
        let member = self
            .members
            .get(&account)
            .filter(|m| {
                self.eligible(m) && !self.requires_update() && m.recovery.current().is_some()
            })
            .ok_or(Error::Unauthorized)?;
        if rekey.parent != self.tip() {
            return Err(Error::Stale);
        }
        self.check_not_holder([rekey.public])?;
        member.check_rekey(&rekey, &self.disputed)?;
        let parents = self.history_frontier();
        let issuers = vec![account];
        let action = Action::Revoke {
            rekey,
            heads: heads.to_vec(),
            sign_in,
        };
        let mut statement =
            Statement::control(self.network(), &parents, &issuers, member, &action)?;
        statement
            .extensions()
            .push((SLOT.into(), Bytes(recovery.to_vec())));
        let wire = statement.sign(&[signer])?;
        let id = statement.verify(&wire, &[public(signer)])?;
        let mut directory = self.directory.clone();
        directory.changes.push(Change {
            id,
            issuers,
            parents,
            action,
            wire,
        });
        directory.verify_extending(&self.pin, &self.controls)
    }

    // Only historical fixtures issue late enrollments. Existing signed
    // backups remain verifiable, but new accounts must pin at sign-up.
    #[cfg(test)]
    pub(super) fn enroll_recovery(
        &self,
        root: &SigningKey,
        account: Id,
        signing: &SigningKey,
        recipient: Id,
        wraps: BTreeMap<Id, [u8; 80]>,
    ) -> Result<Self, Error> {
        let member = self
            .members
            .get(&account)
            .filter(|_| {
                self.account_root(&account) == Some(public(root)) && !self.requires_update()
            })
            .ok_or(Error::Unauthorized)?;
        if !member.recovery.claims.is_empty() {
            return Err(Error::IdentityConflict);
        }
        let enrollment = Recovery {
            signing: public(signing),
            recipient,
            wraps,
        };
        self.check_not_holder([enrollment.signing, recipient])?;
        enrollment.check(member)?;
        let parents = self.history_frontier();
        let payload = enrollment.payload(self.pin.genesis, account, &parents, signing)?;
        self.extend(
            &[root],
            vec![account],
            parents,
            member,
            Action::Account {
                effect: "add".into(),
                critical: true,
                feature: ENROLL.into(),
                payload,
            },
        )
    }
}
