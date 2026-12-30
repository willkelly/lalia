//! Exercise actual App receipts and replication with three throwaway members.
//! Only the host opens profiles. The component sees ordinary pane requests.
use super::*;
use lalia_node::sync::app_reader::{Lists, Operation as Saved, Preview, Root, Selection, dated};
use lalia_node::sync::app_writer::{AppAction, AppValue, Grant};
use lalia_node::sync::profile::{Member, Opening, Reach, Writer};
use lalia_node::sync::{Node, readers::ReaderKind};
use lalia_node::{
    AudienceId, AudienceRecord, CommandOutcome, DeviceId, DeviceKind, DeviceProvenance,
    DeviceRecord, ManualClock, MemberId, MemberRecord, NetworkId, Role, RosterBody, SignedEnvelope,
    SigningKey, X25519Secret, derive_channel_id, os_bytes, sign_device_enrollment, sign_roster,
};
use std::sync::Arc;

mod calendar;
pub(crate) use calendar::test as test_calendar;

struct Trial {
    directory: tempfile::TempDir,
    network: NetworkId,
    service: DeviceId,
    chat: AudienceId,
    roster: SignedEnvelope,
    package: Vec<u8>,
    format: u32,
    cleanup: bool,
    opening: Opening,
    devices: Vec<(SigningKey, [u8; 32])>,
    authors: Vec<lalia_node::ChatAuthorId>,
}

impl Trial {
    fn author(&self, id: lalia_node::ChatAuthorId, viewer: usize) -> (u32, bool) {
        let i = self.authors.iter().position(|&a| a == id).unwrap();
        (u32::try_from(1 + i).unwrap(), i == viewer)
    }

    fn new(package: &package::Package<'_>) -> Result<Self> {
        let request = &package.request;
        ensure!(request.formats.len() == 1, "expected one record format");
        let (&format, kinds) = request.formats.first_key_value().unwrap();
        if request.rights.local_date {
            ensure!(
                format == dated::FORMAT && [0, 1, 2].iter().all(|k| kinds.contains(k)),
                "missing calendar kinds"
            );
        } else {
            ensure!(
                kinds.contains(&0) && kinds.contains(&AppAction::RENAME),
                "the peer exercise needs Start and Rename"
            );
        }
        let network = NetworkId::from_bytes(os_bytes()?);
        let chat = derive_channel_id(network, os_bytes()?);
        let service = SigningKey::from_bytes(&os_bytes()?);
        let mut identities = vec![];
        let mut members = vec![];
        let mut devices = vec![];
        for role in [Role::Founder, Role::Member, Role::Member] {
            let signing = SigningKey::from_bytes(&os_bytes()?);
            let secret = os_bytes()?;
            let enc_key = X25519Secret::from_bytes(secret).public_key();
            let member_id = MemberId::from_bytes(os_bytes()?);
            let device_id = DeviceId::from_bytes(signing.verifying_key().to_bytes());
            let proof = sign_device_enrollment(&signing, network, member_id, enc_key)?;
            identities.push((signing, secret));
            members.push(MemberRecord {
                first: vec![device_id],
                member_id,
                role,
                active: true,
                display_name: None,
            });
            devices.push(DeviceRecord {
                device_id,
                active: true,
                kind: DeviceKind::MemberDevice {
                    member_id,
                    enc_key,
                    provenance: DeviceProvenance::ServiceReadmitted,
                    enrollment_proof: Some(proof),
                },
            });
        }
        let room = AudienceRecord {
            audience_id: chat,
            members: members.iter().map(|m| m.member_id).collect(),
            bridged: Some(false),
            initial_name: Some("Picnic".into()),
            archived: None,
            dm_nonce: None,
            original_members: None,
        };
        let authors = members
            .iter()
            .map(|m| lalia_node::ChatAuthorId::Member(m.member_id))
            .collect();
        let roster = sign_roster(
            &service,
            &RosterBody {
                network_id: network,
                version: 1,
                members,
                devices,
                audiences: vec![room],
            },
        )?;
        Ok(Self {
            directory: tempfile::tempdir()?,
            network,
            chat,
            roster,
            service: DeviceId::from_bytes(service.verifying_key().to_bytes()),
            package: [package.publisher_key.as_slice(), package.name.as_bytes()].concat(),
            format,
            cleanup: request.cleanup,
            opening: if request.rights.local_date {
                Opening::AppWithListsAndDates
            } else {
                Opening::AppWithLists
            },
            devices: identities,
            authors,
        })
    }

