//! Authenticate the complete parent graph before projecting removal cuts.
//! In particular, never decide whether an invitation survived from the
//! order in which a pair of controls happened to reach this reader.

use super::*;

impl Directory {
    pub(super) fn check_genesis(&self, pin: &Pin) -> Result<(Member, GeneralPolicy), Error> {
        if self.initial.root != pin.initial_key {
            return Err(Error::WrongPin);
        }
        let mut initial = self.initial.member(pin.network)?;
        let statement = Statement::genesis(pin.network, pin.safe_conversation, initial.id)?;
        let record = statement.authenticate(&self.genesis, &[pin.initial_key])?;
        if record.id() != pin.genesis {
            return Err(Error::WrongPin);
        }
        initial.admissions.insert(pin.genesis);
        Ok((initial, Statement::general_policy(&record)?))
    }

    /// Check every wire, including duplicates, and require every previously
    /// accepted ID. No addition, however recent, can replace an omitted cut.
    pub fn verify_extending(&self, pin: &Pin, saved: &[Id]) -> Result<Roster, Error> {
        self.verify_extending_with_cache_words(pin, saved, ancestry::CACHE_WORDS)
    }

    pub(super) fn verify_extending_with_cache_words(
        &self,
        pin: &Pin,
        saved: &[Id],
        words: usize,
    ) -> Result<Roster, Error> {
        self.check_budget()?;
        if saved.len() > MAX_SET_IDS {
            return Err(Error::Record(signed::Error::Limit));
        }
        let (initial, mut general) = self.check_genesis(pin)?;
        let requires_recovery = initial.recovery.is_anchored();
        let mut members = BTreeMap::from([(initial.id, initial)]);
        let mut ancestry = Ancestry::with_cache_words(pin.genesis, words);
        let mut ordered = vec![];
        let mut policies = vec![];
        let mut sign_ins = BTreeMap::new();
        let mut names = BTreeMap::new();
        let mut pending: Vec<_> = self.changes.iter().collect();
        while !pending.is_empty() {
            let before = pending.len();
            let ready = pending
                .extract_if(.., |c| ancestry.ready(c))
                .collect::<Vec<_>>();
            if pending.len() == before {
                return Err(Error::MissingParent);
            }
            for change in ready {
                let fresh = ancestry.insert(change)?;
                let level = change.authenticate(
                    pin,
                    general.channel.general(),
                    requires_recovery,
                    &mut members,
                    &ancestry,
                    &mut sign_ins,
                )?;
                if let Some(name) = change.removal_name(pin, &members, &ancestry)? {
                    names.insert(change.id, name);
                }
                if fresh {
                    ordered.push(change);
                    if let Some(level) = level {
                        policies.push((change, level));
                    }
                }
            }
        }
        if !saved.iter().all(|id| ancestry.contains(id)) {
            return Err(Error::Stale);
        }
        let (disputed, updates) =
            projection::project(*pin, &ordered, &mut members, &ancestry, names, &sign_ins)?;
        let mut reserved = BTreeMap::<Id, Vec<Id>>::new();
        for (change, level) in policies {
            // A concurrent holder loses storage authority, never membership.
            // Only an actual designation or retirement in the signed past
            // reserves its keys against a fresh sign-in.
            if !sign_ins.is_empty()
                && let Some((key, _)) = level.holder(&change.action, pin.genesis)
            {
                for alias in holders::aliases(key) {
                    reserved.entry(alias).or_default().push(change.id);
                }
            }
            general.apply_authenticated(
                change,
                level,
                pin.genesis,
                &updates,
                &ancestry,
                &members,
            )?;
        }

        general.suppress_conflicting_holders(&members);
        let mut controls = ancestry.sorted();
        let tip = records::set_root("network", &controls)?;
        let genesis = controls.binary_search(&pin.genesis).unwrap();
        controls[..=genesis].rotate_right(1);
        ordered.sort_unstable_by_key(|c| c.id);
        let mut notices = BTreeMap::new();
        for change in &ordered {
            if let Action::SignIn {
                device,
                request,
                evidence,
                ..
            } = &change.action
            {
                if request
                    .certificate()
                    .all_keys()
                    .filter_map(|key| reserved.get(&key))
                    .flatten()
                    .any(|id| ancestry.includes(&change.id, id))
                {
                    return Err(Error::IdentityConflict);
                }
                notices.entry(evidence.grant).or_insert(signin::Notice {
                    grant: evidence.grant,
                    revision: change.issuers[0],
                    device: *device,
                    endpoint: request.endpoint(),
                    issued_ms: sign_ins[&change.id].1.issued,
                });
            }
        }
        Ok(Roster {
            pin: *pin,
            sign_ins: notices,
            general,
            updates,
            directory: Directory {
                initial: self.initial.clone(),
                genesis: self.genesis.clone(),
                changes: ordered.into_iter().cloned().collect(),
            },
            controls,
            ancestry,
            tip,
            members,
            disputed,
        })
    }
}

