//! Offline decisions under the same exclusive journal lock as an invitation.
use super::{Directory, EndpointId, History, Id, Labels, Result, Roster, invalid, read, root};
use lalia_core::history::{PostGrant, channel::General};
use lalia_core::roster::{AccountName, Contribution, Decision, Head, Proposal, SkippedRuns};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::{self, Write},
    path::Path,
};

pub(super) const USAGE: &str = "\
usage: lalia-peer DIR network create IP:PORT [--name NAME]
       lalia-peer DIR network request IP:PORT PIN [--name NAME]
       lalia-peer DIR network recovery-code | check-recovery | unlock-history
       lalia-peer DIR network sign-in SERVICE STEP LOCATION
       lalia-peer DIR network use-sqlite
       lalia-peer DIR network prepare-enrollment SERVICE CHALLENGE create IP:PORT [--name NAME]
       lalia-peer DIR network prepare-enrollment SERVICE CHALLENGE request IP:PORT PIN [--name NAME]
       lalia-peer DIR network enrollment-pending | enrollment-state
       lalia-peer DIR network renew-enrollment SERVICE CHALLENGE | finish-enrollment SERVICE RECEIPT
       lalia-peer DIR network prepare-replacement ATTEMPT
       lalia-peer DIR network replacement-plan | replacement-package ATTEMPT
       lalia-peer DIR network approval-package ATTEMPT STATUS
       lalia-peer DIR network install-replacement-status STATUS
       lalia-peer DIR network replacement-view [ATTEMPT]
       lalia-peer DIR network replacement-delta CURSOR [ATTEMPT]
       lalia-peer DIR network replacement-scope | merge-replacement-view FILE
       lalia-peer DIR network replacement-status CHALLENGE
       lalia-peer DIR network replacement-upload CHALLENGE
       lalia-peer DIR network replacement-upload-code CHALLENGE OFFER EXPECTED_TIP
       lalia-peer DIR network replacement-notice STATUS
       lalia-peer DIR network record-replacement-notice STATUS | replacement-alert
       lalia-peer DIR network saved-replacement-status BINDING
       lalia-peer DIR network stop-replacement BINDING | stop-replacement-code BINDING
       lalia-peer DIR network send-stop-replacement-code BINDING
       lalia-peer DIR network replacement-status-code CHALLENGE OFFER EXPECTED_TIP
       lalia-peer DIR network approve-replacement ATTEMPT EVIDENCE
       lalia-peer DIR network install-replacement EVIDENCE
       lalia-peer DIR network cancel-replacement EVIDENCE
       lalia-peer DIR network cancel-replacement-code EVIDENCE OFFER EXPECTED_TIP
       lalia-peer DIR network recovery-accounts
       lalia-peer DIR network recovery-offer ENDPOINT|revision:HEX | recovery-review FILE
       lalia-peer DIR network recover IP:PORT FILE EXPECTED_TIP [SURVIVOR_ENDPOINT ...]
       lalia-peer DIR network saved-recovery-reply | review-recovery-reply FILE
       lalia-peer DIR network accept-recovery FILE
       lalia-peer DIR network invite REQUEST | join INVITATION
       lalia-peer DIR network pair-offer
       lalia-peer DIR network pair-request IP:PORT OFFER | pair-pending
       lalia-peer DIR network pair-reveal REQUEST | pair-code REVEAL
       lalia-peer DIR network pair-approve REQUEST [CODE]
       lalia-peer DIR network pair-join APPROVAL | pair-cancel
       lalia-peer DIR network devices
       lalia-peer DIR network retire-holder EXPECTED_TIP ENDPOINT
       lalia-peer DIR network disable-holder ENDPOINT
           ENDPOINT is the 64-digit lowercase hex filename in DIR/network.holders/
       lalia-peer DIR network authorize-discord EXPECTED_TIP
       lalia-peer DIR network revoke-discord EXPECTED_TIP
       lalia-peer DIR network connection
       lalia-peer DIR network set-connection REVISION direct
       lalia-peer DIR network set-connection REVISION lalia [--no-members|--members]
       lalia-peer DIR network set-connection REVISION automatic|relay-only HTTPS_URL [--no-members|--members]
       lalia-peer DIR network revoke-device ENDPOINT [EXPECTED_TIP]
       lalia-peer DIR network rotate-root
       lalia-peer DIR network enable-files
       lalia-peer DIR network enable-notes
       lalia-peer DIR network enable-calendar
       lalia-peer DIR network enable-reactions
       lalia-peer DIR network enable-replies
       lalia-peer DIR network enable-watch
       lalia-peer DIR network enable-folders
       lalia-peer DIR network enable-channels
       lalia-peer DIR network members
       lalia-peer DIR network archive DESTINATION | restore-archive SOURCE
       lalia-peer DIR network share-archive DESTINATION | read-archive SOURCE
       lalia-peer DIR network label TARGET NAME | unlabel TARGET
       lalia-peer DIR network ACTION TARGET
       lalia-peer DIR network remove TARGET [--preview | --accept-omissions]
       lalia-peer DIR network propose ACTION TARGET TRUSTEE1 TRUSTEE2 TRUSTEE3
       lalia-peer DIR network review PROPOSAL
       lalia-peer DIR network contribute PROPOSAL --approve DIGEST
       lalia-peer DIR network check-contribution PROPOSAL VOTE
       lalia-peer DIR network combine PROPOSAL VOTE1 VOTE2 VOTE3