    async fn session<T>(
        &self,
        index: usize,
        run: impl AsyncFnOnce(&Arc<Node>) -> Result<T>,
    ) -> Result<T> {
        let (signing, secret) = &self.devices[index];
        let member = Member {
            network: self.network,
            service: self.service,
            signing: signing.clone(),
            encryption: X25519Secret::from_bytes(*secret),
        };
        let path = self.directory.path().join(format!("{index}.sqlite3"));
        // Bind a fresh port only on localhost. Keep both writers isolated
        // until join() introduces the precise endpoints of this run.
        let reach = Reach::Local {
            port: Some(0),
            peers: vec![],
        };
        let node = member
            .open(
                Writer::acquire(&path)?,
                reach,
                Some(self.roster.clone().into()),
                Arc::new(ManualClock::new(1_700_000_000_000)),
                Arc::new(lalia_screen::NoScreen),
                self.opening,
            )
            .await
            .with_context(|| format!("opening peer {index}"))?;
        let result = run(&node).await;
        node.shutdown()
            .await
            .with_context(|| format!("closing peer {index}"))?;
        result.with_context(|| format!("exercising peer {index}"))
    }

    async fn grant(&self, node: &Arc<Node>) -> Result<Arc<Grant>> {
        let mut changes = node.watch_state();
        loop {
            let access = node.watch_access()?;
            if access.extension_ready(self.chat, true)?.is_some() {
                return access.grant_app(self.chat, self.package.clone(), self.format);
            }
            changes
                .changed()
                .await
                .context("waiting for write access")?;
        }
    }

    async fn signed(&self, node: &Node, root: Root, count: usize) -> Result<Vec<Saved>> {
        let mut changes = node.watch_state();
        loop {
            if let Preview::Read { children, .. } = node.app_preview(self.chat, root)? {
                ensure!(children.len() <= count, "extra signed operation");
                if children.len() == count {
                    return Ok(children);
                }
            }
            changes
                .changed()
                .await
                .context("waiting for signed entries")?;
        }
    }

    async fn read(&self, node: &Arc<Node>, root: Root, count: usize) -> Result<Lists> {
        let signed = self.signed(node, root, count).await?;
        let view = node.app_lists(self.chat);
        let revision = view.revision()?;
        let selection = |open| Selection {
            package: self.package.clone(),
            named: true,
            format: self.format,
            open,
            after: None,
        };
        let opened = view
            .select(revision, selection(Some(root)))
            .await
            .with_context(|| format!("opening list with {count} signed changes"))??;
        let picker = view
            .select(revision, selection(None))
            .await
            .with_context(|| format!("reading picker with {count} signed changes"))??;
        ensure!(
            view.revision()? == revision,
            "history changed during selection"
        );
        ensure!(
            children(&opened)?
                .iter()
                .eq(signed.iter().filter(|op| op.item.kind != AppAction::RENAME)),
            "list entries differ from the signed history"
        );
        let title = signed
            .iter()
            .filter(|op| op.item.kind == AppAction::RENAME)
            .max_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
        let expected = if let Some(title) = title {
            let Some((None, AppValue::Text(name))) =
                title.item.body.as_deref().and_then(|b| AppValue::read(b))
            else {
                bail!("invalid signed rename")
            };
            name
        } else {
            "Picnic".to_owned()
        };
        ensure!(
            opened.title.as_ref() == Some(&expected),
            "wrong winning title: expected {expected}"
        );
        ensure!(
            picker.choices.len() == 1
                && picker.choices[0].id == root
                && picker.choices[0].title == opened.title
                && !opened.waiting,
            "picker and pane disagree"
        );
        Ok(opened)
    }
}

async fn join(a: &Node, b: &Node) -> Result<()> {
    for (here, there) in [(a, b), (b, a)] {
        let endpoint = there.endpoint();
        let addr = endpoint
            .bound_sockets()
            .into_iter()
            .find(|a| a.ip().is_loopback())
            .context("no loopback endpoint")?;
        here.add_address(iroh::EndpointAddr::new(endpoint.id()).with_ip_addr(addr))?;
    }
    // The last child can arrive before the first comparison finishes.
    // Wait for both channel views to be ready before pinning a revision.
    for node in [a, b] {
        let mut progress = node.watch_progress()?;
        loop {
            let (_, _, caught, total) = node.channel_progress()?;
            ensure!(total == 1, "expected one shared channel");
            if caught == total {
                break;
            }
            progress
                .changed()
                .await
                .context("comparing the shared channel")?;
        }
    }
    Ok(())
}

async fn save(
    grant: &Arc<Grant>,
    id: &str,
    action: AppAction,
    replay: bool,
) -> Result<Option<Root>> {
    let (outcome, root) = grant
        .click_at(
            grant.reading().context("grant lost")?,
            id.to_owned(),
            action,
        )
        .await?;
    ensure!(
        matches!(outcome, CommandOutcome::Done { replayed, .. } if replayed == replay),
        "unexpected receipt for {id}: {outcome:?}"
    );
    Ok(root)
}