impl Roster {
    // Grandfather the signed history of pre-recovery networks. A new
    // founder's initial pin makes the requirement permanent for everyone.
    pub(super) fn requires_recovery(&self) -> bool {
        self.members
            .values()
            .any(|m| m.is_founder(&self.pin) && m.recovery.is_anchored())
    }

    /// Bind a history grant to the issuer's exact view without replacing
    /// this reader's current membership or forgetting subsequent removals.
    pub fn history_frontier(&self) -> Vec<Id> {
        self.ancestry.frontier()
    }

    /// Compare two previously authenticated frontiers in this directory.
    /// Neither the size of the sets nor the local relay order proves
    /// containment. Every earlier tip must be a tip or an ancestor.
    pub fn history_covers(&self, later: &[Id], earlier: &[Id]) -> bool {
        !earlier.is_empty()
            && self
                .ancestry
                .snapshot(later)
                .is_ok_and(|set| earlier.iter().all(|tip| set.contains(tip)))
    }

    pub fn history_view(&self, frontier: &[Id]) -> Result<Self, Error> {
        let controls = self.ancestry.snapshot(frontier)?;
        let mut directory = self.directory.clone();
        directory
            .changes
            .retain(|change| controls.contains(&change.id));
        let view = directory.verify(&self.pin, self.pin.genesis)?;
        if view.history_frontier() != frontier {
            return Err(Error::InvalidProof);
        }
        Ok(view)
    }

    // A locally authorized decision extends the entire current set and
    // cannot invalidate a concurrent branch. Recheck its wire and apply
    // just that delta. Never take this shortcut for received evidence.
    pub(super) fn apply_local(&self, change: Change) -> Result<Self, Error> {
        // Even an opaque name must pass the exact parent-view dispute,
        // rotation and admission checks used for received decisions.
        if matches!(&change.action, Action::Remove { names, .. } if !names.is_empty()) {
            if self.has_control(&change.id) {
                return Err(Error::InvalidProof);
            }
            let mut directory = self.directory.clone();
            directory.changes.push(change);
            return directory.verify_extending(&self.pin, &self.controls);
        }
        let mut next = self.clone();
        if !next.ancestry.insert(&change)? {
            return Err(Error::InvalidProof);
        }
        let level = change.authenticate(
            &self.pin,
            next.general_conversation(),
            next.requires_recovery(),
            &mut next.members,
            &next.ancestry,
            &mut BTreeMap::new(),
        )?;
        match &change.action {
            // Sign-in always goes through full historical projection.
            Action::SignIn { .. }
            | Action::Revoke {
                sign_in: Some(_), ..
            } => {
                return Err(Error::InvalidProof);
            }
            // authenticate installed the grant.
            Action::Invite { .. }
            | Action::Device { .. }
            | Action::DeviceAfter { .. }
            | Action::Trust(_) => {}
            Action::EnableGeneralFiles { .. }
            | Action::EnableGeneralNotes { .. }
            | Action::EnableGeneralCalendar { .. }
            | Action::Control { .. } => {
                next.general.apply_authenticated(
                    &change,
                    level.ok_or(Error::InvalidProof)?,
                    self.pin.genesis,
                    &next.updates,
                    &next.ancestry,
                    &next.members,
                )?;
            }
            Action::Account { .. } => {
                if change.enrollment().is_some() {
                    next.members[&change.issuers[0]].check_enrollment(&change)?;
                }
                next.updates.apply(&change, &next.ancestry, &next.members);
                if let Some(name) = change.name_claim() {
                    let member = next.members.get_mut(&change.issuers[0]).unwrap();
                    member.display_name = Some(name.into_owned());
                }
            }
            Action::Revoke { rekey, .. } => {
                let member = next.members.get_mut(&change.issuers[0]).unwrap();
                let paired = member
                    .devices
                    .iter()
                    .filter_map(|(&id, cert)| cert.pairings.is_some().then_some(id));
                member.rotation.advance(change.id, rekey, paired);
            }
            Action::WithdrawTrust(id) => next.members.get_mut(id).unwrap().trust.clear(),
            Action::Remove { account, .. } => {
                let root = next.members[account].root;
                let mut removal = Removal::new(change.id);
                removal.include(&change);
                let removal = Arc::new(removal);
                for member in next.members.values_mut().filter(|m| m.root == root) {
                    member.removal = Some(Arc::clone(&removal));
                }
            }
        }
        let position = next.controls[1..].partition_point(|id| *id < change.id);
        next.controls.insert(position + 1, change.id);
        next.directory.changes.insert(position, change);
        next.directory.check_budget()?;
        next.tip = records::set_root("network", &next.ancestry.sorted())?;
        Ok(next)
    }
}

