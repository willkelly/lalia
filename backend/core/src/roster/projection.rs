//! A decision must be authorized by the evidence it actually cites.
//! Additional authentic evidence can then suppress its effects, never
//! invalidate the directory or make its interpretation arrival-dependent.

use super::*;

fn conflicts(keys: impl Iterator<Item = PublicKey>) -> BTreeSet<PublicKey> {
    let mut seen = BTreeSet::new();
    let mut disputed = BTreeSet::new();
    for key in keys {
        if !seen.insert(key) {
            disputed.insert(key);
        }
    }
    disputed
}

// If two independent sibling authorizations reuse an incarnation or
// recipient, suspend both devices.
// Never let a copied X25519 key dispute a different account.
fn sibling_conflicts(member: &Member, disputed: &mut BTreeSet<PublicKey>) {
    let mut incarnations = BTreeMap::new();
    let mut keys = BTreeMap::new();
    for cert in member.devices.values().filter(|d| d.pairings.is_some()) {
        if let Some(other) = incarnations.insert(cert.incarnation, cert.endpoint) {
            disputed.extend([other, cert.endpoint]);
        }
        for key in cert.all_keys() {
            if let Some(other) = keys.insert(key, cert.endpoint) {
                disputed.extend([other, cert.endpoint]);
            }
        }
    }
}

// An admission claims the initial revision. A pairing claims just one
// additional device. Count either claim once even with multiple paths.
type Claim = (Id, Option<Id>);

struct Graph<'a> {
    pin: Pin,
    sign_ins: &'a BTreeMap<Id, (Id, signin::Checked)>,
    // Only signers actually cited by cuts. Check them while projecting
    // the addition's parent, not by recursively reopening old directories.
    removers: BTreeMap<Id, BTreeSet<Id>>,
    admissions: BTreeMap<Id, usize>,
    ancestry: &'a Ancestry,
    members: &'a BTreeMap<Id, Member>,
    owner: BTreeMap<Id, Claim>,
    blocked: BTreeSet<Id>,
    updates: AccountUpdates,
}

type Removals<'a> = BTreeMap<PublicKey, BTreeMap<Id, &'a Change>>;

#[derive(Default)]
struct Cuts<'a> {
    removals: Removals<'a>,
    withdrawals: BTreeMap<Id, Vec<&'a Change>>,
}

impl<'a> Cuts<'a> {
    fn from(
        ordered: &[&'a Change],
        accepted: &BTreeSet<Id>,
        members: &BTreeMap<Id, Member>,
    ) -> Self {
        let mut cuts = Self::default();
        for &change in ordered.iter().filter(|c| accepted.contains(&c.id)) {
            match change.action {
                Action::Remove { account, .. } => {
                    cuts.removals
                        .entry(members[&account].root)
                        .or_default()
                        .insert(change.id, change);
                }
                Action::WithdrawTrust(id) => cuts.withdrawals.entry(id).or_default().push(change),
                _ => {}
            }
        }
        cuts
    }

    // A vetoed removal may regain effect after another branch arrives.
    // A second removal made in the meantime cannot reopen its cut. The
    // first effective removals of a root are mutually concurrent.
    fn first_removals(&self, ancestry: &Ancestry, barriers: &Self) -> Removals<'a> {
        let mut first = Removals::new();
        for (&root, cuts) in &self.removals {
            let prior = barriers.removals.get(&root);
            for (&id, &cut) in cuts {
                if prior.is_some_and(|p| p.keys().any(|prior| ancestry.includes(&id, prior))) {
                    continue;
                }
                first.entry(root).or_default().insert(id, cut);
            }
        }
        first
    }

    // A later grant starts a fresh interval. It can never retroactively
    // authorize a vote that the withdrawal did not witness.
    fn trusted(
        &self,
        ancestry: &Ancestry,
        account: &Id,
        grant: &Change,
        vote: Option<&Change>,
    ) -> bool {
        self.withdrawals.get(account).is_none_or(|cuts| {
            // Check the newest cuts first: they usually rule out old
            // grants without having to walk any prior branches.
            cuts.iter().rev().all(|cut| {
                ancestry.includes(&grant.id, &cut.id)
                    || vote.is_some_and(|v| ancestry.includes(&cut.id, &v.id))
            })
        })
    }
}

