use super::*;
use crate::courier::spool::{Admission, Spool, Storage};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Clone)]
struct Memory {
    files: BTreeMap<Id, Vec<u8>>,
    fail: bool,
}

impl Storage for &mut Memory {
    fn publish(&mut self, file: Id, data: Option<&[u8]>) -> io::Result<()> {
        if self.fail {
            return Err(io::Error::other("disk full"));
        }
        match data {
            Some(data) => {
                self.files.insert(file, data.to_vec());
            }
            None => {
                self.files.remove(&file);
            }
        }
        Ok(())
    }
}

const BUDGET: usize = 8 << 20;

#[test]
fn a_historical_holder_grant_is_not_a_member_courier_route() {
    let base = roster();
    let holder = endpoint(9);
    let writer = endpoint(1);
    let reader = endpoint(2);
    let live = base.grant_holder(&key(1), holder).unwrap();
    assert!(live.active(&holder).is_none());
    assert!(Route::new(&live, writer, reader, holder).is_none());
    let route = Route::new(&live, writer, reader, endpoint(4)).unwrap();
    let inner = text(&route, "only at the recipient");
    let sealed = route.seal(&inner, NOW).unwrap();
    let ticket = route.ticket(&sealed).unwrap();
    assert!(Route::incoming(&live, writer, holder, &ticket).is_none());
    assert!(Route::pickup(&live, reader, holder, &ticket).is_none());
    let incoming = Route::incoming(&live, writer, endpoint(4), &ticket).unwrap();
    let mut memory = Memory::default();
    let mut member = Spool::new(holder, &mut memory);
    assert_eq!(
        member
            .deposit(&incoming, &ticket, sealed.body(), NOW, BUDGET)
            .unwrap(),
        Admission::Invalid
    );
    assert!(memory.files.is_empty());
}

fn reopen(memory: &mut Memory) -> Spool<&mut Memory> {
    let saved = memory.files.clone();
    let mut spool = Spool::new(endpoint(4), memory);
    for (file, value) in saved {
        spool.restore(file, &value, BUDGET).unwrap();
    }
    spool
}

#[test]
fn a_recovered_ticket_must_match_the_group_before_offer_or_removal() {
    let roster = roster();
    let reader = endpoint(2);
    let route = Route::new(&roster, endpoint(1), reader, endpoint(4)).unwrap();
    let inner = text(&route, "synthetic");
    let sealed = route.seal(&inner, NOW).unwrap();
    let ticket = route.ticket(&sealed).unwrap();
    let other = route.seal(&inner, NOW).unwrap();
    let replacement = route.ticket(&other).unwrap();
    let mut saved = Memory::default();
    let mut spool = reopen(&mut saved);
    assert_eq!(
        spool
            .deposit(&route, &ticket, sealed.body(), NOW, BUDGET)
            .unwrap(),
        Admission::Stored
    );
    let used = spool.used();
    let work = spool
        .next(&roster, reader, 0, &BTreeSet::new(), NOW)
        .unwrap();
    let position = work.position;
    let (file, bytes) = saved.files.first_key_value().unwrap();
    for change in ["expiry", "ticket", "parcel"] {
        let mut group: spool::Group = serde_json::from_slice(bytes).unwrap();
        match change {
            "expiry" => group.expires += 1,
            "ticket" => group.slots[0].id = [0; 32],
            _ => {
                group.slots[0].ticket = replacement.clone();
                group.slots[0].id = route.verify(&replacement, NOW).unwrap().id();
            }
        }
        let id = group.slots[0].id;
        let mut damaged = Memory::default();
        damaged
            .files
            .insert(*file, serde_json::to_vec(&group).unwrap());
        let mut spool = reopen(&mut damaged);
        assert!(
            spool
                .next(&roster, reader, 0, &BTreeSet::new(), NOW)
                .is_none(),
            "{change}"
        );
        assert!(
            !spool.finish(&roster, reader, position, id, NOW).unwrap(),
            "{change}"
        );
        assert_eq!(spool.used(), used);
        assert!(damaged.files.contains_key(file));
    }
}