impl Change {
    // Only founder policies have an introduction level. Read it from the
    // verified extension map, never from detached JSON or a peer's version.
    fn authenticate(
        &self,
        pin: &Pin,
        general: Option<Id>,
        requires_recovery: bool,
        members: &mut BTreeMap<Id, Member>,
        ancestry: &Ancestry,
        sign_ins: &mut BTreeMap<Id, (Id, signin::Checked)>,
    ) -> Result<Option<Introduction>, Error> {
        match &self.action {
            Action::Invite { device, proof } => {
                let [issuer] = self.issuers.as_slice() else {
                    return Err(Error::Unauthorized);
                };
                let signer = members.get(issuer).ok_or(Error::Unauthorized)?;
                let cert = signer.devices.get(device).ok_or(Error::Unauthorized)?;
                let [parent] = self.parents.as_slice() else {
                    return Err(Error::Unauthorized);
                };
                let authorized = match &cert.pairings {
                    None => signer.admissions.contains(parent),
                    Some(paths) => paths.iter().any(|(_, id)| id == parent),
                };
                if !authorized {
                    return Err(Error::Unauthorized);
                }
                let member = proof.member(pin.network)?;
                // Every path from an anchored founder must preserve the
                // requirement, including invitations signed by older peers.
                if requires_recovery && !member.recovery.is_anchored()
                    || member.root == signer.root
                    || member.root == pin.initial_key
                {
                    return Err(Error::Unauthorized);
                }
                self.check_statement(pin.network, &member, &[cert.signing_key])?;
                members
                    .entry(member.id)
                    .or_insert(member)
                    .admissions
                    .insert(self.id);
            }
            Action::Device { device, request }
            | Action::DeviceAfter {
                device, request, ..
            }
            | Action::SignIn {
                device, request, ..
            } => {
                let [account] = self.issuers.as_slice() else {
                    return Err(Error::Unauthorized);
                };
                let admission = match (&self.action, self.parents.as_slice()) {
                    (Action::Device { .. }, [id]) => id,
                    (Action::DeviceAfter { admission, .. }, _)
                        if !self.parents.contains(&pin.genesis)
                            && ancestry.contains(admission)
                            && ancestry.includes(&self.id, admission) =>
                    {
                        admission
                    }
                    (Action::SignIn { admission, .. }, parents)
                        if (parents.len() == 1 || !parents.contains(&pin.genesis))
                            && ancestry.contains(admission)
                            && ancestry.includes(&self.id, admission) =>
                    {
                        admission
                    }
                    _ => return Err(Error::Unauthorized),
                };
                let target = members
                    .get_mut(account)
                    .filter(|m| m.admissions.contains(admission))
                    .ok_or(Error::Unauthorized)?;
                if request.verify(*pin, *account)? != *device {
                    return Err(Error::InvalidProof);
                }
                if let Action::SignIn { evidence, .. } = &self.action {
                    self.check_statement(pin.network, target, &[request.signing_key()])?;
                    let checked = evidence.authenticate(target)?;
                    // The attempt is detached. Even a duplicate's hint must
                    // agree with the scope checked later in projection.
                    if let Some((prior, _)) = sign_ins.insert(self.id, (evidence.attempt, checked))
                        && prior != evidence.attempt
                    {
                        return Err(Error::InvalidProof);
                    }
                } else {
                    self.check_statement(
                        pin.network,
                        target,
                        &[target.authority(Some(&self.id), ancestry)?],
                    )?;
                }
                let cert = request.certificate();
                target.check_device(&cert, false)?;
                target
                    .devices
                    .entry(*device)
                    .or_insert(cert)
                    .pairings
                    .as_mut()
                    .ok_or(Error::IdentityConflict)?
                    .insert((*admission, self.id));
            }
            Action::Revoke {
                rekey,
                heads,
                sign_in,
            } => {
                let [account] = self.issuers.as_slice() else {
                    return Err(Error::Unauthorized);
                };
                let target = members.get_mut(account).ok_or(Error::Unauthorized)?;
                let statement = Statement::control(
                    pin.network,
                    &self.parents,
                    &self.issuers,
                    target,
                    &self.action,
                )?;
                let authority = target.authority(Some(&self.id), ancestry)?;
                let signer = match sign_in {
                    None => authority,
                    Some((_, sibling)) => {
                        target
                            .devices
                            .get(sibling)
                            .ok_or(Error::Unauthorized)?
                            .signing_key
                    }
                };
                let record = statement.authenticate(&self.wire, &[signer])?;
                if record.id() != self.id {
                    return Err(Error::InvalidProof);
                }
                target.record_rotation(&record, rekey.public, ancestry)?;
                let target = &members[account];
                // A cut must see a pairing or a recovery, so genesis cannot
                // be a tip. Do not accept the old redundant full-set form.
                if self.parents.contains(&pin.genesis)
                    || heads.iter().any(|head| head.device != rekey.device)
                {
                    return Err(Error::InvalidProof);
                }
                let snapshot = ancestry.snapshot(&self.parents)?;
                if records::set_root("network", &snapshot.into_iter().collect::<Vec<_>>())?
                    != rekey.parent
                {
                    return Err(Error::InvalidProof);
                }
                heads::verify(pin, general, members, target, heads, |id| {
                    ancestry.contains(id) && ancestry.includes(&self.id, id)
                })?;
            }
            Action::EnableGeneralFiles { .. }
            | Action::EnableGeneralNotes { .. }
            | Action::EnableGeneralCalendar { .. }
            | Action::Control { .. } => {
                let [issuer] = self.issuers.as_slice() else {
                    return Err(Error::Unauthorized);
                };
                let founder = members
                    .get(issuer)
                    .filter(|m| m.is_founder(pin))
                    .ok_or(Error::Unauthorized)?;
                let statement = Statement::control(
                    pin.network,
                    &self.parents,
                    &self.issuers,
                    founder,
                    &self.action,
                )?;
                let record = statement
                    .authenticate(&self.wire, &[founder.authority(Some(&self.id), ancestry)?])?;
                if record.id() != self.id {
                    return Err(Error::InvalidProof);
                }
                let Some([.., signed::Value::Map(extensions)]) = record.fields() else {
                    return Err(Error::InvalidProof);
                };
                return Ok(Some(Introduction::authenticated(extensions)));
            }
            Action::Account { .. } => {
                let [account] = self.issuers.as_slice() else {
                    return Err(Error::Unauthorized);
                };
                // Ancestry checks the antichain except for the legacy
                // full-set form. Genesis is a frontier only by itself.
                if self.parents.len() != 1 && self.parents.contains(&pin.genesis) {
                    return Err(Error::InvalidProof);
                }
                if let Some(payload) = self.reset() {
                    let member = members
                        .get(account)
                        .filter(|member| member.recovery.is_anchored())
                        .ok_or(Error::Unauthorized)?;
                    let old = member
                        .recovery_at(Some(&self.id), ancestry)?
                        .ok_or(Error::Unauthorized)?
                        .signing;
                    self.check_statement(pin.network, member, &[old])?;
                    let (root, reset) = AccountReset::verify(self, pin, old, payload, ancestry)?;
                    heads::verify(pin, general, members, member, &reset.heads, |id| {
                        ancestry.contains(id) && ancestry.includes(&self.id, id)
                    })?;
                    let member = members.get_mut(account).unwrap();
                    member.successors.insert(self.id, root);
                    member.resets.insert(self.id, reset);
                    return Ok(None);
                }
                let member = members.get_mut(account).ok_or(Error::Unauthorized)?;
                if let Some(payload) = self.replacement() {
                    member.accept_replacement(pin, self, payload, ancestry)?;
                    return Ok(None);
                }
                let from = member.authority(Some(&self.id), ancestry)?;
                self.check_statement(pin.network, member, &[from])?;
                if let Some(payload) = self.enrollment() {
                    member.recovery.enroll(pin, self, payload, ancestry)?;
                } else if let Some(payload) = self.succession() {
                    member.accept_root(pin, self, from, payload, ancestry)?;
                }
            }
            Action::Trust(account)
            | Action::WithdrawTrust(account)
            | Action::Remove { account, .. } => {
                let target = members.get(account).ok_or(Error::Unauthorized)?;
                if target.root == pin.initial_key
                    || !target
                        .admissions
                        .iter()
                        .any(|id| ancestry.includes(&self.id, id))
                    || self.issuers.contains(account)
                    || !self.issuers.is_sorted_by(|a, b| a < b)
                {
                    return Err(Error::Unauthorized);
                }
                let mut roots = vec![];
                for issuer in &self.issuers {
                    let signer = members.get(issuer).ok_or(Error::Unauthorized)?;
                    match self.issuers.len() {
                        1 if signer.root == pin.initial_key => {}
                        3 if signer
                            .trust
                            .iter()
                            .any(|id| ancestry.includes(&self.id, id)) => {}
                        _ => return Err(Error::Unauthorized),
                    }
                    roots.push(signer.authority(Some(&self.id), ancestry)?);
                }
                self.check_statement(pin.network, target, &roots)?;
                if let Action::Remove { heads, .. } = &self.action {
                    if heads.len() != roots.len() {
                        return Err(Error::InvalidProof);
                    }
                    for list in heads {
                        heads::verify(pin, general, members, target, list, |id| {
                            ancestry.contains(id) && ancestry.includes(&self.id, id)
                        })?;
                    }
                }
                if matches!(self.action, Action::Trust(_)) {
                    members.get_mut(account).unwrap().trust.insert(self.id);
                }
            }
        }
        Ok(None)
    }

    pub(super) fn governed(&self) -> Option<Id> {
        match self.action {
            Action::Invite { .. }
            | Action::Device { .. }
            | Action::DeviceAfter { .. }
            | Action::SignIn { .. }
            | Action::EnableGeneralFiles { .. }
            | Action::EnableGeneralNotes { .. }
            | Action::EnableGeneralCalendar { .. }
            | Action::Control { .. }
            | Action::Account { .. }
            | Action::Revoke { .. } => None,
            Action::Trust(id) | Action::WithdrawTrust(id) | Action::Remove { account: id, .. } => {
                Some(id)
            }
        }
    }

    pub(super) fn check_statement(
        &self,
        network: Id,
        target: &Member,
        keys: &[PublicKey],
    ) -> Result<(), Error> {
        let statement =
            Statement::control(network, &self.parents, &self.issuers, target, &self.action)?;
        if let [a, b, c] = keys {
            return statement.verify_quorum(&self.wire, [*a, *b, *c], self.id);
        }
        if statement.verify(&self.wire, keys)? != self.id {
            return Err(Error::InvalidProof);
        }
        Ok(())
    }
}