// Preserve signed positions when grouping. A change from a slow clock
// can precede its Add. Only the full signed reference identifies a group.
fn controls(
    trial: &Trial,
    viewer: usize,
    bytes: &[u8],
    pane: &Pane,
    entries: &[Saved],
) -> Result<Drawing> {
    let author = |i: usize| trial.author(entries[i].item.author, viewer);
    let mut history = vec![];
    let mut targets = vec![];
    for entry in entries {
        let (target, value) = AppValue::read(entry.item.body.as_ref().context("missing body")?)
            .context("invalid signed body")?;
        targets.push(target);
        history.push((
            entry.item.kind,
            match value {
                AppValue::Text(text) => Input::Text(text),
                AppValue::Checked(value) => Input::Check(value),
                AppValue::None => Input::Empty,
            },
        ));
    }
    worker(bytes, |guest| {
        let mut visible = Vec::new();
        let mut seen = 0;
        for (original, entry) in entries.iter().enumerate() {
            if targets[original].is_some() {
                continue;
            }
            let mut positions = vec![original];
            positions.extend(
                targets
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &target)| (target == Some(entry.id)).then_some(i)),
            );
            seen += positions.len();
            let group: Vec<_> = positions.iter().map(|&i| history[i].clone()).collect();
            let kept = reduce_as(guest, &group, (0..group.len()).collect(), |i| {
                author(positions[i])
            })?;
            visible.extend(
                kept.into_iter()
                    .filter_map(|(i, draw)| draw.then_some((positions[i], original))),
            );
        }
        ensure!(
            seen == entries.len(),
            "missing original or indirect signed target"
        );
        paint(guest, pane, &history, &visible, author)
    })
}

fn children(lists: &Lists) -> Result<&[Saved]> {
    let Preview::Read {
        children,
        oversized: false,
        overflow: false,
        ..
    } = &lists.selected
    else {
        bail!("cannot read complete test list")
    };
    Ok(children)
}

fn press(control: &Control, root: Root, target: Option<Root>, text: &str) -> AppAction {
    let value = match control.0 {
        2 => AppValue::Checked(!control.4.unwrap()),
        3 => AppValue::Text(text.to_owned()),
        _ => AppValue::None,
    };
    AppAction::Apply {
        root,
        target: target.map(Box::new),
        kind: control.2,
        value,
    }
}

