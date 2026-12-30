//! In some histories the third device is a bridge instead of the second
//! device of person 1. It belongs to nobody, reads and writes one room, and
//! mirrors messages from outside there. The drawn steps stay what they are;
//! only the rooms and devices that a bridge has no part in are replaced.
use super::*;
use restore::Step;

/// The device that joins a history as its third.
pub(super) const THIRD: [u8; 2] = [3, profile::BRIDGE];

pub(super) fn third(d: DeviceId) -> bool {
    THIRD.map(id).contains(&d)
}

/// The private chats that two devices tell each other about. A bridge is in
/// none, and never learns that there is one.
pub(super) fn private(a: DeviceId, b: DeviceId) -> Vec<AudienceId> {
    if [a, b].contains(&id(profile::BRIDGE)) {
        return Vec::new();
    }
    let mut chats = PRIVATE.map(|r| r.a()).to_vec();
    chats.sort();
    chats
}

/// A long history got a bridge.
pub(super) const JOINED: &str = "a bridge joined";
/// What a bridge met in the short histories.
pub(super) const RESTARTED: &str = "a bridge restarted";
pub(super) const CUT: &str = "a bridge lost its Link";
pub(super) const OLDER: &str = "a bridge got an older copy back";
pub(super) const DAMAGED: &str = "a record of a bridge was damaged";

/// What the short histories must reach together.
pub(super) fn required() -> Vec<String> {
    let met = [RESTARTED, CUT, OLDER, DAMAGED, voice::BRIDGE_REFUSED].map(str::to_owned);
    let mut cells = features::from_outside();
    cells.extend(met);
    cells.extend(gone::CELLS.map(str::to_owned));
    cells
}

/// Whether this history gets a bridge. These two blocks need a member as the
/// third device, so their histories keep it.
pub(super) fn draw(changes: &[Change], limits: bool, tc: &hegel::TestCase) -> bool {
    let joins = changes.iter().any(|c| matches!(c, Change::AddPeer(..)));
    let removed = changes
        .iter()
        .any(|c| matches!(c, Change::RemoveWriter(2, _)));
    joins && !limits && !removed && tc.draw(gs::booleans())
}

/// Give the third device only steps that a bridge can do.
pub(super) fn fit(changes: &mut [Change]) {
    for change in changes {
        *change = match *change {
            Change::Post(2, _) | Change::Private(2, _) => Change::Post(2, Bridged),
            Change::Confirm(2, ..) => Change::Work(2),
            Change::Credit(act) => Change::Credit(act.within(Bridged)),
            Change::Overtake(plan) => Change::Overtake(plan.within(Bridged)),
            Change::Closing(plan) => Change::Closing(plan.within(Bridged)),
            Change::Outage(plan) => Change::Outage(plan.with_bridge()),
            Change::Voice(i, act) => {
                let (i, act) = voice::beside_a_bridge((i, act));
                Change::Voice(i, act)
            }
            other @ (Change::WrapCut(..)
            | Change::SkippedTail(_)
            | Change::AddPeer(..)
            | Change::Roster(..)
            | Change::RemoveWriter(..)
            | Change::RestoreWriter(_)
            | Change::AwaitKey(..)
            | Change::Resume(..)
            | Change::RefreshRoster
            | Change::DamageWrap(..)
            | Change::RepairWrap(..)
            | Change::Private(..)
            | Change::Text(..)
            | Change::Confirm(..)
            | Change::Post(..)
            | Change::Clock(..)
            | Change::Interrupt(..)
            | Change::Link
            | Change::Restart(_)
            | Change::Work(_)
            | Change::Drain
            | Change::Fail(_)
            | Change::Full(_)
            | Change::Idle
            | Change::Restore(_)
            | Change::Only(_)
            | Change::Tie(_)
            | Change::Later(_)
            | Change::Click(_)
            | Change::File(..)
            | Change::Play(..)
            | Change::TakeFiles(..)
            | Change::FileFault(..)
            | Change::UnreadFile(_)
            | Change::FileLimit(..)
            | Change::FreeRoom(..)
            | Change::OwnFile(..)
            | Change::LoseFiles(_)) => other,
        };
    }
}