#[derive(Default)]
struct Effects<'a> {
    paths: BTreeSet<Id>,
    trust: BTreeMap<Id, Vec<&'a Change>>,
    negative: BTreeSet<Id>,
    removed: Removals<'a>,
    rotations: BTreeMap<Id, rekey::Rotation>,
}

impl Effects<'_> {
    // Reconstruct just this revision as it stood at the signed frontier.
    // In particular, another branch's devices cannot join the audience or
    // invalidate a key that was fresh in the issuer's snapshot.
    fn authorize_device(
        mut self,
        change: &Change,
        target: &Member,
        graph: &mut Graph<'_>,
        mut disputed: BTreeSet<PublicKey>,
    ) -> Result<(), Error> {
        let ancestry = graph.ancestry;
        let mut member = target.clone();
        member.admissions.retain(|id| self.paths.contains(id));
        member.devices.retain(|_, cert| {
            let Some(paths) = &mut cert.pairings else {
                return true;
            };
            paths.retain(|(_, id)| self.paths.contains(id));
            !paths.is_empty()
        });
        member.rotation = self.rotations.remove(&member.id).unwrap_or_default();
        member
            .successors
            .retain(|id, _| *id == change.id || ancestry.includes(&change.id, id));
        member
            .resets
            .retain(|id, _| member.successors.contains_key(id));
        member
            .recovery
            .replacements
            .retain(|id, _| *id == change.id || ancestry.includes(&change.id, id));
        sibling_conflicts(&member, &mut disputed);
        match &change.action {
            Action::SignIn { evidence, .. } => {
                graph.sign_ins[&change.id]
                    .1
                    .authorize(graph.pin, change, &member, ancestry)?;
                if let Some(siblings) = graph.removers.remove(&evidence.grant) {
                    if siblings
                        .iter()
                        .any(|id| !member.active_device(id, &disputed))
                    {
                        return Err(Error::Unauthorized);
                    }
                    graph
                        .admissions
                        .insert(evidence.grant, member.admissions.len());
                }
                Ok(())
            }
            Action::Account { .. } if change.reset().is_some() => {
                member.check_reset(change, ancestry, &disputed)
            }
            Action::Account { .. } if change.replacement().is_some() => {
                member.check_replacement(change, ancestry, &disputed)
            }
            Action::Account { .. } if change.succession().is_some() => {
                member.check_root(change, ancestry)
            }
            Action::Account { .. } => member.check_enrollment(change),
            Action::Revoke {
                rekey,
                heads,
                sign_in,
            } => {
                member.check_rekey(rekey, &disputed)?;
                if let Some((grant, sibling)) = sign_in {
                    // check_rekey requires exactly the active survivors.
                    // A different pairing of this device cannot stand in
                    // for the grant, even if it has the very same keys.
                    if !rekey.wraps.contains_key(sibling)
                        || !member.devices[&rekey.device].paths(&member).any(|(_, id)| {
                            graph
                                .sign_ins
                                .get(&id)
                                .is_some_and(|(_, checked)| checked.grant == *grant)
                        })
                    {
                        return Err(Error::Unauthorized);
                    }
                }
                // Authentication checked the signed path. It must also
                // have survived the cuts in the issuer's snapshot.
                for head in heads {
                    if !member.admissions.contains(&head.admission()?) {
                        return Err(Error::Unauthorized);
                    }
                }
                Ok(())
            }
            Action::DeviceAfter {
                request, admission, ..
            } => {
                if (member.rotation.rekeys.is_empty() && member.successors.is_empty())
                    || !member.admissions.contains(admission)
                {
                    return Err(Error::Unauthorized);
                }
                member.check_device(&request.certificate(), true)
            }
            _ => unreachable!(),
        }
    }

    fn current(&self, member: &Member) -> bool {
        !self.removed.contains_key(&member.root) && !member.admissions.is_disjoint(&self.paths)
    }

    fn authorize(
        &self,
        change: &Change,
        target: &Member,
        members: &BTreeMap<Id, Member>,
        disputed: &BTreeSet<PublicKey>,
    ) -> Result<bool, Error> {
        // Check disputes only in the cited snapshot. Evidence on another
        // branch cannot undo a decision by a then-eligible trustee.
        if change.issuers.len() == 3
            && change
                .issuers
                .iter()
                .any(|i| disputed.contains(&members[i].root) || !self.trust.contains_key(i))
        {
            return Err(Error::Unauthorized);
        }
        if change
            .issuers
            .iter()
            .any(|id| self.rotations.get(id).is_some_and(|r| r.forked))
        {
            return Err(Error::Unauthorized);
        }
        if matches!(change.action, Action::Remove { .. }) {
            // The chosen revision must have been admitted. The withdrawal
            // prerequisite and the resulting removal cover the entire root.
            if !self.current(target) {
                return Err(Error::Unauthorized);
            }
            // An authentic attempt to skip withdrawal stays parked.
            return Ok(!self.trust.keys().any(|id| members[id].root == target.root));
        }
        if !self.current(target)
            || (matches!(change.action, Action::Trust(_))
                && (disputed.contains(&target.root)
                    || self.rotations.get(&target.id).is_some_and(|r| r.forked)))
            || self.trust.contains_key(&target.id)
                != matches!(change.action, Action::WithdrawTrust(_))
        {
            return Err(Error::Unauthorized);
        }
        Ok(true)
    }
}