async fn run(trial: &Trial, bytes: &[u8], pane: &Pane) -> Result<()> {
    let draw = |viewer, entries: &[Saved]| controls(trial, viewer, bytes, pane, entries);
    let (root, original) = trial
        .session(0, async |a| {
            let grant = trial.grant(a).await?;
            a.acknowledge_readers(trial.chat, ReaderKind::Lists).await?;
            let root = save(
                &grant,
                "start",
                AppAction::titled("Picnic".into()).unwrap(),
                false,
            )
            .await?
            .context("no Start")?;
            let drawing = draw(0, &[])?;
            let add = drawing
                .controls
                .iter()
                .find(|c| c.3.is_none())
                .context("no enabled original")?;
            let action = press(add, root, None, "milk");
            save(&grant, "add", action.clone(), false).await?;
            save(&grant, "add", action, true).await?;
            let first = trial.read(a, root, 1).await?;
            ensure!(
                first.title.as_deref() == Some("Picnic"),
                "missing initial title"
            );
            trial
                .session(1, async |b| {
                    join(a, b).await?;
                    ensure!(
                        first == trial.read(b, root, 1).await?,
                        "different initial list"
                    );
                    Ok(())
                })
                .await?;
            Ok((root, children(&first)?[0].clone()))
        })
        .await?;

    // Both have the original. Neither can see the other's next click.
    let mut count = 3; // Add and two native title changes.
    for (index, name) in ["Saturday", "Sunday"].into_iter().enumerate() {
        count += trial
            .session(index, async |node| {
                let grant = trial.grant(node).await?;
                let first = trial.read(node, root, 1).await?;
                ensure!(
                    children(&first)? == std::slice::from_ref(&original),
                    "changed while offline"
                );
                let drawing = draw(index, children(&first)?)?;
                let edit = drawing
                    .controls
                    .iter()
                    .find(|c| c.3 == Some(0) && c.0 == 3)
                    .or_else(|| drawing.controls.iter().find(|c| c.3 == Some(0)));
                save(
                    &grant,
                    "rename",
                    AppAction::rename(root, name.into()).unwrap(),
                    false,
                )
                .await?;
                if let Some(edit) = edit {
                    save(
                        &grant,
                        "change",
                        press(edit, root, Some(original.id), name),
                        false,
                    )
                    .await?;
                }
                let another = index == 0 && trial.cleanup;
                if another {
                    let current = trial
                        .read(node, root, 2 + usize::from(edit.is_some()))
                        .await?;
                    let drawing = draw(index, children(&current)?)?;
                    let add = drawing.action(1, None)?.1;
                    save(&grant, "bread", press(add, root, None, "bread"), false).await?;
                }
                Ok(usize::from(edit.is_some()) + usize::from(another))
            })
            .await?;
    }
    let joined = trial
        .session(0, async |a| {
            trial
                .session(1, async |b| {
                    join(a, b).await?;
                    let left = trial.read(a, root, count).await?;
                    let right = trial.read(b, root, count).await?;
                    ensure!(
                        left == right,
                        "offline writers disagree: {left:?} vs {right:?}"
                    );
                    ensure!(
                        matches!(left.title.as_deref(), Some("Saturday" | "Sunday")),
                        "lost both renames"
                    );
                    let drawing = draw(0, children(&left)?)?;
                    ensure!(
                        drawing.bytes == draw(1, children(&right)?)?.bytes,
                        "drawings differ on reunion"
                    );
                    if trial.cleanup {
                        let saved = children(&left)?;
                        let last = saved
                            .iter()
                            .filter(|op| op.item.kind == 4)
                            .max_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event))
                            .context("missing signed Edit")?;
                        let Some((Some(target), AppValue::Text(name))) =
                            last.item.body.as_deref().and_then(|b| AppValue::read(b))
                        else {
                            bail!("invalid signed Edit")
                        };
                        let milk = saved
                            .iter()
                            .position(|entry| entry.id == original.id)
                            .context("lost milk")?;
                        ensure!(
                            target == original.id && drawing.action(2, Some(milk))?.1.1 == name,
                            "list does not show the winning Edit: {name}"
                        );
                        let bread = saved
                            .iter()
                            .position(|entry| entry.item.kind == 1 && entry.id != original.id)
                            .context("lost concurrent Add")?;
                        ensure!(
                            drawing.action(2, Some(bread))?.1.1 == "bread",
                            "renamed the wrong item"
                        );
                        let remove = drawing.action(3, Some(bread))?.1;
                        ensure!(remove.1.contains("bread"), "Remove did not name bread");
                        let grant = trial.grant(b).await?;
                        let action = press(remove, root, Some(saved[bread].id), "");
                        save(&grant, "remove", action.clone(), false).await?;
                        save(&grant, "remove", action, true).await?;
                        count += 1;
                        let after = trial.read(a, root, count).await?;
                        ensure!(
                            after == trial.read(b, root, count).await?,
                            "different histories after removal"
                        );
                        // A tied or backdated Remove can sort before either Add.
                        let entries = children(&after)?;
                        let kept = draw(1, entries)?;
                        let bread = entries
                            .iter()
                            .position(|entry| entry.id == saved[bread].id)
                            .context("lost the signed bread Add")?;
                        let milk = entries
                            .iter()
                            .position(|entry| entry.id == original.id)
                            .context("lost milk after removing bread")?;
                        ensure!(
                            kept.controls
                                .iter()
                                .filter(|control| control.0 == 2)
                                .count()
                                == 1
                                && kept.action(2, Some(milk))?.1.1 == name
                                && !kept.controls.iter().any(|control| control.3 == Some(bread)),
                            "Remove must hide only bread and all of its controls"
                        );
                        return Ok(after);
                    }
                    Ok(left)
                })
                .await
        })
        .await?;
    let expected = draw(0, children(&joined)?)?;
    trial
        .session(0, async |a| {
            let restarted = trial.read(a, root, count).await?;
            ensure!(joined == restarted, "changed on restart");
            ensure!(
                draw(0, children(&restarted)?)?.bytes == expected.bytes,
                "drawing changed on restart"
            );
            trial
                .session(2, async |fresh| {
                    join(a, fresh).await?;
                    let cold = trial.read(fresh, root, count).await?;
                    ensure!(joined == cold, "fresh reader disagrees");
                    ensure!(
                        draw(2, children(&cold)?)?.bytes == expected.bytes,
                        "fresh reader drew a different pane"
                    );
                    Ok(())
                })
                .await
        })
        .await?;
    println!(
        "loopback: two offline writers, {count} signed children, replay, restart and fresh reader"
    );
    Ok(())
}

pub(super) fn test(package: &package::Package<'_>, pane: &Pane) -> Result<()> {
    let trial = Trial::new(package)?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run(&trial, package.component, pane))
}