ACTION is trust, withdraw-trust or remove. Use full endpoint IDs or revision:HEX.
For authorize-discord pipe the private bridge, guild and channels JSON to stdin.
For revoke-discord pipe only the reviewed bridge public key in lowercase hex to stdin.
Generate and write down a fresh recovery code for each new account.
Pipe the saved code to stdin for create, request, finish-enrollment, check-recovery and unlock-history.
For offline enrollment supply an independent service public key in lowercase hex.
For prepare-replacement, approve-replacement and install-replacement, pipe the same fresh code.
For replacement-status-code, replacement-upload-code, cancel-replacement-code,
stop-replacement-code and send-stop-replacement-code, pipe the old code.
For recover, pipe the old and new codes on separate lines. Unlisted devices retire.";

fn code(id: &Id) -> String {
    hex::encode(&id[..4])
}

fn show_endpoint(out: &mut impl Write, endpoint: &Id) -> Result<()> {
    writeln!(out, "  endpoint: {}", hex::encode(endpoint))?;
    writeln!(out, "  author code: {}", code(endpoint))?;
    Ok(())
}

// Resolve endpoints from local certificates, never from a label in a request.
pub(super) fn show_account(
    out: &mut impl Write,
    directory: &Directory,
    labels: &Labels,
    role: &str,
    account: Id,
) -> Result<()> {
    labels.show_revision(out, directory, role, account)?;
    for endpoint in directory.roster.historical_endpoints(&account) {
        show_endpoint(out, &endpoint)?;
    }
    Ok(())
}

pub(super) fn account(roster: &Roster, value: &OsString) -> Result<Id> {
    let value = value.to_str().ok_or("expected endpoint or revision:HEX")?;
    if let Some(revision) = value.strip_prefix("revision:") {
        let mut id = [0; 32];
        hex::decode_to_slice(revision, &mut id)?;
        if roster.historical_endpoints(&id).is_empty() {
            return Err("unknown account revision".into());
        }
        return Ok(id);
    }
    let member: EndpointId = value.parse()?;
    roster.historical_account(member.as_bytes()).ok_or_else(|| {
        "unknown or ambiguous endpoint; check network members and use revision:HEX".into()
    })
}

fn show_chain(out: &mut impl Write, head: &Head) -> Result<()> {
    writeln!(
        out,
        "    Message chain ends at position {}: {}",
        head.sequence,
        code(&head.event)
    )?;
    writeln!(out, "      Full message ID: {}", hex::encode(head.event))?;
    Ok(())
}

fn show_witness(out: &mut impl Write, name: Option<&AccountName>) -> Result<()> {
    match name {
        Some(name) => writeln!(
            out,
            "Public name witnessed: {}",
            serde_json::to_string(name.name())?
        )?,
        None => writeln!(
            out,
            "No signed rename witnessed. Use the signup name or account code."
        )?,
    }
    Ok(())
}

#[derive(Default)]
struct DeviceHistory<'a> {
    tips: Vec<&'a Head>,
    local: BTreeSet<(u64, Id)>,
}

impl DeviceHistory<'_> {
    fn show(mut self, out: &mut impl Write, history: &super::Channel) -> Result<()> {
        let mut positions = BTreeSet::new();
        let mut body_positions = BTreeSet::new();
        let mut bodies = 0usize;
        let total = self.local.len();
        for tip in &self.tips {
            show_chain(out, tip)?;
            // Both removal_heads and check_contribution authenticate the
            // header, so even a tip missing here can point to a local post.
            let mut next = Some((tip.event, tip.sequence));
            if !self.local.contains(&(tip.sequence, tip.event)) {
                let (_, previous) = tip.link().map_err(invalid)?;
                next = previous.zip(tip.sequence.checked_sub(1));
            }
            while let Some((event, sequence)) = next {
                // Stop at a missing or excluded link, or a shared prefix
                // already counted for a different tip on this device.
                if !self.local.remove(&(sequence, event)) {
                    break;
                }
                positions.insert(sequence);
                if history.has_body(&event) {
                    bodies += 1;
                    body_positions.insert(sequence);
                }
                next = history.held_predecessor(&event);
            }
        }
        if let Some(last) = self.tips.last() {
            // Verified lists are sorted. Use the span only to describe
            // missing bodies, never to decide which posts a vote covers.
            let gaps = last.sequence - u64::try_from(body_positions.len())?;
            writeln!(
                out,
                "    Covered local posts: {} (positions: {}; bodies: {bodies})",
                total - self.local.len(),
                positions.len()
            )?;
            writeln!(
                out,
                "    Positions 1–{} with covered local bodies: {}; gaps: {gaps}",
                last.sequence,
                body_positions.len()
            )?;
        } else {
            writeln!(out, "    No message chains included")?;
        }
        if !self.local.is_empty() {
            let outside: BTreeSet<_> = self.local.iter().map(|&(seq, _)| seq).collect();
            writeln!(
                out,
                "    Local posts outside these chains: {} (positions: {})",
                self.local.len(),
                outside.len()
            )?;
        }
        Ok(())
    }
}

