//! A device joins through a founder who then goes offline for good. The
//! other device still has the roster from before.
#[allow(dead_code)]
#[path = "support/gated_node.rs"]
mod gated_node;
#[path = "../../test_common.rs"]
mod test_common;
#[allow(dead_code)]
#[path = "support/worker.rs"]
mod worker;

use gated_node::{Device, Loss, endpoint, network};
use hegel::{Hegel, Settings, TestCase, generators as gs};
use lalia_node::SignedEnvelope;
use lalia_node::link_io::ALPN;
use lalia_proto::link::{Frame, State};
use lalia_proto::roster::{AudienceKind, Role};
use std::collections::{BTreeMap, BTreeSet};
use test_common::{TestRosterBuilder, seed_aud, seed_dev};
use tokio::io::AsyncReadExt;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Listed {
    Active,
    Removed,
}

fn roster(version: u64, devices: &[(u8, Listed)], name: &str) -> SignedEnvelope {
    let mut r = TestRosterBuilder::new(network(), 250).version(version);
    let mut room = Vec::new();
    for &(d, listed) in devices {
        let active = listed == Listed::Active;
        r = r.member(d, Role::Member, true).device(d, d, active);
        room.push(d);
    }
    r = r.audience(seed_aud(1), AudienceKind::Channel, &room);
    r.audiences[0].initial_name = Some(name.to_owned());
    r.sign()
}

fn hash(roster: &SignedEnvelope) -> [u8; 32] {
    *blake3::hash(&roster.payload).as_bytes()
}

fn below(tc: &TestCase, n: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(n - 1))
}

#[derive(Debug)]
enum Op {
    /// The newcomer dials and loses the connection after so many bytes.
    Cut(usize),
    /// The bytes stop. Either the limit passes, or the roster arrives there
    /// some other way.
    Stall(usize, bool),
    Dial,
    /// Both dial at once, if both can.
    Cross,
    Restart(usize),
    Post(usize),
}

#[derive(Debug)]
struct Plan {
    seeds: [u8; 3],
    early: [usize; 2],
    late: usize,
    ops: Vec<Op>,
}

fn plan(tc: &TestCase) -> Plan {
    let mut seeds = [1, 2, 3];
    seeds.swap(2, below(tc, 3));
    seeds.swap(1, below(tc, 2));
    let mut ops = Vec::new();
    for _ in 0..below(tc, 9) {
        // Hello, Presence and Roster together have about this many bytes.
        ops.push(match below(tc, 10) {
            0 | 1 => Op::Cut(below(tc, 1600)),
            2 | 3 => Op::Stall(below(tc, 1600), tc.draw(gs::booleans())),
            4 => Op::Dial,
            5 | 6 => Op::Cross,
            7 | 8 => Op::Restart(below(tc, 2)),
            _ => Op::Post(below(tc, 2)),
        });
    }
    Plan {
        seeds,
        early: [below(tc, 3), below(tc, 3)],
        late: below(tc, 3),
        ops,
    }
}

/// Let the next dial through, if there is one.
async fn pass(from: &mut Device, to: &Device, turned_away: &mut usize) {
    if let State::Waiting { due_ms } = from.contact(to) {
        from.advance(due_ms);
    }
    let Some(dial) = from.asked(to.id) else {
        return;
    };
    let unlisted = to.contact(from) == State::Absent;
    let Some((handle, up)) = dial.go(to, Loss::None).await else {
        return;
    };
    if unlisted {
        up.conn.closed().await;
        from.over(handle).await;
        *turned_away += usize::from(to.version() < from.version());
        assert!(
            *turned_away < 3,
            "turned away {turned_away} times: the dialer has roster {} and the other device {}",
            from.version(),
            to.version()
        );
    }
}

/// Until both devices are linked and show the same messages.
async fn settle(a: &mut Device, b: &mut Device, texts: &BTreeSet<String>) {
    let mut turned_away = 0;
    loop {
        pass(a, b, &mut turned_away).await;
        pass(b, a, &mut turned_away).await;
        let (one, two) = (a.shown(seed_aud(1)), b.shown(seed_aud(1)));
        let linked = a.contact(b) == State::Linked && b.contact(a) == State::Linked;
        if linked && one == two && one.iter().cloned().collect::<BTreeSet<_>>() == *texts {
            assert_eq!(one.len(), texts.len());
            assert_eq!(a.version(), b.version());
            return;
        }
        tokio::select! {
            () = a.changed() => {}
            () = b.changed() => {}
        }
    }
}