pub(super) fn fit_quiet(changes: &mut [quiet::Change]) {
    for change in changes {
        *change = match *change {
            quiet::Change::Inclusion(i, _, late) => quiet::Change::Inclusion(i, Bridged, late),
            quiet::Change::Damage(2, _, part, pick) => {
                quiet::Change::Damage(2, Bridged, part, pick)
            }
            quiet::Change::Shown(2, _, pick, fails) => {
                quiet::Change::Shown(2, Bridged, pick, fails)
            }
            quiet::Change::Outdated(2, _, by) => quiet::Change::Outdated(2, Bridged, by),
            quiet::Change::Leave(2) => quiet::Change::Leave(1),
            other @ (quiet::Change::Damage(..)
            | quiet::Change::Shown(..)
            | quiet::Change::Faulty(..)
            | quiet::Change::Outdated(..)
            | quiet::Change::Leave(_)) => other,
        };
    }
}

/// The batches of the histories below, after those of the main history.
pub(super) const BATCHES: std::ops::Range<u64> = 15..19;

/// A short history that has a bridge for certain. Everybody writes messages in
/// its room: it brings old and new ones in any order, some in pages, edits and
/// deletes them, and members write meanwhile. Stores are damaged and go back to older copies.
/// One that goes back to an empty copy reads all of it as a newcomer does.
pub(super) fn on_purpose(tc: &hegel::TestCase, t: &mut Trace, totals: &mut Seen) {
    let up_to = |max| tc.draw(gs::integers::<usize>().max_value(max));
    let coin = || tc.draw(gs::booleans());
    let side = || usize::from(coin());
    let mut changes = Vec::new();
    let newcomer = coin();
    if newcomer {
        changes.push(Change::Restore(Step::Copy(1)));
    }
    // Something of the members to answer.
    changes.extend((0..1 + up_to(2)).map(|_| Change::Post(side(), Bridged)));
    let now = 3_000_000 + i64::try_from(up_to(1_200_000)).unwrap();
    changes.push(Change::AddPeer(side(), now));
    let from = changes.len();
    for _ in 0..10 + up_to(6) {
        changes.push(match up_to(11) {
            0..=4 => Change::Post(2, Bridged),
            5 | 6 => Change::Post(side(), Bridged),
            7 => Change::Link,
            8 => Change::Restart(up_to(2)),
            9 => Change::Work(up_to(2)),
            10 => Change::Restore(Step::Page(2, Bridged, up_to(63))),
            _ => {
                let position = up_to(lalia_proto::link::MAX_SENT_FRAME_BYTES);
                Change::Interrupt(side(), Bridged, position)
            }
        });
    }
    if newcomer {
        let at = from + up_to(changes.len() - from);
        changes.insert(at, Change::Restore(Step::PutBack(1)));
    }
    let writers = 0..=2;
    restore::draw(&mut changes, from, 3, writers, Change::Restore, tc);
    changes.push(Change::Restore(Step::Repeat(2, up_to(9))));
    // One of these is removed later. By then all must hold an entry of each.
    changes.extend([0, 1].map(|i| Change::Post(i, Bridged)));
    for change in &mut changes {
        if let Change::Restore(Step::Post(_, r) | Step::Edit(_, r) | Step::InPage(_, r, _)) = change
        {
            *r = Bridged;
        }
    }
    let mut after = quiet::draw(3, tc);
    fit_quiet(&mut after);
    for change in &mut after {
        use quiet::Part;
        if let quiet::Change::Damage(_, r, Part::Entry | Part::Wrap | Part::Sequence, _)
        | quiet::Change::Shown(_, r, _, _) = change
        {
            *r = Bridged;
        }
    }
    let part = [quiet::Part::Entry, quiet::Part::Wrap][side()];
    let damage = quiet::Change::Damage(2, Bridged, part, up_to(999));
    after.insert(up_to(after.len()), damage);
    // It tries before or after a member, who is alone there all the same.
    let mut call = vec![(side(), voice::Act::Join((Bridged, None)))];
    let at = side();
    call.insert(at, (2, voice::Act::Join((Bridged, None))));
    let (first, early, plan) = (side(), coin(), live::draw(tc));
    let gone = gone::draw(tc);
    eprintln!("peer-bridge first={first} early={early} {changes:?} {after:?}");
    eprintln!("peer-live {plan:?}");
    let dir = tempfile::tempdir().unwrap();
    worker::run(async {
        let mut history = History::new(dir.path(), [3_600_000; 2], early).await;
        history.bridge = true;
        history.after = after;
        history.call = call;
        history.gone = gone;
        history.features.only = Some(lalia_proto::sync_gate::FeatureLabel::Chat);
        history.features.draw(tc);
        history.run(&changes, &plan, first, t, totals).await;
        totals.add(&history.features.seen);
    });
}

