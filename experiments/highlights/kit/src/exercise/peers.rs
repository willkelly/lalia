//! Exercise actual App receipts and replication with three throwaway members.
//! Only the host opens profiles. The component sees ordinary pane requests.
use super::*;
use lalia_node::sync::app_reader::{
    Body, Operation as Saved, Preview, Root, Selection as Query, Update, dated,
};
use lalia_node::sync::app_writer::{AppAction, Grant};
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
            opening: if request.rights.local_date {
                Opening::AppWithListsAndDates
            } else {
                Opening::App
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
            match node.app_preview(self.chat, root)? {
                Preview::Read {
                    root,
                    mut children,
                    overflow,
                    oversized,
                } => {
                    ensure!(!overflow && !oversized, "incomplete signed group");
                    ensure!(children.len() <= count, "extra signed operation");
                    if children.len() == count {
                        children.sort_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event));
                        children.insert(0, *root);
                        return Ok(children);
                    }
                }
                Preview::Erased => bail!("unexpected erasure of a signed original"),
                Preview::Pending | Preview::Incomplete => {}
            }
            changes
                .changed()
                .await
                .context("waiting for signed entries")?;
        }
    }

    // Pass the exact signed data through to the guest, including opaque
    // button bytes. Only the outer root determines group membership.
    fn fold_signed(
        &self,
        group: &[Saved],
        viewer: usize,
        guest: &mut Running,
    ) -> Result<Reduction> {
        let mut e = wire::group(self.format, group.len());
        for op in group {
            wire::change(
                &mut e,
                op.item.kind,
                body(op)?.data,
                self.author(op.item.author, viewer),
            );
        }
        let reply = guest.reduce(wire::finish(e)?, deadline())?;
        Ok(wire::reduction(&reply, group.len())?)
    }

    // Compare the complete selection against independently read exact
    // groups. A change can precede its original in the signed stream.
    async fn check_selection(
        &self,
        node: &Arc<Node>,
        selection: Query,
        expected: &[Saved],
    ) -> Result<()> {
        let view = node.app_chunks(self.chat);
        let revision = view.revision()?;
        let mut next = view.records(revision, self.package.clone(), self.format, selection, None);
        let mut entries = Vec::new();
        loop {
            let chunk = next.await.context("reading signed selection")??;
            if chunk.reset {
                entries.clear();
            }
            entries.extend(chunk.changes);
            match chunk.result {
                Err(resume) => next = view.resume(resume),
                Ok(Update::Ready(applied)) => {
                    ensure!(applied.missing() == 0, "missing signed originals");
                    break;
                }
                Ok(_) => bail!("incomplete selection {selection:?}"),
            }
        }
        ensure!(
            view.revision()? == revision,
            "history changed during selection"
        );
        ensure!(
            entries.len() == expected.len() && expected.iter().all(|op| entries.contains(op)),
            "selection {selection:?} differs from signed groups"
        );
        Ok(())
    }

    async fn read(
        &self,
        node: &Arc<Node>,
        pin: Root,
        renames: usize,
        items: &[(Root, usize)],
    ) -> Result<Vec<Saved>> {
        let mut entries = self.signed(node, pin, renames).await?;
        ensure!(
            entries[0].item.kind == 0 && entries[1..].iter().all(|op| op.item.kind == 5),
            "expected Create and its Renames"
        );
        let index = entries.len();
        let mut groups = Vec::new();
        for &(id, count) in items {
            let group = self.signed(node, id, count).await?;
            ensure!(
                group[0].item.kind == 1 && group[0].links == [Some(pin)],
                "Add must be an original linked to the list"
            );
            groups.push(group);
        }
        groups.sort_by_key(|group| {
            let op = &group[0];
            (op.item.stamp_ms, op.id.device, op.id.event)
        });
        entries.extend(groups.into_iter().flatten());
        self.check_selection(node, Query::Kind(0), &entries[..index])
            .await?;
        self.check_selection(node, Query::Linked(pin), &entries)
            .await?;
        Ok(entries)
    }
}

fn body(op: &Saved) -> Result<Body<'_>> {
    op.item
        .body
        .as_deref()
        .and_then(|b| Body::read(b))
        .context("invalid signed body")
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

fn position(entries: &[Saved], id: Root) -> Result<usize> {
    entries
        .iter()
        .position(|op| op.id == id)
        .context("missing signed original")
}

