//! Private annotations. Never part of a directory, proposal or vote.
use super::{Directory, Id, Result, Roster};
use crate::stage;
use lalia_core::{history::channel::channel_name_key, roster::Account};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    path::Path,
};

const FILE: &str = "network.labels";
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::network) struct Labels {
    genesis: Id,
    // Strictly ordered stable IDs. A JSON map would silently lose duplicates.
    entries: Vec<(Id, String)>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Name<'a> {
    LocalLabel(&'a str),
    SelfName(&'a str),
}

impl Name<'_> {
    pub(super) fn show(self, out: &mut impl Write) -> Result<()> {
        // Keep even quoted, right-to-left names on a line apart from codes.
        let (source, name) = match self {
            Self::LocalLabel(name) => ("local label:", name),
            Self::SelfName(name) => ("calls themselves", name),
        };
        writeln!(out, "  {source} {}", serde_json::to_string(name)?)?;
        Ok(())
    }
}

impl Labels {
    fn empty(roster: &Roster) -> Self {
        Self {
            genesis: roster.pin().genesis,
            entries: vec![],
        }
    }

    // A private annotation must never be required to review or sign a
    // decision. Keep members and edits strict so damage cannot go unnoticed
    // or be overwritten by the next edit.
    pub(super) fn for_decision(dir: &Path, roster: &Roster) -> Self {
        Self::load(dir, roster).unwrap_or_else(|error| {
            eprintln!(
                "Warning: could not read {FILE} ({error}). Using signed names and ID codes instead."
            );
            Self::empty(roster)
        })
    }

    pub(in crate::network) fn load(dir: &Path, roster: &Roster) -> Result<Self> {
        let path = dir.join(FILE);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::empty(roster));
            }
            Err(e) => return Err(e.into()),
            Ok(meta) if !meta.is_file() => {
                return Err("expected a regular network.labels file".into());
            }
            Ok(_) => {}
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err("network.labels too large".into());
        }
        let labels: Self = serde_json::from_slice(&bytes).map_err(|_| "invalid network.labels")?;
        if labels.genesis != roster.pin().genesis {
            return Err("network.labels belongs to a different genesis".into());
        }
        let known: BTreeSet<_> = roster
            .revisions()
            .filter_map(|id| roster.stable_account(&id))
            .collect();
        if !labels.entries.is_sorted_by(|a, b| a.0 < b.0)
            || labels
                .entries
                .iter()
                .any(|(id, name)| !known.contains(id) || !Account::valid_name(name))
        {
            return Err("invalid account or label in network.labels".into());
        }
        Ok(labels)
    }

    pub(super) fn update(
        dir: &Path,
        roster: &Roster,
        revision: Id,
        name: Option<&str>,
    ) -> Result<()> {
        let stable = roster
            .stable_account(&revision)
            .ok_or("unknown account revision")?;
        if name.is_some_and(|s| !Account::valid_name(s)) {
            return Err("expected a visible, single-line label of at most 128 UTF-8 bytes".into());
        }
        let mut labels = Self::load(dir, roster)?;
        let index = labels
            .entries
            .binary_search_by_key(&stable, |entry| entry.0);
        match (index, name) {
            (Ok(i), Some(name)) => labels.entries[i].1 = name.into(),
            (Err(i), Some(name)) => labels.entries.insert(i, (stable, name.into())),
            (Ok(i), None) => {
                labels.entries.remove(i);
            }
            (Err(_), None) => return Ok(()),
        }
        let bytes = serde_json::to_vec(&labels)?;
        if bytes.len() > MAX_BYTES {
            return Err("network.labels too large".into());
        }
        let path = dir.join(FILE);
        stage(&path, &bytes)?.persist(&path)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }

    fn local(&self, stable: Id) -> Option<&str> {
        let i = self
            .entries
            .binary_search_by_key(&stable, |entry| entry.0)
            .ok()?;
        Some(&self.entries[i].1)
    }

    // Resolve only certified endpoints, including withdrawn authors. Never
    // pick one revision's claim for a disputed endpoint. A private label
    // still applies if all the revisions certify the same stable account.
    pub(super) fn names<'a>(
        labels: Option<&'a Self>,
        directory: &'a Directory,
    ) -> BTreeMap<Id, (Id, Option<Name<'a>>)> {
        let roster = &directory.roster;
        let mut owners = BTreeMap::new();
        for revision in roster.revisions() {
            let stable = roster.stable_account(&revision);
            for endpoint in roster.historical_endpoints(&revision) {
                let (owner, claim) = owners.entry(endpoint).or_insert((stable, Some(revision)));
                if *owner != stable {
                    *owner = None;
                }
                if *claim != Some(revision) {
                    *claim = None;
                }
            }
        }
        owners
            .into_iter()
            .filter_map(|(endpoint, (stable, revision))| {
                let owner = stable?;
                let name = labels
                    .and_then(|labels| labels.local(owner))
                    .map(Name::LocalLabel)
                    .or_else(|| directory.public_name(&revision?).map(Name::SelfName));
                Some((endpoint, (owner, name)))
            })
            .collect()
    }

    fn identify(labels: Option<&Self>, directory: &Directory, revision: Id) -> Option<String> {
        let id = directory.roster.stable_account(&revision)?;
        let code = hex::encode(&id[..4]);
        Some(
            match labels
                .and_then(|l| l.local(id))
                .or_else(|| directory.public_name(&revision))
            {
                Some(name) => format!("\u{2068}{name}\u{2069} ({code})"),
                None => code,
            },
        )
    }

    pub(in crate::network) fn update_warning(
        labels: Option<&Self>,
        directory: &Directory,
    ) -> Option<String> {
        let roster = &directory.roster;
        let mut conflicts = roster.recovery_conflicts();
        let mut updates = roster.accounts_requiring_update();
        let (revision, count, disputed) = if let Some(first) = conflicts.next() {
            (first, conflicts.count(), true)
        } else if let Some(first) = updates.next() {
            (first, updates.count(), false)
        } else {
            let (founder, record) = roster.ignored_founder_control()?;
            let who = Self::identify(labels, directory, founder)?;
            let code = hex::encode(&record[..6]);
            return Some(format!(
                "Lalia ignored an unrecognized network change signed by {who}. Please report this bug with record ID {code}."
            ));
        };
        let who = Self::identify(labels, directory, revision)?;
        let others = match count {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        Some(if disputed {
            format!(
                "Conflicting recoveries for {who}{others}. Sharing with affected accounts is paused."
            )
        } else {
            format!(
                "Update Lalia to check account changes for {who}{others}. Sharing with affected accounts is paused."
            )
        })
    }

    pub(in crate::network) fn decorate(
        labels: Option<&Self>,
        directory: &Directory,
        snapshot: &mut Value,
    ) {
        let names = Self::names(labels, directory);
        if !names.is_empty() {
            snapshot["network_names"] = Value::Object(
                names
                    .into_iter()
                    .map(|(endpoint, (owner, name))| {
                        let mut hint = match name {
                            Some(name) => serde_json::json!(name),
                            None => serde_json::json!({}),
                        };
                        // Compare only the name actually shown. The Flutter
                        // client can lowercase ASCII without an extra hint.
                        if let Some(Name::LocalLabel(text) | Name::SelfName(text)) = name
                            && !text.is_ascii()
                        {
                            hint["collision_key"] = channel_name_key(text).into();
                        }
                        hint["account"] = hex::encode(owner).into();
                        (hex::encode(endpoint), hint)
                    })
                    .collect(),
            );
        }
        if labels.is_none() {
            snapshot["network_warning"] = "Could not read your private network labels.".into();
        }
    }

    pub(super) fn revision_name<'a>(
        &'a self,
        directory: &'a Directory,
        revision: Id,
    ) -> Result<Option<Name<'a>>> {
        let stable = directory
            .roster
            .stable_account(&revision)
            .ok_or("unknown account revision")?;
        Ok(self
            .local(stable)
            .map(Name::LocalLabel)
            .or_else(|| directory.public_name(&revision).map(Name::SelfName)))
    }

    pub(super) fn show_revision(
        &self,
        out: &mut impl Write,
        directory: &Directory,
        role: &str,
        revision: Id,
    ) -> Result<()> {
        let name = self.revision_name(directory, revision)?;
        writeln!(out, "{role} account revision: {}", hex::encode(revision))?;
        if let Some(name) = name {
            name.show(out)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Directory, governance::show_account};
    use super::*;
    use crate::{existing_identity, network::configure_fixture as configure};
    use lalia_core::{roster::Device, signed::SigningKey};
    use std::ffi::OsString;

    fn command(dir: &Path, args: &[&str]) -> Result<()> {
        configure(dir, &args.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn labels_follow_the_account_across_revisions_but_not_namesakes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        command(dir, &["create", "127.0.0.1:4576"]).unwrap();
        let local = existing_identity(dir).unwrap().public();
        let (mut directory, mut log, inviter) = Directory::open(dir, local).unwrap();
        let invite = |n: u8, name| {
            let endpoint = SigningKey::from_bytes(&[n + 10; 32]);
            let account = Account::certify_named(
                directory.roster.network(),
                &SigningKey::from_bytes(&[n; 32]),
                &[Device {
                    incarnation: [n; 32],
                    endpoint: &endpoint,
                    signing_key: &SigningKey::from_bytes(&[n + 20; 32]),
                }],
                Some(name),
            )
            .unwrap();
            let roster = directory.roster.invite(&inviter, account).unwrap();
            let endpoint = endpoint.verifying_key().to_bytes();
            let revision = roster.historical_account(&endpoint).unwrap();
            (roster, revision, hex::encode(endpoint))
        };
        let (first, a, alice) = invite(1, "Sam");
        let (second, b, bob) = invite(2, "Sam");
        let (renamed, c, _) = invite(1, "Samuel");
        directory.roster = first.merge(second.directory()).unwrap();
        directory.publish(dir, &mut log).unwrap();
        drop(log);

        let show = |id, endpoint: &str, expected: &str| {
            let (directory, _) = Directory::load(dir, local).unwrap();
            let roster = &directory.roster;
            let labels = Labels::load(dir, roster).unwrap();
            let mut out = Vec::new();
            show_account(&mut out, &directory, &labels, "Target", id).unwrap();
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!(
                    "Target account revision: {}\n  {expected}\n  endpoint: {endpoint}\n  author code: {}\n",
                    hex::encode(id),
                    &endpoint[..8]
                )
            );
        };
        let public = fs::read(dir.join("network.json")).unwrap();
        show(a, &alice, "calls themselves \"Sam\"");
        show(b, &bob, "calls themselves \"Sam\"");
        command(dir, &["label", &alice, "Choir"]).unwrap();
        show(a, &alice, "local label: \"Choir\"");
        show(b, &bob, "calls themselves \"Sam\"");
        command(dir, &["label", &bob, "Choir"]).unwrap();
        assert!(command(dir, &["unlabel", "Choir"]).is_err());
        assert_eq!(fs::read(dir.join("network.json")).unwrap(), public);

        let (mut directory, mut log, _) = Directory::open(dir, local).unwrap();
        directory.roster = directory.roster.merge(renamed.directory()).unwrap();
        directory.publish(dir, &mut log).unwrap();
        drop(log);
        assert!(command(dir, &["label", &alice, "ambiguous"]).is_err());
        show(c, &alice, "local label: \"Choir\"");
        let revision = format!("revision:{}", hex::encode(c));
        command(dir, &["label", &revision, "Sam \"S\""]).unwrap();
        show(a, &alice, r#"local label: "Sam \"S\"""#);
        command(dir, &["unlabel", &revision]).unwrap();
        show(a, &alice, "calls themselves \"Sam\"");
        show(c, &alice, "calls themselves \"Samuel\"");
        show(b, &bob, "local label: \"Choir\"");
    }

    #[test]
    fn reject_unsafe_input_and_never_overwrite_unrecognized_data() {
        use serde_json::{Value, json};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        command(dir, &["create", "127.0.0.1:4576"]).unwrap();
        let endpoint = existing_identity(dir).unwrap().public().to_string();
        let file = dir.join(FILE);
        let label = |name: &str| command(dir, &["label", &endpoint, name]);
        let unknown = format!("revision:{}", "00".repeat(32));
        assert!(command(dir, &["label", &unknown, "Sam"]).is_err());
        assert!(command(dir, &["unlabel", &unknown]).is_err());
        for bad in [
            "",
            " ",
            " Sam",
            "a\nTrustee",
            "a\u{1b}[2J",
            "x\u{202e}",
            "\u{2066}x",
            &"é".repeat(65),
        ] {
            assert!(label(bad).is_err());
        }
        assert!(!file.exists());
        label("غرفة").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let genesis = &saved["genesis"];
        let entry = &saved["entries"][0];
        for invalid in [
            json!({"genesis":genesis, "entries":[entry], "future":true}),
            json!({"genesis":vec![0;32], "entries":[entry]}),
            json!({"genesis":genesis, "entries":[entry,entry]}),
            json!({"genesis":genesis, "entries":[[vec![0;32],"Sam"]]}),
            json!({"genesis":genesis, "entries":[[entry[0],"x\u{202e}"]]}),
        ] {
            let bytes = serde_json::to_vec(&invalid).unwrap();
            fs::write(&file, &bytes).unwrap();
            assert!(command(dir, &["members"]).is_err());
            assert!(label("replacement").is_err());
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
        let mut bytes = serde_json::to_vec(&saved).unwrap();
        bytes.resize(MAX_BYTES + 1, b' ');
        fs::write(&file, &bytes).unwrap();
        assert!(command(dir, &["unlabel", &endpoint]).is_err());
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
}