impl History {
    pub(super) fn index(&self, seed: u8) -> usize {
        self.peers.iter().position(|p| p.seed == seed).unwrap()
    }
    /// Count what happens to this device if it is a bridge.
    pub(super) fn count_bridge(&self, i: usize, cell: &str, totals: &mut Seen) {
        let bridge = self.peers.get(i).is_some_and(|p| p.seed == profile::BRIDGE);
        totals.many(cell, usize::from(bridge));
    }
    /// This device, or the hub if it is a bridge.
    pub(super) fn member(&self, i: usize) -> usize {
        if self.peers[i].seed == profile::BRIDGE {
            0
        } else {
            i
        }
    }
}

/// A bridge has no private chats. So it has none to learn again either after a
/// member had to go on without its store (HEGEL_SEED=145, LALIA_BATCH=2). Its
/// new Link does no work for it, so a damaged wrap stays unnoticed until then
/// (HEGEL_SEED=1093, LALIA_BATCH=17).
#[test]
fn a_store_given_up_beside_a_bridge() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            h.bridge = true;
            h.connect().await;
            h.add_peer(0, 3_600_000).await;
            h.post(0, Bridged, &mut totals).await;
            h.drain(0).await;
            let lose = Step::Lose(1, broken::Damage::Book);
            h.restore(lose, &mut t, &mut totals).await;
            assert_eq!(totals.of(restore::LOST), 1);
            h.drain(0).await;
            let wrap = quiet::Part::Wrap;
            let damaged = h.damage(2, Bridged, wrap, 0, &mut t, &mut totals).await;
            assert!(damaged.is_some());
            h.disconnect(&mut t).await;
            for p in &h.peers {
                live::close(p).await;
            }
        });
    });
    private_chats_come_back_beside_a_bridge();
}

/// The drawn history races the two links after the hub loses its store.
/// Force the bridge to be linked before the member returns the private
/// chats, before the first wire check (HEGEL_SEED=1093, LALIA_BATCH=17).
fn private_chats_come_back_beside_a_bridge() {
    evidence::fixed(|| {
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
            let (mut t, mut totals) = (Trace::default(), Seen::default());
            h.bridge = true;
            h.connect().await;
            h.add_peer(0, 3_600_000).await;
            h.drain(0).await;
            h.disconnect(&mut t).await;
            let lose = Step::Lose(0, broken::Damage::Book);
            h.restore(lose, &mut t, &mut totals).await;
            assert_eq!(totals.of(restore::LOST), 1);
            for leaf in [2, 1] {
                h.only(leaf).await;
                h.settle_edges(&[leaf], &[]).await;
            }
            for room in PRIVATE {
                h.peers[0]
                    .wiring
                    .check_first_trigger(id(profile::BRIDGE), room.a());
            }
            wire::check(&h, &mut t);
            h.disconnect(&mut t).await;
            for p in std::mem::take(&mut h.peers) {
                live::close(&p).await;
                h.retired.push(p.let_go());
            }
            wire::check_ended(&h, &mut t);
        });
    });
}

/// Remove the file or show it twice, each copy with its own number outside.
fn edit_copies(
    mut post: features::Fact<features::Payload>,
    id: MessageRef,
    twice: bool,
) -> features::Fact<features::Payload> {
    use lalia_proto::chat::ChatPayload;
    use lalia_proto::wire::{decode, encode};
    let ChatPayload::Post {
        origin: Some(origin),
        posted_time_ms,
        ..
    } = decode(&post.value).unwrap()
    else {
        panic!("expected a mirrored post");
    };
    let mut change = origin.now;
    let files = change.fixed.insert(origin.fixed).files.as_mut().unwrap();
    let copies = change.copies.as_mut().unwrap();
    if twice {
        files.push(lalia_proto::origin::File {
            id: 2,
            ..files[0].clone()
        });
        copies.push(lalia_proto::origin::FileCopy {
            id: 2,
            ..copies[0].clone()
        });
    } else {
        files.clear();
        copies.clear();
    }
    post.value = encode(&ChatPayload::Edit {
        mentioned_member_ids: None,
        target: post.id.1,
        text: if twice { "twice" } else { "none" }.into(),
        posted_time_ms,
        link_preview: None,
        origin: Some(Box::new(change)),
    })
    .unwrap();
    post.id.1 = id;
    post
}