#[test]
fn clamped_custody_never_renews_even_after_reopen_and_expiry() {
    let roster = roster();
    let route = Route::new(&roster, endpoint(1), endpoint(2), endpoint(4)).unwrap();
    let sealed = route
        .seal(&text(&route, "only on two accounts"), NOW + 77)
        .unwrap();
    let ticket = route.ticket(&sealed).unwrap();
    let mut memory = Memory {
        fail: true,
        ..Memory::default()
    };
    let mut spool = reopen(&mut memory);
    assert!(
        spool
            .deposit(&route, &ticket, sealed.body(), NOW, BUDGET)
            .is_err()
    );
    assert_eq!(spool.used(), 0);
    assert_eq!(spool.deadline(), None);
    memory.fail = false;
    let mut spool = reopen(&mut memory);
    assert_eq!(
        spool
            .deposit(&route, &ticket, sealed.body(), NOW, BUDGET)
            .unwrap(),
        Admission::Stored
    );
    let due = NOW + TTL_MS;
    let mut spool = reopen(&mut memory);
    assert_eq!(
        spool
            .deposit(&route, &ticket, sealed.body(), NOW + 33, BUDGET)
            .unwrap(),
        Admission::Duplicate
    );
    assert_eq!(spool.deadline(), Some(due));
    let offer = spool
        .next(&roster, endpoint(2), 0, &BTreeSet::new(), due - 1)
        .unwrap();
    assert_eq!(offer.body, sealed.body());
    assert_eq!(offer.ticket, ticket);
    assert!(
        spool
            .next(&roster, endpoint(2), 0, &BTreeSet::new(), due)
            .is_none()
    );
    spool.expire(due).unwrap();
    let mut spool = reopen(&mut memory);
    assert_eq!(spool.used(), MAX_RECORD);
    assert_eq!(
        spool
            .deposit(&route, &ticket, sealed.body(), due + 1, BUDGET)
            .unwrap(),
        Admission::Invalid
    );
    assert_eq!(spool.deadline(), Some(due + 77));
    spool.expire(due + 77).unwrap();
    assert_eq!(spool.used(), 0);
    assert!(memory.files.is_empty());
}

struct Batch {
    writer: u8,
    sealed: Sealed,
    tickets: [Vec<u8>; 2],
}

fn batch(roster: &Roster, writer: u8, n: usize, size: usize) -> Batch {
    let route =
        |reader| Route::new(roster, endpoint(writer), endpoint(reader), endpoint(4)).unwrap();
    let a = route(2);
    let wire = roster
        .sign_direct(
            &a.writer,
            &key(writer + 40),
            a.account,
            &format!("row{n}"),
            &"x".repeat(size),
            123,
        )
        .unwrap();
    let sealed = a.seal(&wire, NOW + u64::try_from(n).unwrap()).unwrap();
    let tickets = [
        a.ticket(&sealed).unwrap(),
        route(3).ticket(&sealed).unwrap(),
    ];
    Batch {
        writer,
        sealed,
        tickets,
    }
}

#[test]
fn shared_body_and_per_account_limits_defer_without_eviction() {
    let mut roster = roster();
    for n in [6, 7, 8] {
        roster = roster.invite(&key(41), account(n, &[n])).unwrap();
    }
    let mut memory = Memory::default();
    let mut spool = reopen(&mut memory);
    for writer in [1, 5, 6, 7, 8] {
        let route = Route::new(&roster, endpoint(writer), endpoint(2), endpoint(4)).unwrap();
        for n in 0..65 {
            let parcel = batch(&roster, writer, n, 8);
            let result = spool
                .deposit(
                    &route,
                    &parcel.tickets[0],
                    parcel.sealed.body(),
                    NOW + 100,
                    BUDGET,
                )
                .unwrap();
            if n == 64 || writer == 8 {
                assert_eq!(result, Admission::Full);
                break;
            }
            assert_eq!(result, Admission::Stored);
        }
    }
    assert_eq!(spool.used(), 256 * (1024 + 30 + 1024));
    let mut spool = reopen(&mut memory);
    let retired = roster
        .remove(&key(1), roster.active(&endpoint(5)).unwrap().account, &[])
        .unwrap();
    spool.reconcile(&retired).unwrap();
    assert_eq!(spool.used(), 192 * (1024 + 30 + 1024));
    let removed = retired
        .remove(&key(1), roster.active(&endpoint(2)).unwrap().account, &[])
        .unwrap();
    assert!(
        spool
            .next(&removed, endpoint(2), 0, &BTreeSet::new(), NOW + 101)
            .is_none()
    );
    spool.reconcile(&removed).unwrap();
    assert_eq!(spool.used(), 0);
    assert!(memory.files.is_empty());
}

#[test]
fn byte_caps_can_bind_before_count_caps() {
    let mut roster = roster();
    for n in [6, 7, 8] {
        roster = roster.invite(&key(41), account(n, &[n])).unwrap();
    }
    let mut memory = Memory::default();
    let mut spool = reopen(&mut memory);
    let cost = 20480 + 30 + 1024;
    let mut held = 0;
    for writer in [1, 5, 6, 7, 8] {
        let route = Route::new(&roster, endpoint(writer), endpoint(2), endpoint(4)).unwrap();
        for n in 0..64 {
            let parcel = batch(&roster, writer, n, 16384);
            let result = spool
                .deposit(
                    &route,
                    &parcel.tickets[0],
                    parcel.sealed.body(),
                    NOW + 100,
                    BUDGET,
                )
                .unwrap();
            if (n + 1) * cost > 1 << 20 || (held + 1) * cost > 4 << 20 {
                assert_eq!(result, Admission::Full);
                break;
            }
            assert_eq!(result, Admission::Stored);
            held += 1;
        }
    }
    assert_eq!(held, (4 << 20) / cost);
    assert_eq!(spool.used(), held * cost);
}