fn show_removal(
    out: &mut impl Write,
    directory: &Directory,
    labels: &Labels,
    history: &super::Channel,
    target: Id,
    proposal: &Proposal,
    heads: &[Head],
) -> Result<()> {
    let roster = &directory.roster;
    let observed = roster.proposal_controls(proposal).map_err(invalid)?;
    let mut devices = BTreeMap::<_, BTreeSet<_>>::new();
    let mut summaries = BTreeMap::<_, DeviceHistory>::new();
    for grant in roster.historical_grants() {
        if roster.same_account(&grant.account, &target) {
            summaries.entry(grant.device).or_default();
            devices
                .entry(grant.account)
                .or_default()
                .insert(grant.device);
        }
    }
    for head in heads {
        summaries
            .get_mut(&head.device)
            .ok_or("unknown device")?
            .tips
            .push(head);
    }
    let mut excluded = BTreeMap::<_, usize>::new();
    for (grant, sequence, id) in history.held_positions() {
        let Some(summary) = summaries.get_mut(&grant.device) else {
            continue;
        };
        if !observed.contains(&grant.membership) {
            *excluded.entry((grant.account, grant.device)).or_default() += 1;
        } else {
            summary.local.insert((sequence, id));
        }
    }
    let others = roster
        .revisions()
        .filter(|id| *id != target && roster.same_account(id, &target));
    for revision in std::iter::once(target).chain(others) {
        let role = if revision == target {
            "Target"
        } else {
            "Also removed"
        };
        let Some(ids) = devices.get(&revision) else {
            // An inactive revision can have certificates but no surviving grants.
            show_account(out, directory, labels, role, revision)?;
            continue;
        };
        labels.show_revision(out, directory, role, revision)?;
        for device in ids {
            let endpoint = roster.endpoint(device).ok_or("unknown device")?;
            show_endpoint(out, &endpoint)?;
            writeln!(out, "  Device {}:", code(device))?;
            writeln!(out, "    Full device ID: {}", hex::encode(device))?;
            if let Some(summary) = summaries.remove(device) {
                summary.show(out, history)?;
            } else {
                writeln!(out, "    Shared device; see its message chains above")?;
            }
            if let Some(count) = excluded.get(&(revision, *device)) {
                writeln!(
                    out,
                    "    Local posts excluded by this proposal: {count} (admission outside snapshot)"
                )?;
            }
        }
    }
    writeln!(
        out,
        "Only posts under admissions in this proposal are eligible.\n\
         Message chains from all three votes count. Each covers the listed post\n\
         and the earlier eligible posts its signed links lead back to.\n\
         If all three omit a device, none of its messages remain eligible to sync."
    )?;
    Ok(())
}

impl Directory {
    pub(super) fn revoke(
        &self,
        dir: &Path,
        history: &History,
        authority: super::rekey::Authority<'_>,
        account: Id,
        device: Id,
    ) -> Result<Self> {
        let histories = Histories::open(dir, self, history, &Decision::Remove(account))?;
        let (heads, skipped) = self
            .roster
            .revocation_heads(account, device, &histories.channels())
            .map_err(invalid)?;
        if !skipped.is_empty() {
            warn_omissions(dir, self, &skipped)?;
            return Err("Device revocation not signed: message chains would be omitted.".into());
        }
        Ok(self.with_roster(super::rekey::revoke(
            dir,
            &self.roster,
            authority,
            account,
            device,
            &heads,
        )?))
    }
}

// Read both sets of posts under the profile lock. Failing to open an
// enabled archive must never silently sign a removal with an empty cut.
struct Histories<'a> {
    safe: &'a super::Channel,
    general: Option<General>,
}

impl<'a> Histories<'a> {
    fn open(
        dir: &Path,
        directory: &Directory,
        history: &'a History,
        decision: &Decision,
    ) -> Result<Self> {
        let general = if matches!(decision, Decision::Remove(_))
            && directory.roster.general_conversation().is_some()
        {
            Some(super::super::general::Chat::review(
                dir, directory, history,
            )?)
        } else {
            None
        };
        Ok(Self {
            safe: &history.channel,
            general,
        })
    }

    fn heads(
        &self,
        roster: &Roster,
        decision: &Decision,
        proposal: Option<&Proposal>,
    ) -> Result<(Vec<Head>, SkippedRuns)> {
        let Decision::Remove(target) = decision else {
            return Ok(Default::default());
        };
        Ok(roster
            .removal_heads_with_names(*target, &self.channels(), proposal)
            .map_err(invalid)?)
    }

    fn channels(&self) -> Vec<&super::Channel> {
        let mut channels = vec![self.safe];
        if let Some(chat) = &self.general {
            channels.push(chat.history());
        }
        channels
    }