// The list group goes first. Handles name positions before reduction so
// that hiding a group cannot redirect any of the other controls.
fn controls(
    trial: &Trial,
    viewer: usize,
    package: &package::Package<'_>,
    pane: &Pane,
    entries: &[Saved],
) -> Result<(Vec<u8>, Drawing)> {
    worker(package.component, |running| {
        let guest = &mut Guest::new(running, &package.request)?;
        ensure!(
            guest.initial == Selection::Kind(0),
            "expected the list index"
        );
        let mut visible = Vec::new();
        let handle = |id| -> Result<u32> { Ok((position(entries, id)? + 1).try_into()?) };
        let mut index = None;
        for group in entries.chunk_by(|_, next| next.item.root.is_some()) {
            let reduction = trial.fold_signed(group, viewer, guest.running)?;
            let other = (viewer + 1) % trial.authors.len();
            ensure!(
                reduction == trial.fold_signed(group, other, guest.running)?,
                "changing viewer changed the signed group's reduction"
            );
            ensure!(
                package.request.cleanup || reduction.free.is_empty(),
                "free requires a signed cleanup declaration"
            );
            if package.request.cleanup {
                let expected: &[usize] = match group.last().unwrap().item.kind {
                    5 if group.len() == 3 => &[1], // Losing Rename.
                    3 => &[0],                     // Removed Add.
                    _ => &[],
                };
                ensure!(reduction.free == expected, "wrong signed cleanup offers");
            }
            for &(i, show, _) in &reduction.keep {
                if show {
                    let entry = &group[i];
                    visible.push(Record {
                        id: handle(entry.id)?,
                        kind: entry.item.kind,
                        target: entry.item.root.map(handle).transpose()?.unwrap_or(0),
                        data: body(entry)?.data.to_vec(),
                        author: trial.author(entry.item.author, viewer),
                        links: entry
                            .links
                            .iter()
                            .map(|id| id.map(handle).transpose())
                            .collect::<Result<_>>()?,
                    });
                }
            }
            if index.is_none() {
                let winner = u32::try_from(group.len())?;
                ensure!(
                    visible.last().is_some_and(|r| r.id == winner)
                        && visible.len() == group.len().min(2),
                    "expected Create and the winning signed Rename"
                );
                index = Some(paint(guest, pane, Selection::Kind(0), &visible)?.bytes);
            }
        }
        let index = index.context("missing list group")?;
        Ok((index, paint(guest, pane, Selection::Linked(1), &visible)?))
    })
}

fn press(action: &Action, entries: &[Saved], text: &str) -> Result<AppAction> {
    let control = &action.control;
    let payload = match control.0 {
        1 => action.data.clone(),
        2 => data(&Input::Check(!control.4.context("missing checked state")?))?,
        3 => data(&Input::Text(text.into()))?,
        _ => bail!("unknown control role"),
    };
    Ok(AppAction::Record {
        root: control.3.map(|i| entries[i].id),
        kind: control.2,
        data: payload,
        links: action.links.iter().map(|&i| entries[i].id).collect(),
    })
}