/// One file replaces another in a mirror.
pub(super) fn replace_file(
    mut post: features::Fact<features::Payload>,
    id: MessageRef,
    name: &str,
) -> features::Fact<features::Payload> {
    use lalia_proto::chat::ChatPayload;
    use lalia_proto::wire::{decode, encode};
    let ChatPayload::Post {
        origin: Some(origin),
        posted_time_ms,
        ..
    } = decode(&post.value).unwrap()
    else {
        unreachable!()
    };
    let mut change = origin.now;
    let file = &mut change.fixed.insert(origin.fixed).files.as_mut().unwrap()[0];
    let copy = &mut change.copies.as_mut().unwrap()[0];
    let attachment = features::attachment(name);
    if file.name != name {
        file.id += 1;
    }
    file.name = name.into();
    file.size = attachment.size;
    copy.id = file.id;
    copy.size = file.size;
    copy.hash = attachment.blob_hash;
    post.value = encode(&ChatPayload::Edit {
        mentioned_member_ids: None,
        target: post.id.1,
        text: name.into(),
        posted_time_ms,
        link_preview: None,
        origin: Some(Box::new(change)),
    })
    .unwrap();
    post.id.1 = id;
    post
}

#[test]
fn the_bridge_offers_the_returned_original() {
    evidence::fixed(|| worker::run(returned(CopyOfFile::InPlace)));
}

#[test]
fn the_bridge_fetches_the_returned_file() {
    evidence::fixed(|| worker::run(returned(CopyOfFile::Member)));
}

#[test]
fn the_returned_file_outlives_the_last_draft() {
    evidence::fixed(|| worker::run(returned(CopyOfFile::Draft)));
}

#[derive(Clone, Copy, PartialEq)]
enum CopyOfFile {
    InPlace,
    Member,
    Draft,
}