    fn show(
        &self,
        out: &mut impl Write,
        directory: &Directory,
        labels: &Labels,
        proposal: &Proposal,
        heads: Vec<Head>,
        signed: bool,
    ) -> Result<()> {
        let Decision::Remove(target) = proposal.decision else {
            return Err("expected removal".into());
        };
        let mut safe = Vec::new();
        let mut general = Vec::new();
        for head in heads {
            if head.link().map_err(invalid)?.0 == directory.roster.safe_conversation() {
                safe.push(head);
            } else {
                general.push(head);
            }
        }
        let mut section = |name: &str, channel: &super::Channel, tips: &[Head]| -> Result<()> {
            if signed {
                writeln!(out, "{name} message chains signed by this trustee:")?;
            } else {
                writeln!(out, "Local {name} history now (preview only):")?;
            }
            show_removal(out, directory, labels, channel, target, proposal, tips)
        };
        section("Safe mode", self.safe, &safe)?;
        if let Some(chat) = &self.general {
            section("General", chat.history(), &general)?;
        }
        Ok(())
    }
}

fn omissions(
    out: &mut impl Write,
    directory: &Directory,
    labels: &Labels,
    skipped: &SkippedRuns,
) -> Result<()> {
    if skipped.is_empty() {
        return Ok(());
    }
    let roster = &directory.roster;
    let names = Labels::names(Some(labels), directory);
    for (&(room, device), count) in skipped {
        let conversation = if room == roster.safe_conversation() {
            "Safe mode"
        } else {
            "General"
        };
        let endpoint = roster.endpoint(&device).ok_or("unknown device")?;
        let unit = if *count == 1 { "chain" } else { "chains" };
        writeln!(
            out,
            "{conversation}, author {}, device {}: {count} message {unit} did not fit in this removal proof.",
            code(&endpoint),
            code(&device)
        )?;
        if let Some((_, Some(name))) = names.get(&endpoint) {
            name.show(out)?;
        }
        writeln!(out, "  Full device ID: {}", hex::encode(device))?;
        writeln!(out, "  Full endpoint ID: {}", hex::encode(endpoint))?;
    }
    writeln!(
        out,
        "Messages not covered by any signed chain will disappear from active members’ histories."
    )?;
    Ok(())
}

fn warn_omissions(dir: &Path, directory: &Directory, skipped: &SkippedRuns) -> Result<()> {
    if skipped.is_empty() {
        return Ok(());
    }
    let labels = Labels::for_decision(dir, &directory.roster);
    omissions(&mut io::stderr().lock(), directory, &labels, skipped)
}

pub(super) fn recovery_heads(
    dir: &Path,
    directory: &Directory,
    history: &History,
    account: Id,
) -> Result<Vec<Head>> {
    let decision = Decision::Remove(account);
    let histories = Histories::open(dir, directory, history, &decision)?;
    let (heads, skipped) = directory
        .roster
        .removal_heads(account, &histories.channels(), None)
        .map_err(invalid)?;
    if !skipped.is_empty() {
        warn_omissions(dir, directory, &skipped)?;
        return Err("Recovery offer not signed: message chains would be omitted.".into());
    }
    Ok(heads)
}

fn review(
    directory: &Directory,
    labels: &Labels,
    history: &Histories<'_>,
    proposal: &Proposal,
    digest: Id,
) -> Result<()> {
    let roster = &directory.roster;
    let (heads, skipped) = history.heads(roster, &proposal.decision, Some(proposal))?;
    let mut out = io::stdout().lock();
    let (action, target) = match &proposal.decision {
        Decision::Trust(id) => ("trust (make a trustee)", id),
        Decision::WithdrawTrust(id) => ("withdraw-trust (retain membership)", id),
        Decision::Remove(id) => ("remove (end membership)", id),
    };
    writeln!(out, "Network: {}", hex::encode(proposal.network))?;
    writeln!(out, "Genesis: {}", hex::encode(proposal.genesis))?;
    writeln!(out, "Decision: {action}")?;
    if matches!(proposal.decision, Decision::Remove(_)) {
        show_witness(
            &mut out,
            roster
                .proposal_name(proposal, &directory.names)
                .map_err(invalid)?,
        )?;
        history.show(&mut out, directory, labels, proposal, heads, false)?;
        omissions(&mut out, directory, labels, &skipped)?;
        writeln!(
            out,
            "Each vote uses the message chains selected on that trustee's device when they sign.\n\
             Posts received after review can change those chains."
        )?;
        writeln!(
            out,
            "Each trustee also witnesses the public name they know at signing.\n\
             The digest approves the proposal. The final removal ID binds all three observations."
        )?;
    } else {
        show_account(&mut out, directory, labels, "Target", *target)?;
    }
    for trustee in proposal.trustees {
        show_account(&mut out, directory, labels, "Trustee", trustee)?;
    }
    writeln!(out, "Proposed control set: {}", hex::encode(proposal.tip))?;
    writeln!(out, "Local control set: {}", hex::encode(roster.tip()))?;
    writeln!(out, "Parent controls ({}):", proposal.parents.len())?;
    for id in &proposal.parents {
        writeln!(out, "  {}", hex::encode(id))?;
    }
    writeln!(out, "Statement digest: {}", hex::encode(digest))?;
    out.flush()?;
    Ok(())
}