impl Change {
    // A post-rotation pairing cites the whole frontier for key authority,
    // but delegates through just one admission, like a legacy pairing.
    fn path_parent(&self) -> Id {
        match self.action {
            Action::DeviceAfter { admission, .. } | Action::SignIn { admission, .. } => admission,
            _ => self.parents[0],
        }
    }
}

impl Graph<'_> {
    // Use the unfiltered signed past. A later veto of one branch cannot
    // silently award a reused attempt to the other branch.
    fn reused_attempts(&self, ordered: &[&Change]) -> BTreeSet<Id> {
        let mut attempts = BTreeMap::new();
        let mut disputed = BTreeSet::new();
        if !self.sign_ins.is_empty() {
            for change in ordered {
                if let Action::SignIn { evidence, .. } = &change.action
                    && let Some(prior) =
                        attempts.insert((change.issuers[0], evidence.attempt), evidence.grant)
                    && prior != evidence.grant
                {
                    disputed.extend([prior, evidence.grant]);
                }
            }
        }
        disputed
    }

    fn keys(&self, (account, device): Claim) -> impl Iterator<Item = PublicKey> + '_ {
        let member = &self.members[&account];
        let initial = device.is_none().then_some(member);
        initial
            .into_iter()
            .flat_map(|m| {
                std::iter::once(m.root).chain(
                    m.devices
                        .values()
                        .filter(|d| d.pairings.is_none())
                        .flat_map(Certificate::keys),
                )
            })
            .chain(device.into_iter().flat_map(|id| member.devices[&id].keys()))
    }

    // An invitation cites only its signer's admission or pairing. A rival on another
    // branch is indistinguishable from a later dispute, but if the cited
    // path itself shows the conflict, this signer was never eligible there.
    // Walk the single-parent invitation tree without recursion, counting
    // each revision once per path even if it was invited more than once.
    fn check_invitations(&mut self, ordered: &[&Change], disputed: &BTreeSet<PublicKey>) {
        if disputed.is_empty() {
            return;
        }
        let mut children = BTreeMap::<_, Vec<_>>::new();
        for change in ordered {
            let signer = match change.action {
                Action::Invite { device, .. } => Some(device),
                Action::Device { .. } | Action::DeviceAfter { .. } | Action::SignIn { .. } => None,
                _ => continue,
            };
            children
                .entry(change.path_parent())
                .or_default()
                .push((change.id, signer));
        }
        let mut path = BTreeSet::new();
        let mut claims = BTreeMap::<_, usize>::new();
        let mut stack = vec![(self.pin.genesis, false)];
        while let Some((id, leaving)) = stack.pop() {
            let claim = self.owner[&id];
            let member = &self.members[&claim.0];
            if leaving {
                path.remove(&claim);
                for key in self.keys(claim).filter(|k| disputed.contains(k)) {
                    *claims.get_mut(&key).unwrap() -= 1;
                }
                continue;
            }
            if path.insert(claim) {
                stack.push((id, true));
                for key in self.keys(claim).filter(|k| disputed.contains(k)) {
                    *claims.entry(key).or_default() += 1;
                }
            }
            for &(child, device) in children.get(&id).into_iter().flatten() {
                let keys = device.into_iter().flat_map(|d| member.devices[&d].keys());
                if std::iter::once(member.root)
                    .chain(keys)
                    .any(|k| claims.get(&k).is_some_and(|count| *count > 1))
                {
                    self.blocked.insert(child);
                } else {
                    stack.push((child, false));
                }
            }
        }
    }

    // A freeze limits both the issuer's decisions and new grants to it.
    // Withdrawals and removals *of* that revision remain independent.
    fn effective(&self, change: &Change, snapshot: Option<&Id>) -> bool {
        if !change.current_authority(self.members, snapshot, self.ancestry) {
            return false;
        }
        if self.updates.0.is_empty() || change.reset().is_some() || change.replacement().is_some() {
            return true;
        }
        if let Action::Trust(target) = change.action
            && let Some(freezes) = self.updates.0.get(&target)
            && freezes.iter().any(|id| {
                self.members[&target].freeze_active(id, snapshot, self.ancestry)
                    && !self.ancestry.includes(id, &change.id)
            })
        {
            return false;
        }
        self.updates
            .witnessed(change, snapshot, self.ancestry, self.members)
    }

    fn resolve<'a>(&self, ordered: &[&'a Change]) -> Effects<'a> {
        let rotations = rekey::Rotation::project(ordered, self.ancestry, self.members);
        // A withdrawal can itself depend on a disputed quorum. Start with
        // no proven cuts and all potential cuts. Each pass proves a cut or
        // rules one out until neither bound moves. In a mutual veto cycle
        // grant no disputed power and apply no disputed expulsion.
        let mut certain = BTreeSet::new();
        let mut possible = ordered
            .iter()
            .filter(|c| matches!(c.action, Action::Remove { .. } | Action::WithdrawTrust(_)))
            .map(|c| c.id)
            .collect();
        loop {
            let lower = Cuts::from(ordered, &certain, self.members);
            let upper = Cuts::from(ordered, &possible, self.members);
            // Cuts can both veto and support: a concurrent removal can
            // witness an invitation missed by another. Prove with possible
            // vetoes and certain witnesses; reverse the bounds for maybe.
            // As certainty grows and possibilities shrink, neither pass
            // can reverse a previous proof or exclusion.
            let mut proven = self.evaluate(ordered, &upper, &lower, &rotations);
            let maybe = self.evaluate(ordered, &lower, &upper, &rotations);
            if proven.negative == certain && maybe.negative == possible {
                // Keep disputed admissions and outstanding trust terms:
                // they remain subject to removal and withdrawal.
                proven.removed = lower.first_removals(self.ancestry, &lower);
                proven.rotations = rotations;
                proven.trust.retain(|id, grants| {
                    grants.retain(|grant| upper.trusted(self.ancestry, id, grant, None));
                    !grants.is_empty() && !upper.removals.contains_key(&self.members[id].root)
                });
                return proven;
            }
            certain = proven.negative;
            possible = maybe.negative;
        }
    }

    fn evaluate<'a>(
        &self,
        ordered: &[&'a Change],
        barriers: &Cuts<'_>,
        support: &Cuts<'_>,
        rotations: &BTreeMap<Id, rekey::Rotation>,
    ) -> Effects<'a> {
        let witnesses = support.first_removals(self.ancestry, barriers);
        let mut effects = Effects::default();
        effects.paths.insert(self.pin.genesis);
        for &change in ordered {
            let witnessed = |issuer: &Id| {
                // A potential cut that already witnesses this action
                // cannot defeat it. A trustee may, for example, vote to
                // remove the very member who first invited the trustee.
                barriers
                    .removals
                    .get(&self.members[issuer].root)
                    .is_none_or(|cuts| cuts.keys().all(|id| self.ancestry.includes(id, &change.id)))
            };
            if matches!(
                change.action,
                Action::Invite { .. }
                    | Action::Device { .. }
                    | Action::DeviceAfter { .. }
                    | Action::SignIn { .. }
            ) {
                let issuer = &change.issuers[0];
                if let Action::Invite { device, .. } = change.action
                    && rotations
                        .get(issuer)
                        .is_some_and(|r| !r.permits_invite(&device, &change.id, self.ancestry))
                {
                    continue;
                }
                // Only admission paths get this exception. Every withdrawal
                // and removal still has veto power over concurrent votes.
                if !self.blocked.contains(&change.id)
                    && effects.paths.contains(&change.path_parent())
                    && (witnessed(issuer)
                        || witnesses
                            .get(&self.members[issuer].root)
                            .is_some_and(|cuts| {
                                cuts.keys().any(|id| self.ancestry.includes(id, &change.id))
                            }))
                {
                    effects.paths.insert(change.id);
                }
                continue;
            }
            let Some(target) = change.governed() else {
                continue;
            };
            // A grant needs its admission path. An already authorized
            // exclusion still protects against *other* admission paths,
            // even if its original invitation is itself later disputed.
            if matches!(change.action, Action::Trust(_))
                && !self.members[&target]
                    .admissions
                    .iter()
                    .any(|id| effects.paths.contains(id) && self.ancestry.includes(&change.id, id))
            {
                continue;
            }
            if change.issuers.len() == 3
                && !change.issuers.iter().all(|issuer| {
                    witnessed(issuer)
                        && effects.trust.get(issuer).is_some_and(|grants| {
                            grants.iter().any(|grant| {
                                self.ancestry.includes(&change.id, &grant.id)
                                    && barriers.trusted(self.ancestry, issuer, grant, Some(change))
                            })
                        })
                })
            {
                continue;
            }
            if matches!(change.action, Action::Trust(_)) {
                effects.trust.entry(target).or_default().push(change);
            } else {
                effects.negative.insert(change.id);
            }
        }
        effects
    }
}