#[hegel::test(test_cases = 1_000)]
fn storage_matches_a_ticket_set_and_drains_around_parked_writers(tc: TestCase) {
    static FIXTURE: std::sync::OnceLock<(Roster, Vec<Batch>)> = std::sync::OnceLock::new();
    let (roster, batches) = FIXTURE.get_or_init(|| {
        let roster = roster();
        let batches = (0..8)
            .map(|n| {
                batch(
                    &roster,
                    if n % 2 == 0 { 1 } else { 5 },
                    n,
                    [8, 1024, 4096, 16384][n % 4],
                )
            })
            .collect();
        (roster, batches)
    });
    let mut memory = Memory::default();
    let mut spool = reopen(&mut memory);
    let mut held: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut now = NOW + 10;
    let limit = tc.draw(gs::integers::<usize>().min_value(2078).max_value(80000));
    let cost = |held: &BTreeSet<(usize, usize)>| {
        held.len() * 1024
            + held
                .iter()
                .map(|&(n, _)| n)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|n| batches[n].sealed.body().len())
                .sum::<usize>()
    };
    let readers = [endpoint(2), endpoint(3)];
    let writer = endpoint(1);
    let courier = endpoint(4);
    let parked = BTreeSet::from([roster
        .stable_account(&roster.active(&writer).unwrap().account)
        .unwrap()]);
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(8).max_value(30)) {
        let n = tc.draw(gs::integers::<usize>().max_value(7));
        let device = tc.draw(gs::integers::<usize>().max_value(1));
        let peer = readers[device];
        match tc.draw(gs::integers::<u8>().max_value(9)) {
            0 => {
                drop(spool);
                spool = reopen(&mut memory);
            }
            1 => {
                now = now.max(NOW + TTL_MS + u64::try_from(n).unwrap());
                spool.expire(now).unwrap();
                held.retain(|&(i, _)| batches[i].sealed.expires() > now);
            }
            2..=4 => {
                let all = BTreeSet::new();
                let skip = if tc.draw(gs::booleans()) {
                    &parked
                } else {
                    &all
                };
                if let Some(work) = spool.next(roster, peer, 0, skip, now) {
                    let i = batches
                        .iter()
                        .position(|b| b.tickets[device] == work.ticket)
                        .unwrap();
                    assert!(skip.is_empty() || batches[i].writer == 5);
                    assert!(held.remove(&(i, device)));
                    let p = work.position;
                    let ticket = work.id;
                    assert!(
                        !spool
                            .finish(roster, readers[1 - device], p, ticket, now)
                            .unwrap()
                    );
                    assert!(!spool.finish(roster, peer, p, [7; 32], now).unwrap());
                    assert!(spool.finish(roster, peer, p, ticket, now).unwrap());
                    assert!(!spool.finish(roster, peer, p, ticket, now).unwrap());
                }
            }
            _ => {
                let batch = &batches[n];
                let route = Route::new(roster, endpoint(batch.writer), peer, courier).unwrap();
                let result = spool
                    .deposit(
                        &route,
                        &batch.tickets[device],
                        batch.sealed.body(),
                        now,
                        limit,
                    )
                    .unwrap();
                let expected = if batch.sealed.expires() <= now {
                    Admission::Invalid
                } else if !held.insert((n, device)) {
                    Admission::Duplicate
                } else if cost(&held) > limit {
                    held.remove(&(n, device));
                    Admission::Full
                } else {
                    Admission::Stored
                };
                assert_eq!(result, expected);
            }
        }
        assert_eq!(spool.used(), cost(&held));
        assert_eq!(
            spool.deadline(),
            held.iter().map(|&(i, _)| batches[i].sealed.expires()).min()
        );
    }
    for skip in [&parked, &BTreeSet::new()] {
        for (d, peer) in readers.into_iter().enumerate() {
            let mut cursor = 0;
            while let Some(work) = spool.next(roster, peer, cursor, skip, now) {
                let n = batches
                    .iter()
                    .position(|b| b.tickets[d] == work.ticket)
                    .unwrap();
                assert!(skip.is_empty() || batches[n].writer != 1);
                assert!(held.remove(&(n, d)));
                cursor = work.position + 1;
                let ticket = work.id;
                assert!(spool.finish(roster, peer, cursor - 1, ticket, now).unwrap());
            }
        }
        assert!(held.iter().all(|&(n, _)| batches[n].writer == 1));
    }
    assert!(held.is_empty());
    assert_eq!(spool.used(), 0);
}