/// HEGEL_SEED=322903388049 LALIA_BATCH=18. The bridge restores its
/// table and sends two edits again, in reverse order. When the original
/// last edit wins back, its file must come back with it.
async fn returned(copy: CopyOfFile) {
    use CopyOfFile::{Draft, InPlace, Member};
    use lalia_core::{Bytes, PathState};
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
    let (mut t, mut totals) = (Trace::default(), Seen::default());
    h.bridge = true;
    // The bridge (device 8) leaves these files in place without drafts.
    h.features.keeps = Pick(if copy == InPlace { 1 | 1 << 8 } else { 0 });
    h.connect().await;
    h.add_peer(0, 3_600_000).await;
    let event = h.next_event();
    let id = (Bridged.a(), h.peers[2].message(event));
    let post = features::with_file(features::post(id, "A".into()), "long.bin");
    let ask = Ask::Again(&post, false);
    let send = h.send(2, Bridged, Some(event), ask, &mut totals);
    let (_, sent, _) = send.await.unwrap();
    let key = files::key(sent.fact.item.as_ref().unwrap(), 0);
    let a = &sent.files[0];
    let only = [(a.blob_hash, a.size)];
    let row = |p: &Peer| {
        let mut rows = p.node.file_table().unwrap().into_iter();
        rows.find(|r| r.key == key)
    };
    h.drain(0).await;
    h.disconnect(&mut t).await;
    h.restore(Step::Copy(2), &mut t, &mut totals).await;
    h.connect().await;
    for (now, name) in [(3_600_100, "note.txt"), (3_600_300, "long.bin")] {
        h.peers[2].set_clock(now);
        let event = h.next_event();
        let edit = replace_file(sent.fact.clone(), h.peers[2].message(event), name);
        let ask = Ask::Again(&edit, false);
        let send = h.send(2, Bridged, Some(event), ask, &mut totals);
        send.await.unwrap();
        assert_eq!(row(&h.peers[2]).unwrap().file.name, name);
        h.drain(0).await;
    }
    if copy == Member {
        h.want_file(0, key.clone(), None).await;
        h.files_done().await;
        assert_eq!(h.peers[0].node.files_in_store().await.unwrap(), only);
    }
    h.disconnect(&mut t).await;
    h.files_rest().await;
    h.restore(Step::PutBack(2), &mut t, &mut totals).await;
    // Pick 5 chooses the second of the two forgotten edits, then the
    // only one left. The new B beats the old B, but not the original A.
    for (now, name) in [(3_600_150, "long.bin"), (3_600_200, "note.txt")] {
        h.peers[2].set_clock(now);
        h.restore(Step::Resend(2, true, 5), &mut t, &mut totals)
            .await;
        let r = row(&h.peers[2]).unwrap();
        assert_eq!(r.file.name, name);
        assert_eq!(r.bytes, Bytes::Here);
        assert_eq!(r.file.hash == a.blob_hash, name == a.name);
    }
    let n = &h.peers[2].node;
    if copy != InPlace {
        // While B is shown the bridge can give A up. Let that deletion
        // finish before adding the same bytes again as a draft.
        let kept = n.stored_files().await.unwrap().unwrap();
        assert!(!kept.contains(&a.blob_hash));
    }
    let draft = if copy == Draft {
        let path = dir.path().join(&a.name);
        std::fs::write(&path, features::content(&a.name)).unwrap();
        let number = n.next_draft_file().await.unwrap();
        let add = n.add_draft_file(number, key.chat, key.feature, path.clone(), false);
        assert_eq!(add.await.unwrap().unwrap().0.hash, a.blob_hash);
        std::fs::remove_file(path).unwrap();
        Some(number)
    } else {
        None
    };
    if copy == Member {
        // Leave no room for a new copy until the test has seen the wish for it.
        n.set_free_room(Some(0)).await.unwrap();
    }
    h.connect().await;
    h.settle_edges(&[1, 2], &[]).await;
    for p in &h.peers {
        assert_eq!(p.node.posted_name(&key).await.unwrap().unwrap(), a.name);
        if copy != Member && p.seed != profile::BRIDGE {
            assert!(p.node.files_in_store().await.unwrap().is_empty());
        }
    }
    let n = &h.peers[2].node;
    if let Some(number) = draft {
        assert!(n.files_in_store().await.unwrap().contains(&only[0]));
        n.remove_draft_file(number).await.unwrap();
        let kept = n.stored_files().await.unwrap().unwrap();
        assert!(kept.contains(&a.blob_hash), "lost the only copy");
    }
    if copy == Member {
        let back = row(&h.peers[2]).expect("the bridge wants A again");
        assert_eq!((back.file.hash, back.bytes), (a.blob_hash, Bytes::Wanted));
        n.set_free_room(None).await.unwrap();
    }
    for restart in [false, true] {
        if restart {
            h.disconnect(&mut t).await;
            h.restart_as(2, h.peers[2].core.clone(), &mut t).await;
            h.connect().await;
            h.settle_edges(&[1, 2], &[]).await;
        }
        h.files_done().await;
        let back = row(&h.peers[2]).expect("the bridge offers A");
        assert_eq!((back.file.hash, back.bytes), (a.blob_hash, Bytes::Here));
        assert_eq!(back.stored, copy != InPlace);
        if copy == InPlace {
            assert_eq!(back.lies, Some(PathState::There));
        } else {
            assert_eq!(h.peers[2].node.files_in_store().await.unwrap(), only);
        }
        h.take_files(0, 2).await;
    }
    h.disconnect(&mut t).await;
    for p in &h.peers {
        live::close(p).await;
    }
}

/// HEGEL_SEED=1095044101487, LALIA_BATCH=17. After a complete loss the
/// bridge must fetch its own file again, for both parts, without a click.
#[test]
fn a_bridge_gets_its_edited_files_back() {
    evidence::fixed(|| {
        worker::run(async {
            for how in [Together, Apart, Cancelled, Removed] {
                refill(how).await;
            }
        });
    });
}

#[derive(Debug, PartialEq)]
enum Return {
    Together,
    Apart,
    Cancelled,
    Removed,
}
use Return::*;