/// The newcomer `j` dials `c`. Return once that connection is over, or is a
/// Link at both ends.
async fn attempt(
    j: &mut Device,
    c: &mut Device,
    mut loss: Loss,
    learn: Option<&SignedEnvelope>,
    seen: &mut BTreeSet<&'static str>,
) {
    if j.contact(c) == State::Linked {
        return;
    }
    let listed = c.version() == j.version();
    if let Loss::Stall(n) = loss
        && listed
    {
        // A listed peer that falls silent after Hello is not a candidate.
        loss = Loss::Cut(n);
    }
    if matches!(loss, Loss::Stall(_)) {
        // The deadline we wait for below must be this connection's. The one
        // before it may be lost, and `c` may not have noticed yet.
        c.until(|c| c.next_due().is_none()).await;
    }
    let dial = j.dial(c.id).await;
    let (handle, up) = dial.go(c, loss).await.expect("nothing else ends a dial");
    let (one, two) = (j.id, c.id);
    tokio::select! {
        _ = up.conn.closed() => {}
        Ok(()) = up.stalled => {
            c.until(|c| c.next_due().is_some()).await;
            c.hides(j.id);
            if let Some(roster) = learn {
                c.apply(roster).await;
                seen.insert("listed by another path");
            } else {
                c.advance(c.next_due().unwrap());
                seen.insert("time limit");
            }
            up.conn.closed().await;
            if learn.is_none() {
                c.hides(j.id);
            }
        }
        _ = async { tokio::join!(
            j.until(|j| j.node.contact(two) == State::Linked),
            c.until(|c| c.node.contact(one) == State::Linked),
        ) } => {
            seen.insert("dialer linked");
            return;
        }
    }
    j.over(handle).await;
    c.until(|c| c.node.contact(one) != State::Linked).await;
    if !listed && learn.is_none() && c.version() == j.version() {
        seen.insert("roster adopted");
    } else if !listed && c.version() < j.version() {
        c.hides(j.id);
        seen.insert("closed unlisted");
    }
}

async fn founder_leaves(plan: &Plan, seen: &mut BTreeSet<&'static str>) {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    let [f, j, c] = plan.seeds;
    let before = roster(1, &[(f, Listed::Active), (c, Listed::Active)], "General");
    let after = roster(
        2,
        &[
            (f, Listed::Active),
            (c, Listed::Active),
            (j, Listed::Active),
        ],
        "General",
    );
    let mut texts = BTreeSet::new();
    let mut n = 0;
    let mut text = |texts: &mut BTreeSet<String>| {
        n += 1;
        let text = format!("post {n}");
        texts.insert(text.clone());
        text
    };

    let mut founder = Device::open(f, dir.path()).await;
    let mut other = Device::open(c, dir.path()).await;
    founder.apply(&before).await;
    other.apply(&before).await;
    for _ in 0..plan.early[0] {
        founder.post(chat, &text(&mut texts)).await;
    }
    for _ in 0..plan.early[1] {
        other.post(chat, &text(&mut texts)).await;
    }
    settle(&mut founder, &mut other, &texts).await;
    // From here on the other device never reaches the founder again.
    other.restart().await;
    founder
        .until(|d| d.node.contact(other.id) != State::Linked)
        .await;
    founder.apply(&after).await;
    let mut joiner = Device::open(j, dir.path()).await;
    joiner.apply(&after).await;
    for _ in 0..plan.late {
        founder.post(chat, &text(&mut texts)).await;
    }
    settle(&mut founder, &mut joiner, &texts).await;
    worker::shutdown(&founder.node, "founder").await;
    assert_eq!((joiner.version(), other.version()), (2, 1));

    for op in &plan.ops {
        let (j, c) = (&mut joiner, &mut other);
        match *op {
            Op::Cut(n) => attempt(j, c, Loss::Cut(n), None, seen).await,
            Op::Stall(n, learn) => {
                attempt(j, c, Loss::Stall(n), learn.then_some(&after), seen).await;
            }
            Op::Dial => attempt(j, c, Loss::None, None, seen).await,
            Op::Cross => {
                if c.version() == 1 || j.contact(c) == State::Linked {
                    continue;
                }
                let (one, two) = (j.dial(c.id).await, c.dial(j.id).await);
                tokio::join!(one.go(c, Loss::None), two.go(j, Loss::None));
                let (one, two) = (j.id, c.id);
                tokio::join!(
                    j.until(|j| j.node.contact(two) == State::Linked),
                    c.until(|c| c.node.contact(one) == State::Linked),
                );
                seen.insert("simultaneous dials");
            }
            Op::Restart(i) => {
                let (d, peer) = if i == 0 { (j, c) } else { (c, j) };
                d.restart().await;
                let id = d.id;
                peer.until(|p| p.node.contact(id) != State::Linked).await;
                seen.insert("restart");
            }
            Op::Post(i) => [&*j, &*c][i].post(chat, &text(&mut texts)).await,
        }
    }
    settle(&mut joiner, &mut other, &texts).await;
    worker::shutdown(&joiner.node, "joiner").await;
    worker::shutdown(&other.node, "other").await;
}