// Rank signed tips per conversation across the entire root, before checking
// surviving admissions. Only causally independent first removals compete.
fn select_runs(cuts: BTreeMap<Id, &Change>) -> Result<Removal, Error> {
    // The notice is one real proof, not the merged permission set.
    let mut removal = Removal::new(*cuts.first_key_value().unwrap().0);
    let mut founder_conversations = BTreeSet::new();
    for change in cuts.values() {
        removal.include(change);
        if cuts.len() > 1
            && change.issuers.len() == 1
            && let Action::Remove { heads, .. } = &change.action
        {
            for tip in heads.iter().flatten() {
                founder_conversations.insert(tip.link()?.0);
            }
        }
    }
    if founder_conversations.is_empty() {
        return Ok(removal);
    }
    for change in cuts.into_values() {
        if change.issuers.len() == 3
            && let Action::Remove { heads, .. } = &change.action
        {
            for tip in heads.iter().flatten() {
                if founder_conversations.contains(&tip.link()?.0) {
                    removal.overridden.insert((change.id, tip.event));
                }
            }
        }
    }
    Ok(removal)
}

pub(super) fn project(
    pin: Pin,
    ordered: &[&Change],
    members: &mut BTreeMap<Id, Member>,
    ancestry: &Ancestry,
    mut names: BTreeMap<Id, AccountName>,
    sign_ins: &BTreeMap<Id, (Id, signin::Checked)>,
) -> Result<(BTreeSet<PublicKey>, AccountUpdates), Error> {
    let genesis = pin.genesis;
    let mut owner: BTreeMap<_, _> = members
        .values()
        .flat_map(|member| member.admissions.iter().map(|&id| (id, (member.id, None))))
        .collect();
    let mut removers = BTreeMap::<Id, BTreeSet<Id>>::new();
    for change in ordered {
        if let Action::Device { device, .. }
        | Action::DeviceAfter { device, .. }
        | Action::SignIn { device, .. } = change.action
        {
            owner.insert(change.id, (change.issuers[0], Some(device)));
        }
        if let Action::Revoke {
            sign_in: Some((grant, sibling)),
            ..
        } = change.action
        {
            removers.entry(grant).or_default().insert(sibling);
        }
    }
    let mut graph = Graph {
        pin,
        sign_ins,
        removers,
        admissions: BTreeMap::new(),
        ancestry,
        members,
        owner,
        blocked: BTreeSet::new(),
        updates: AccountUpdates::default(),
    };
    let mut parked = BTreeSet::new();
    let mut disputed = conflicts(members.values().flat_map(Member::keys));
    for member in members.values() {
        sibling_conflicts(member, &mut disputed);
    }
    graph.check_invitations(ordered, &disputed);
    for change in ordered {
        let target = match change.action {
            Action::DeviceAfter { .. }
            | Action::SignIn { .. }
            | Action::Revoke { .. }
            | Action::Account { .. } => change.issuers[0],
            _ => match change.governed() {
                Some(id) => id,
                None => continue,
            },
        };
        // Authentication already checked the exact statement and evidence.
        // A newer writer may understand a freeze we cannot interpret. Keep
        // its signed tip and ancestry, but never use it as authority.
        let witnessed = change.has_name_record();
        let sign_in_authority = matches!(
            change.action,
            Action::SignIn { .. }
                | Action::Revoke {
                    sign_in: Some(_),
                    ..
                }
        );
        if !graph.effective(change, Some(&change.id)) {
            if sign_in_authority {
                return Err(Error::Unauthorized);
            }
            parked.insert(change.id);
            if !witnessed {
                continue;
            }
        }
        // Resolve the entire signed past, including withdrawals and
        // disputes hidden behind other decisions, but no concurrent acts.
        let mut parents: Vec<_> = ancestry.observed(&change.id).map(|i| ordered[i]).collect();
        if let Action::Revoke {
            sign_in: Some((grant, _)),
            ..
        } = change.action
        {
            // All original admission proofs must be in the signed past.
            // A later veto may have disabled some of them.
            let paths: BTreeSet<_> = parents
                .iter()
                .filter_map(|p| match &p.action {
                    Action::SignIn {
                        evidence,
                        admission,
                        ..
                    } if evidence.grant == grant => Some(admission),
                    _ => None,
                })
                .collect();
            if graph.admissions.get(&grant) != Some(&paths.len()) {
                return Err(Error::Unauthorized);
            }
        }
        let at_decision = if disputed.is_empty() && !sign_in_authority {
            BTreeSet::new()
        } else {
            let present: BTreeSet<_> = parents
                .iter()
                .filter_map(|c| graph.owner.get(&c.id))
                .chain([&graph.owner[&genesis]])
                .collect();
            let claims = || present.iter().flat_map(|&&claim| graph.keys(claim));
            // Removal witnesses also require a unique successor key. The
            // usual invitation claims contain only the original root.
            if witnessed || sign_in_authority {
                let successors = parents.iter().filter_map(|c| {
                    members
                        .get(c.issuers.first()?)?
                        .successors
                        .get(&c.id)
                        .copied()
                });
                let prior = || claims().chain(successors.clone());
                if let Action::SignIn { request, .. } = &change.action
                    && prior().any(|k| request.signing_key() == k || request.endpoint() == k)
                {
                    return Err(Error::IdentityConflict);
                }
                let disputed = conflicts(prior());
                let signer = match names.get(&change.id) {
                    Some(name) => name.signer(),
                    None => members[&target].authority(Some(&change.id), ancestry)?,
                };
                // For both sign-in and its narrow cut, `signer` here
                // means the account authority. Only the genesis root has
                // an independent pin. The sibling itself must pass the
                // ordinary device checks in both snapshots.
                let disputed_key = |key: &Id| {
                    (!sign_in_authority || *key != pin.initial_key) && disputed.contains(key)
                };
                if disputed_key(&members[&target].root) || disputed_key(&signer) {
                    return Err(Error::Unauthorized);
                }
                if sign_in_authority {
                    // Include successors when checking the sibling in
                    // either parent. For a name witness, as before, they
                    // only affect the authority check above.
                    disputed
                } else {
                    conflicts(claims())
                }
            } else {
                conflicts(claims())
            }
        };
        let mut parked_grants = BTreeSet::new();
        let conflicts = graph.reused_attempts(&parents);
        parents.retain(|p| {
            let keep = !parked.contains(&p.id)
                && graph.effective(p, Some(&change.id))
                && !matches!(&p.action, Action::SignIn { evidence, .. } if conflicts.contains(&evidence.grant));
            if !keep && let Action::Trust(id) = p.action {
                parked_grants.insert(id);
            }
            keep
        });
        let snapshot = graph.resolve(&parents);
        if witnessed {
            let member = &members[&target];
            if !snapshot.current(member)
                || snapshot.rotations.get(&target).is_some_and(|r| r.forked)
            {
                return Err(Error::Unauthorized);
            }
            if graph.updates.0.get(&target).is_some_and(|ids| {
                ids.iter()
                    .any(|id| member.freeze_active(id, Some(&change.id), ancestry))
            }) {
                // An unknown account operation limits our understanding
                // of the name, not the remover's authority over the target.
                names.remove(&change.id);
            }
            if parked.contains(&change.id) {
                continue;
            }
        }
        // A newer peer may have relied on a grant we parked. Neither a
        // vote nor a withdrawal can use that term, but an independent
        // surviving grant in the same snapshot is sufficient.
        let missing_term = |id: &Id| parked_grants.contains(id) && !snapshot.trust.contains_key(id);
        if change.issuers.len() == 3 && change.issuers.iter().any(missing_term)
            || matches!(change.action, Action::WithdrawTrust(id) if missing_term(&id))
        {
            parked.insert(change.id);
            continue;
        }
        if change.governed().is_none() {
            let member = &members[&target];
            if change.replacement().is_some()
                && !graph
                    .updates
                    .witnessed(change, Some(&change.id), ancestry, members)
            {
                return Err(Error::Unauthorized);
            }
            if !snapshot.current(member)
                || change.reset().is_none()
                    && snapshot.rotations.get(&target).is_some_and(|r| r.forked)
                || graph.owner[&genesis].0 != target && at_decision.contains(&member.root)
            {
                return Err(Error::Unauthorized);
            }
            if matches!(change.action, Action::Account { .. })
                && change.enrollment().is_none()
                && change.succession().is_none()
                && change.reset().is_none()
                && change.replacement().is_none()
            {
                graph.updates.apply(change, ancestry, members);
            } else {
                snapshot.authorize_device(change, member, &mut graph, at_decision)?;
            }
        } else if !snapshot.authorize(change, &members[&target], members, &at_decision)? {
            parked.insert(change.id);
        }
    }
    // Until now every decision needed its own historical view. Only the
    // final projection may drop freezes from displaced root branches.
    graph.updates.0.retain(|account, freezes| {
        freezes.retain(|id| members[account].freeze_active(id, None, ancestry));
        !freezes.is_empty()
    });
    let conflicts = graph.reused_attempts(ordered);
    let eligible: Vec<_> = ordered
        .iter()
        .copied()
        .filter(|c| {
            !parked.contains(&c.id)
                && graph.effective(c, None)
                && !matches!(&c.action, Action::SignIn { evidence, .. } if conflicts.contains(&evidence.grant))
        })
        .collect();
    let mut effects = graph.resolve(&eligible);
    let updates = graph.updates;
    let mut removals = BTreeMap::new();
    for (root, cuts) in effects.removed {
        let name = removal_names::CutName::select(cuts.values().copied(), &names, ancestry);
        let mut removal = select_runs(cuts)?;
        removal.name = name;
        removals.insert(root, Arc::new(removal));
    }
    for member in members.values_mut() {
        member.rotation = effects.rotations.remove(&member.id).unwrap_or_default();
        member.finish_recovery(ancestry);
        member.removal = removals.get(&member.root).cloned();
        // Keep certificates available for local archive verification.
        // The channel checks each admission against its exact signed path.
        member.admissions.retain(|id| effects.paths.contains(id));
        let prune = !member.successors.is_empty() || updates.0.contains_key(&member.id);
        if prune || !sign_ins.is_empty() {
            // A removal can witness posts from a frozen revision. It must
            // not turn an ineffective pairing into an authorized path.
            for cert in member.devices.values_mut() {
                if let Some(paths) = &mut cert.pairings {
                    paths.retain(|(_, id)| {
                        (!prune && !sign_ins.contains_key(id)) || effects.paths.contains(id)
                    });
                }
            }
        }
        member.trust = effects
            .trust
            .get(&member.id)
            .into_iter()
            .flatten()
            .map(|c| c.id)
            .collect();
    }
    super::names::project(&eligible, members, ancestry);
    Ok((disputed, updates))
}