async fn refill(how: Return) {
    use lalia_core::Bytes;

    eprintln!("bridge refill: {how:?}");
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::new(dir.path(), [3_600_000; 2], false).await;
    let (mut t, mut totals) = (Trace::default(), Seen::default());
    h.bridge = true;
    h.connect().await;
    h.add_peer(0, 3_600_000).await;
    let bridge = h.peers[2].node.device_id();
    let event = h.next_event();
    let id = (Bridged.a(), h.peers[2].message(event));
    let post = features::with_file(features::post(id, "once".into()), "list.bin");
    let ask = Ask::Again(&post, false);
    let send = h.send(2, Bridged, Some(event), ask, &mut totals);
    let (first, written, _) = send.await.unwrap();
    let item = written.fact.item.clone().unwrap();
    let file = &written.files[0];
    h.drain(0).await;
    // HEGEL_SEED=458688435207 LALIA_BATCH=17. The first place has the
    // original bytes again, but the previous edit had no file there.
    if how == Removed {
        let event = h.next_event();
        let edit = edit_copies(written.fact.clone(), h.peers[2].message(event), false);
        let ask = Ask::Again(&edit, false);
        h.send(2, Bridged, Some(event), ask, &mut totals)
            .await
            .unwrap();
        h.drain(0).await;
        assert!(h.peers[2].node.file_table().unwrap().is_empty());
    }
    let event = h.next_event();
    let edit = edit_copies(written.fact, h.peers[2].message(event), true);
    let ask = Ask::Again(&edit, false);
    let send = h.send(2, Bridged, Some(event), ask, &mut totals);
    let (second, _, _) = send.await.unwrap();
    h.drain(0).await;
    assert_eq!(h.peers[2].node.file_table().unwrap().len(), 2);
    h.want_file(0, files::key(&item, 0), None).await;
    h.files_done().await;
    assert_eq!(h.peers[0].node.file_table().unwrap()[0].bytes, Bytes::Here);
    h.disconnect(&mut t).await;

    let lose = Step::Lose(2, broken::Damage::Book);
    h.restore(lose, &mut t, &mut totals).await;
    assert_eq!(totals.of(restore::LOST), 1);
    h.lose_files(2);
    h.restart_as(2, h.peers[2].core.clone(), &mut t).await;
    assert_eq!(h.features.seen.of(files::LOST), 1);
    let node = &h.peers[2].node;
    assert_eq!(node.device_id(), bridge);
    assert!(node.file_table().unwrap().is_empty());
    assert!(node.files_in_store().await.unwrap().is_empty());
    for hash in [first, second] {
        assert!(!h.held(2, Bridged, hash));
    }
    let received = |h: &History, hash| {
        let row = h.peers[2].node.record(Bridged.a(), hash).unwrap().unwrap();
        assert_eq!(row.signer, bridge);
        assert_eq!(row.status, Status::Admitted);
        assert_eq!(row.origin.unwrap().peer, h.peers[0].node.device_id());
    };
    if how == Together {
        h.connect().await;
    } else {
        // The hub loses just the last edit. Its other neighbour can repair it,
        // but only after the bridge has received and opened the post.
        h.lose_record(0, Bridged, second).await;
        if how == Cancelled {
            h.peers[2].node.set_free_room(Some(0)).await.unwrap();
        }
        h.only(2).await;
        h.settle_edges(&[2], &[]).await;
        received(&h, first);
        assert!(!h.held(2, Bridged, second));
        if how == Cancelled {
            let key = files::key(&item, 0);
            assert_eq!(
                h.peers[2].node.file_table().unwrap()[0].bytes,
                Bytes::Wanted
            );
            h.cancel_file(2, key).await;
            h.peers[2].node.set_free_room(None).await.unwrap();
        }
        h.files_done().await;
        let rows = h.peers[2].node.file_table().unwrap();
        if how == Apart {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].key, files::key(&item, 0));
            assert_eq!(rows[0].bytes, Bytes::Here);
        } else {
            assert!(rows.is_empty());
        }
        h.only(1).await;
    }
    h.settle_edges(&[1, 2], &[]).await;
    h.quiet.missing = None;
    received(&h, first);
    received(&h, second);
    assert_eq!(h.peers[2].wiring.together(first, second), how == Together);
    h.drain(0).await;
    let p = &h.peers[2];
    let rows = p.node.file_table().unwrap();
    let start = usize::from(how == Cancelled);
    assert_eq!(rows.len(), 2 - start, "{how:?}: {rows:?}");
    for part in start..2 {
        let key = files::key(&item, part);
        let row = rows.iter().find(|row| row.key == key).unwrap();
        assert_eq!(row.bytes, Bytes::Here);
        assert_eq!(row.file.name, file.name);
        assert_eq!(row.file.hash, file.blob_hash);
        assert_eq!(row.file.size, file.size);
    }
    // A member reads the bytes back from the bridge.
    h.take_files(0, 2).await;
    h.disconnect(&mut t).await;
    for p in &h.peers {
        live::close(p).await;
    }
}