async fn run(trial: &Trial, package: &package::Package<'_>, pane: &Pane) -> Result<()> {
    let draw = |viewer, entries: &[Saved]| controls(trial, viewer, package, pane, entries);
    let (pin, milk, initial) = trial
        .session(0, async |a| {
            let grant = trial.grant(a).await?;
            a.acknowledge_readers(trial.chat, ReaderKind::Records)
                .await?;
            trial.check_selection(a, Query::Kind(0), &[]).await?;
            let index = worker(package.component, |running| {
                let mut guest = Guest::new(running, &package.request)?;
                let initial = guest.initial;
                paint(&mut guest, pane, initial, &[])
            })?;
            let create = press(index.action(0, None)?, &[], "Picnic")?;
            let pin = save(&grant, "create", create, false)
                .await?
                .context("no Create")?;
            let empty = trial.read(a, pin, 0, &[]).await?;
            let (_, drawing) = draw(0, &empty)?;
            let action = press(drawing.action(1, None)?, &empty, "milk")?;
            let milk = save(&grant, "add", action.clone(), false)
                .await?
                .context("no Add")?;
            ensure!(
                save(&grant, "add", action, true).await? == Some(milk),
                "Add replay changed the original"
            );
            let first = trial.read(a, pin, 0, &[(milk, 0)]).await?;
            trial
                .session(1, async |b| {
                    join(a, b).await?;
                    ensure!(
                        first == trial.read(b, pin, 0, &[(milk, 0)]).await?,
                        "different initial list"
                    );
                    Ok(())
                })
                .await?;
            Ok((pin, milk, first))
        })
        .await?;

    // Both have the same two originals. Neither sees the other's next click.
    let mut bread = None;
    for (index, name) in ["Saturday", "Sunday"].into_iter().enumerate() {
        trial
            .session(index, async |node| {
                let grant = trial.grant(node).await?;
                let first = trial.read(node, pin, 0, &[(milk, 0)]).await?;
                ensure!(first == initial, "changed while offline");
                let (_, drawing) = draw(index, &first)?;
                let rename = press(drawing.action(5, Some(0))?, &first, name)?;
                save(&grant, "rename", rename, false).await?;
                let renamed = trial.read(node, pin, 1, &[(milk, 0)]).await?;
                let (_, drawing) = draw(index, &renamed)?;
                let edit = drawing.action(4, Some(position(&renamed, milk)?))?;
                save(&grant, "edit", press(edit, &renamed, name)?, false).await?;
                if index == 0 {
                    let current = trial.read(node, pin, 1, &[(milk, 1)]).await?;
                    let (_, drawing) = draw(index, &current)?;
                    let add = press(drawing.action(1, None)?, &current, "bread")?;
                    bread = save(&grant, "bread", add, false).await?;
                }
                Ok(())
            })
            .await?;
    }
    let bread = bread.context("missing concurrent Add")?;
    let items = [(milk, 2), (bread, 0)];
    let removed = [(milk, 2), (bread, 1)];
    let joined = trial
        .session(0, async |a| {
            trial
                .session(1, async |b| {
                    join(a, b).await?;
                    let left = trial.read(a, pin, 2, &items).await?;
                    let right = trial.read(b, pin, 2, &items).await?;
                    ensure!(
                        left == right,
                        "offline writers disagree: {left:?} vs {right:?}"
                    );
                    let (index, drawing) = draw(0, &left)?;
                    let (other, peer) = draw(1, &right)?;
                    ensure!(
                        index == other && drawing.bytes == peer.bytes,
                        "drawings differ on reunion"
                    );
                    let last = left
                        .iter()
                        .rev()
                        .find(|op| op.item.root == Some(milk))
                        .context("missing signed Edit")?;
                    let name: &str = minicbor::decode(body(last)?.data)?;
                    ensure!(
                        last.item.kind == 4
                            && drawing.action(2, Some(position(&left, milk)?))?.control.1 == name,
                        "list does not show the winning Edit: {name}"
                    );
                    let target = Some(position(&right, bread)?);
                    ensure!(
                        peer.action(2, target)?.control.1 == "bread",
                        "renamed the wrong item"
                    );
                    let remove = peer.action(3, target)?;
                    ensure!(
                        remove.control.1.contains("bread"),
                        "Remove did not name bread"
                    );
                    let grant = trial.grant(b).await?;
                    let action = press(remove, &right, "")?;
                    save(&grant, "remove", action.clone(), false).await?;
                    save(&grant, "remove", action, true).await?;
                    let after = trial.read(a, pin, 2, &removed).await?;
                    ensure!(
                        after == trial.read(b, pin, 2, &removed).await?,
                        "different histories after removal"
                    );
                    let (_, kept) = draw(1, &after)?;
                    let gone = Some(position(&after, bread)?);
                    ensure!(
                        kept.actions.iter().filter(|a| a.control.0 == 2).count() == 1
                            && kept.action(2, Some(position(&after, milk)?))?.control.1 == name
                            && !kept.actions.iter().any(|a| a.control.3 == gone),
                        "Remove must hide only bread and all of its controls"
                    );
                    Ok(after)
                })
                .await
        })
        .await?;
    let expected = draw(0, &joined)?;
    trial
        .session(0, async |a| {
            let restarted = trial.read(a, pin, 2, &removed).await?;
            ensure!(joined == restarted, "changed on restart");
            ensure!(
                draw(0, &restarted)? == expected,
                "drawing changed on restart"
            );
            trial
                .session(2, async |fresh| {
                    join(a, fresh).await?;
                    let cold = trial.read(fresh, pin, 2, &removed).await?;
                    ensure!(joined == cold, "fresh reader disagrees");
                    ensure!(
                        draw(2, &cold)? == expected,
                        "fresh reader drew a different pane"
                    );
                    Ok(())
                })
                .await
        })
        .await?;
    println!(
        "loopback: two offline writers, {} signed records, replay, restart and fresh reader",
        joined.len()
    );
    Ok(())
}

pub(super) fn test(package: &package::Package<'_>, pane: &Pane) -> Result<()> {
    let trial = Trial::new(package)?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run(&trial, package, pane))
}