#[test]
fn newcomer_meets_a_device_with_the_older_roster() {
    let mut counts = BTreeMap::<_, u64>::new();
    Hegel::new(|tc| {
        let plan = plan(&tc);
        eprintln!("unlisted {plan:?}");
        let mut seen = BTreeSet::new();
        worker::run(founder_leaves(&plan, &mut seen));
        for event in seen {
            *counts.entry(event).or_default() += 1;
        }
    })
    .settings(Settings::new().test_cases(60))
    .run();
    eprintln!("unlisted {counts:?}");
    let expected = [
        "closed unlisted",
        "dialer linked",
        "listed by another path",
        "restart",
        "roster adopted",
        "simultaneous dials",
        "time limit",
    ];
    assert_eq!(counts.into_keys().collect::<Vec<_>>(), expected);
}

#[derive(Clone, Copy, Debug)]
enum Ahead {
    /// The newer roster does not name the newcomer at all.
    Unnamed,
    Removed,
    /// Two rosters of the same version. Ours comes first in the order.
    Fork,
    Equal,
}

async fn stays_apart(ahead: Ahead, dials: usize) {
    let dir = tempfile::tempdir().unwrap();
    let (c, j) = (1, 2);
    let theirs = roster(2, &[(c, Listed::Active), (j, Listed::Active)], "General");
    let ours = match ahead {
        Ahead::Unnamed | Ahead::Equal => roster(3, &[(c, Listed::Active)], "General"),
        Ahead::Removed => roster(3, &[(c, Listed::Active), (j, Listed::Removed)], "General"),
        Ahead::Fork => (0..)
            .map(|n| roster(2, &[(c, Listed::Active)], &format!("General {n}")))
            .find(|r| hash(r) < hash(&theirs))
            .unwrap(),
    };
    let device = Device::open(c, dir.path()).await;
    device.apply(&ours).await;
    if let Ahead::Equal = ahead {
        // A node that knows this roster does not dial, so say only Hello.
        let newcomer = endpoint(j).await;
        for _ in 0..dials {
            let conn = newcomer.connect(device.addr(), ALPN).await.unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            let hello = Frame::Hello {
                network: network(),
                start: [9; 16],
                version: 3,
                body_hash: hash(&ours),
                capabilities: None,
            };
            send.write_all(&hello.encode().unwrap()).await.unwrap();
            assert!(recv.read_u8().await.is_err());
            conn.closed().await;
            device.hides(seed_dev(j));
        }
        newcomer.close().await;
    } else {
        let mut newcomer = Device::open(j, dir.path()).await;
        newcomer.apply(&theirs).await;
        for _ in 0..dials {
            let dial = newcomer.dial(device.id).await;
            let (handle, up) = dial.go(&device, Loss::None).await.unwrap();
            up.conn.closed().await;
            newcomer.over(handle).await;
            device.hides(newcomer.id);
            // It never got as far as our Hello.
            newcomer.node.inspect_sync(|keeper, _, _, _| {
                assert_eq!(keeper.snapshot(device.id, 0).unwrap().start, None);
            });
            assert!(
                !newcomer
                    .node
                    .channels(&[], |_| Default::default())
                    .unwrap()
                    .routes
                    .contains_key(&device.id)
            );
        }
        assert_eq!(newcomer.version(), 2);
        worker::shutdown(&newcomer.node, "newcomer").await;
    }
    let head = device.node.trust().unwrap().roster().body_hash();
    assert_eq!(head, Some(hash(&ours)));
    worker::shutdown(&device.node, "device").await;
}

#[hegel::test(test_cases = 20)]
fn device_without_a_newer_roster_is_turned_away(tc: TestCase) {
    let dials = 1 + below(&tc, 3);
    for ahead in [Ahead::Unnamed, Ahead::Removed, Ahead::Fork, Ahead::Equal] {
        worker::run(stays_apart(ahead, dials));
    }
}