pub(super) fn run(
    dir: &Path,
    directory: &mut Directory,
    history: &mut History,
    grant: &PostGrant,
    op: &OsString,
    args: &[OsString],
) -> Result<()> {
    // Strict replay may have downgraded a damaged journal to read-only.
    history.log.writer()?;
    let roster = &directory.roster;
    let local = grant.account;
    let decision = |action: &OsString, target| -> Result<Decision> {
        let id = account(roster, target)?;
        match action.to_str() {
            Some("trust") => Ok(Decision::Trust(id)),
            Some("withdraw-trust") => Ok(Decision::WithdrawTrust(id)),
            Some("remove") => Ok(Decision::Remove(id)),
            _ => Err(USAGE.into()),
        }
    };
    let verify = |file: &OsString| -> Result<(Proposal, Id)> {
        let proposal: Proposal = read(Path::new(file))?;
        let digest = roster.review(&proposal).map_err(invalid)?;
        Ok((proposal, digest))
    };
    match (op.to_str(), args) {
        (Some("retire-holder"), [tip, endpoint]) => {
            if grant.membership != roster.pin().genesis
                || *tip != hex::encode(roster.tip()).as_str()
            {
                return Err("Review the current network on the founder device.".into());
            }
            let key = super::holder::endpoint(endpoint)?;
            let founder = root::load(dir, roster, local)?;
            let next = roster.retire_holder(&founder, key).map_err(invalid)?;
            if next.tip() != roster.tip() {
                directory.roster = next;
                directory.publish(dir, history.log.writer()?)?;
            }
            Ok(())
        }
        (Some(op @ ("authorize-discord" | "revoke-discord")), [tip]) => {
            use std::io::Read;
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Scope {
                bridge: String,
                guild: String,
                channels: Vec<String>,
            }
            if grant.membership != roster.pin().genesis
                || *tip != hex::encode(roster.tip()).as_str()
            {
                return Err("Review the current network on the founder device.".into());
            }
            const INVALID: &str = "Invalid Discord bridge scope.";
            let number = |s: &String| {
                s.parse::<u64>()
                    .ok()
                    .filter(|n| *n != 0 && n.to_string() == *s)
                    .ok_or(INVALID)
            };
            let mut input = Vec::new();
            io::stdin()
                .lock()
                .take(128 * 1024 + 1)
                .read_to_end(&mut input)?;
            if input.len() > 128 * 1024 {
                return Err(INVALID.into());
            }
            let bridge_key = |text: &[u8]| {
                let mut key = [0; 32];
                hex::decode_to_slice(text, &mut key).map_err(|_| INVALID)?;
                if text.iter().any(u8::is_ascii_uppercase) {
                    return Err(INVALID);
                }
                Ok(key)
            };
            if op == "revoke-discord" {
                let bridge = bridge_key(input.strip_suffix(b"\n").unwrap_or(&input))?;
                let founder = root::load(dir, roster, local)?;
                let next = roster
                    .revoke_discord(&founder, bridge)
                    .map_err(|_| INVALID)?;
                if next.tip() != roster.tip() {
                    directory.roster = next;
                    directory.publish(dir, history.log.writer()?)?;
                }
                return Ok(());
            }
            let scope: Scope = serde_json::from_slice(&input).map_err(|_| INVALID)?;
            let bridge = bridge_key(scope.bridge.as_bytes())?;
            let channels = scope
                .channels
                .iter()
                .map(number)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let founder = root::load(dir, roster, local)?;
            let grant = roster
                .authorize_discord(&founder, bridge, number(&scope.guild)?, &channels)
                .map_err(|_| INVALID)?;
            println!(
                "{}",
                json!({"genesis":hex::encode(roster.pin().genesis),"authorization":hex::encode(grant)})
            );
            Ok(())
        }
        (Some("devices"), []) => {
            let can_revoke = root::load(dir, roster, local).is_ok();
            let devices: Vec<_> = roster
                .historical_endpoints(&local)
                .into_iter()
                .filter_map(|endpoint| {
                    let active = roster.active(&endpoint).filter(|g| g.account == local)?;
                    // Use the same eligibility check as the actual removal,
                    // which will additionally witness the local histories.
                    let revocable = active.device != grant.device
                        && roster.revocation_heads(local, active.device, &[]).is_ok();
                    Some(json!({
                        "endpoint": hex::encode(endpoint),
                        "device": hex::encode(active.device),
                        "signup": roster.signup_device(&local, &active.device),
                        "revocable": revocable,
                    }))
                })
                .collect();
            println!(
                "{}",
                json!({
                    "local": hex::encode(history.local.as_bytes()),
                    "account_fingerprint": super::restore::account_fingerprint(roster.pin(), local),
                    "tip": hex::encode(roster.tip()),
                    "can_revoke": can_revoke,
                    "devices": devices,
                })
            );
            Ok(())
        }
        (Some("members"), []) => {
            let labels = Labels::load(dir, roster)?;
            let mut out = io::stdout().lock();
            for id in roster.revisions() {
                show_account(&mut out, directory, &labels, "Historical", id)?;
            }
            Ok(())
        }
        (Some(op), []) => {
            let (feature, enable): (_, fn(&Roster, &super::SigningKey) -> _) = match op {
                "enable-files" => ("files", Roster::enable_general_files),
                "enable-notes" => ("shared notes", Roster::enable_general_notes),
                "enable-calendar" => ("the calendar", Roster::enable_general_calendar),
                "enable-reactions" => ("reactions", Roster::enable_general_reactions),
                "enable-replies" => ("replies", Roster::enable_general_replies),
                "enable-watch" => ("watch sessions", Roster::enable_general_watch),
                "enable-folders" => ("shared folders", Roster::enable_general_folders),
                "enable-channels" => ("public channels", Roster::enable_general_channels),
                _ => return Err(USAGE.into()),
            };
            if grant.membership != roster.pin().genesis {
                return Err(
                    format!("Only the network founder can enable {feature} in General.").into(),
                );
            }
            if roster.general_conversation().is_none() {
                return Err("This network has no supported General channel.".into());
            }
            let root = root::load(dir, roster, local)?;
            let next = enable(roster, &root).map_err(invalid)?;
            if next.tip() != roster.tip() {
                directory.roster = next;
                directory.publish(dir, history.log.writer()?)?;
            }
            Ok(())
        }
        (Some("label"), [target, name]) => {
            let name = name.to_str().ok_or("expected a UTF-8 label")?;
            Labels::update(dir, roster, account(roster, target)?, Some(name))
        }
        (Some("unlabel"), [target]) => Labels::update(dir, roster, account(roster, target)?, None),
        (Some("revoke-device"), [target, rest @ ..]) => {
            match rest {
                [] => (),
                [tip] if *tip == hex::encode(roster.tip()).as_str() => (),
                [_] => return Err(crate::network::StaleDeviceReview.into()),
                _ => return Err(USAGE.into()),
            }
            let endpoint: EndpointId = target.to_str().ok_or("expected endpoint")?.parse()?;
            let device = directory
                .local_grant(endpoint)
                .filter(|g| g.account == local)
                .ok_or("expected another active device of this account")?
                .device;
            if roster.signup_device(&local, &device)
                && roster.latest_history_reset(&local).is_none()
            {
                return Err(
                    "To retire the signup device, use account recovery with your code.".into(),
                );
            }
            if endpoint == history.local {
                return Err("You cannot revoke this device from itself.".into());
            }
            let root = root::load(dir, roster, local)?;
            directory
                .revoke(
                    dir,
                    history,
                    super::rekey::Authority::Root(&root),
                    local,
                    device,
                )?
                .publish(dir, history.log.writer()?)
        }
        (Some("remove"), [target, flag]) if flag == "--preview" => {
            let id = account(roster, target)?;
            let decision = Decision::Remove(id);
            let channels = Histories::open(dir, directory, history, &decision)?;
            let (heads, skipped) = channels.heads(roster, &decision, None)?;
            let mut out = io::stdout().lock();
            let labels = Labels::for_decision(dir, roster);
            show_account(&mut out, directory, &labels, "Target", id)?;
            show_witness(&mut out, directory.names.get(roster, &id))?;
            let mut devices = BTreeMap::<_, Vec<_>>::new();
            for head in heads {
                let name = if head.link().map_err(invalid)?.0 == roster.safe_conversation() {
                    "Safe mode"
                } else {
                    "General"
                };
                devices.entry((name, head.device)).or_default().push(head);
            }
            if devices.is_empty() {
                writeln!(out, "No message chains included")?;
            }
            for ((name, device), chains) in devices {
                writeln!(out, "{name}, device {}:", code(&device))?;
                writeln!(out, "  Full device ID: {}", hex::encode(device))?;
                for head in chains {
                    show_chain(&mut out, &head)?;
                }
            }
            omissions(&mut out, directory, &labels, &skipped)?;
            Ok(())
        }
        (Some("trust" | "withdraw-trust" | "remove"), [target, options @ ..]) => {
            let accept_omissions = match options {
                [] => false,
                [flag] if op == "remove" && flag == "--accept-omissions" => true,
                _ => return Err(USAGE.into()),
            };
            let root = root::load(dir, roster, local)?;
            directory.roster = match decision(op, target)? {
                Decision::Trust(id) => roster.trust(&root, id),
                Decision::WithdrawTrust(id) => roster.withdraw_trust(&root, id),
                Decision::Remove(id) => {
                    let decision = Decision::Remove(id);
                    let (heads, skipped) = Histories::open(dir, directory, history, &decision)?
                        .heads(roster, &decision, None)?;
                    warn_omissions(dir, directory, &skipped)?;
                    if !skipped.is_empty() && !accept_omissions {
                        return Err(
                            "Removal not signed. Run again with --preview to see which message chains fit. \
                             Use --accept-omissions to sign without the omitted chains."
                                .into(),
                        );
                    }
                    roster.remove_with_names(&root, id, &heads, &directory.names)
                }
            }
            .map_err(invalid)?;
            directory.publish(dir, history.log.writer()?)
        }
        (Some("propose"), [action, target, a, b, c]) => {
            let trustees = [
                account(roster, a)?,
                account(roster, b)?,
                account(roster, c)?,
            ];
            let proposal = roster
                .propose(trustees, decision(action, target)?)
                .map_err(invalid)?;
            println!("{}", serde_json::to_string(&proposal)?);
            Ok(())
        }
        (Some("review"), [file]) => {
            let (proposal, digest) = verify(file)?;
            let labels = Labels::for_decision(dir, roster);
            let channels = Histories::open(dir, directory, history, &proposal.decision)?;
            review(directory, &labels, &channels, &proposal, digest)
        }
        (Some("contribute"), [file, flag, approved]) if flag == "--approve" => {
            let (proposal, digest) = verify(file)?;
            if !proposal.trustees.contains(&local) {
                return Err("this account is not a proposed trustee".into());
            }
            let mut approval = [0; 32];
            hex::decode_to_slice(
                approved.to_str().ok_or("expected hex digest")?,
                &mut approval,
            )?;
            if approval != digest {
                return Err("The approved digest does not match this proposal.".into());
            }
            let (heads, skipped) = Histories::open(dir, directory, history, &proposal.decision)?
                .heads(roster, &proposal.decision, Some(&proposal))?;
            warn_omissions(dir, directory, &skipped)?;
            history.log.writer()?.checkpoint()?;
            let root = root::load(dir, roster, local)?;
            let vote = roster
                .contribute_with_names(&root, &proposal, approval, heads, &directory.names)
                .map_err(invalid)?;
            if roster
                .check_contribution(&proposal, &vote)
                .map_err(invalid)?
                != local
            {
                return Err("account key does not match this profile".into());
            }
            println!("{}", serde_json::to_string(&vote)?);
            Ok(())
        }
        (Some("check-contribution"), [file, vote]) => {
            let (proposal, digest) = verify(file)?;
            let vote: Contribution = read(Path::new(vote))?;
            let (signer, name) = roster
                .check_contribution_with_name(&proposal, &vote)
                .map_err(invalid)?;
            let labels = Labels::for_decision(dir, roster);
            let mut out = io::stdout().lock();
            show_account(&mut out, directory, &labels, "Verified trustee", signer)?;
            match proposal.decision {
                Decision::Remove(_) => {
                    show_witness(&mut out, name.as_ref())?;
                    let channels = Histories::open(dir, directory, history, &proposal.decision)?;
                    channels.show(&mut out, directory, &labels, &proposal, vote.heads, true)?;
                }
                Decision::Trust(id) | Decision::WithdrawTrust(id) => {
                    show_account(&mut out, directory, &labels, "Target", id)?;
                }
            }
            writeln!(out, "Statement digest: {}", hex::encode(digest))?;
            Ok(())
        }
        (Some("combine"), [file, a, b, c]) => {
            let (proposal, _) = verify(file)?;
            let votes = [
                read(Path::new(a))?,
                read(Path::new(b))?,
                read(Path::new(c))?,
            ];
            directory.roster = roster.combine(&proposal, &votes).map_err(invalid)?;
            directory.publish(dir, history.log.writer()?)
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{Delivery, Journal, now};
    use lalia_core::{
        Ack, Envelope, SAFE_CHAT,
        roster::{Account, Device},
        signed::SigningKey,
    };

    #[test]
    fn enable_folders_adds_the_exact_signed_grant_to_an_older_network() {
        check_upgrade(
            "enable-folders",
            "generalFolders",
            &["list", "fetch", "serve", "stop"],
            Roster::general_folders,
        );
    }

    #[test]
    fn enable_channels_adds_the_exact_signed_grant_to_an_older_network() {
        check_upgrade(
            "enable-channels",
            "generalChannels",
            &["create", "post"],
            Roster::general_channels,
        );
    }

    fn check_upgrade(command: &str, feature: &str, rights: &[&str], enabled: fn(&Roster) -> bool) {
        use super::super::{PROFILE, ROOT, configure_fixture, existing_identity, load_key};
        use lalia_core::signed::{self, Value::*};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        configure_fixture(path, &["create".into(), "127.0.0.1:4576".into()]).unwrap();
        let local = existing_identity(path).unwrap().public();

        // Re-sign the genesis without this grant before the journal first pins it.
        let file = path.join(PROFILE);
        let mut profile: serde_json::Value = read(&file).unwrap();
        let founder = load_key(path, ROOT).unwrap();
        let keys = [founder.verifying_key().to_bytes()];
        let wire: Vec<u8> = serde_json::from_value(profile["directory"]["genesis"].take()).unwrap();
        let genesis = signed::verify(&wire, &keys, &["channel-roles", "network-trust"]).unwrap();
        let mut fields = genesis.fields().unwrap().to_vec();
        let Some(Map(extensions)) = fields.last_mut() else {
            panic!()
        };
        extensions.retain(|(name, _)| name != feature);
        let wire = signed::sign("genesis", &fields, &[&founder]).unwrap();
        profile["pin"]["genesis"] = json!(signed::verify(&wire, &keys, &[]).unwrap().id());
        profile["directory"]["genesis"] = json!(wire);
        std::fs::write(file, serde_json::to_vec(&profile).unwrap()).unwrap();

        let old = Directory::load(path, local).unwrap().0.roster;
        assert!(old.general_files() && !enabled(&old));
        configure_fixture(path, &[command.into()]).unwrap();
        let upgraded = Directory::open(path, local).unwrap().0.roster;
        assert_eq!(upgraded.pin(), old.pin());
        assert!(upgraded.general_files() && enabled(&upgraded));
        assert_eq!(upgraded.controls().len(), 2);

        let proof = upgraded.control(&upgraded.controls()[1]).unwrap();
        let mut proof: serde_json::Value = serde_json::from_slice(&proof).unwrap();
        let wire: Vec<u8> = serde_json::from_value(proof["Change"]["wire"].take()).unwrap();
        let control = signed::verify(&wire, &keys, &[]).unwrap();
        assert_eq!(control.kind(), "netControl");
        let rights = rights.iter().map(|&s| Text(s.into())).collect();
        let grant = Array(vec![Text("#general".into()), Array(rights)]);
        assert_eq!(
            &control.fields().unwrap()[3..9],
            &[
                Bytes(old.general_conversation().unwrap().to_vec()),
                Text("generalFeature".into()),
                Text("add".into()),
                Bool(false),
                Text(feature.into()),
                Bytes(signed::encode(&grant).unwrap()),
            ]
        );
    }

    #[test]
    fn omissions_count_chains_per_conversation_and_identify_the_device() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        super::super::configure_fixture(
            path,
            &[
                "create".into(),
                "127.0.0.1:4576".into(),
                "--name".into(),
                "Sam".into(),
            ],
        )
        .unwrap();
        let local = super::super::existing_identity(path).unwrap().public();
        let (directory, _) = Directory::load(path, local).unwrap();
        let roster = &directory.roster;
        let grant = roster.active(local.as_bytes()).unwrap();
        let device = grant.device;
        let skipped = SkippedRuns::from([
            ((roster.safe_conversation(), device), 1),
            ((roster.general_conversation().unwrap(), device), 7),
        ]);
        let report = || {
            let mut out = Vec::new();
            omissions(
                &mut out,
                &directory,
                &Labels::load(path, roster).unwrap(),
                &skipped,
            )
            .unwrap();
            String::from_utf8(out).unwrap()
        };
        assert_eq!(report().matches("calls themselves \"Sam\"").count(), 2);
        Labels::update(path, roster, grant.account, Some("Choir")).unwrap();
        let report = report();
        let author = &local.to_string()[..8];
        let device = hex::encode(device);
        let code = &device[..8];
        for (room, omitted) in [
            ("Safe mode", "1 message chain"),
            ("General", "7 message chains"),
        ] {
            assert!(report.contains(&format!(
                "{room}, author {author}, device {code}: {omitted} did not fit in this removal proof.\n  local label: \"Choir\"\n  Full device ID: {device}"
            )));
        }
        assert!(!report.contains("Sam"));
    }

    #[test]
    fn a_disputed_endpoint_requires_a_revision_and_the_cut_keeps_both_revisions_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let command = |args: &[&str]| {
            super::super::configure_fixture(
                path,
                &args.iter().map(OsString::from).collect::<Vec<_>>(),
            )
        };
        command(&["create", "127.0.0.1:4576"]).unwrap();
        let local = super::super::existing_identity(path).unwrap().public();
        let (mut directory, log, inviter) = Directory::open(path, local).unwrap();
        let branch = |n| {
            let author = SigningKey::from_bytes(&[n; 32]);
            let endpoint = SigningKey::from_bytes(&[9; 32]);
            let account = Account::certify(
                directory.roster.network(),
                &SigningKey::from_bytes(&[8; 32]),
                &[Device {
                    incarnation: [n; 32],
                    endpoint: &endpoint,
                    signing_key: &author,
                }],
            )
            .unwrap();
            let roster = directory.roster.invite(&inviter, account).unwrap();
            let grant = roster.active(endpoint.verifying_key().as_bytes()).unwrap();
            (roster, grant, author)
        };
        let (first, grant, author) = branch(2);
        let (second, rival, _) = branch(3);
        let endpoint = hex::encode(first.endpoint(&grant.device).unwrap());
        let revision = format!("revision:{}", hex::encode(grant.account));
        let other = format!("revision:{}", hex::encode(rival.account));
        let account = directory.local_grant(local).unwrap().account;
        let founder = root::load(path, &directory.roster, account).unwrap();
        directory.roster = first.trust(&founder, grant.account).unwrap();
        let mut history = History::open(&directory, Journal::live(log), local).unwrap();
        let time = now();
        let message = Envelope {
            id: "one".into(),
            text: "kept".into(),
            ts: Some(time),
            chat: SAFE_CHAT.into(),
            reply: None,
            extensions: Default::default(),
        };
        let wire = history.channel.compose(&grant, &author, &message).unwrap();
        assert!(matches!(
            history.receive(&directory, wire, time, Delivery::Push([4; 32])),
            Ok((Ack::Accepted { .. }, true))
        ));
        let id = history.channel.authored_by(grant.account)[0];
        directory.roster = directory.roster.merge(second.directory()).unwrap();
        directory
            .publish(path, history.log.writer().unwrap())
            .unwrap();
        drop(history);

        assert!(
            command(&["withdraw-trust", &endpoint])
                .unwrap_err()
                .to_string()
                .contains("ambiguous")
        );
        assert!(command(&["remove", &other]).is_err());
        command(&["withdraw-trust", &revision]).unwrap();
        command(&["remove", &other]).unwrap();
        let (directory, log, _) = Directory::open(path, local).unwrap();
        let history = History::open(&directory, Journal::live(log), local).unwrap();
        assert!(
            history
                .channel
                .permits_event(&directory.roster, &grant, &id, 1, false)
        );
        assert!(
            !history
                .channel
                .permits_event(&directory.roster, &grant, &id, 2, false)
        );
        assert!(
            !history
                .channel
                .permits_event(&directory.roster, &rival, &id, 1, false)
        );
        assert_eq!(history.channel.authored_by(grant.account), [id]);
    }
}
