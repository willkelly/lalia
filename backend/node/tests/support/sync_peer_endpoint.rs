//! The endpoint of a device closes by itself. The device has to open another
//! one, whatever it is doing. The table is in section 7 of `sync-3h.md`.
use super::*;
use lalia_node::LinkClock;
use lalia_node::voice::Notice;

#[derive(Clone, Copy, Debug)]
pub(super) struct Closing {
    peer: usize,
    /// Without a Link, so many dials fail before it closes. Each makes the
    /// wait for that peer longer.
    refused: usize,
    /// So often no other endpoint can be opened. The longest wait comes
    /// after ten.
    fails: usize,
    /// It closes once more, soon or an hour later.
    again: Option<bool>,
    /// Another device of a person is approved meanwhile, or removed again.
    approve: bool,
    post: Option<Room>,
    /// The person closes Lalia before another endpoint stands.
    stop: bool,
}

const LINKED: &str = "endpoint closed under a Link";
const LONGEST: &str = "endpoint missing for the longest wait";
const SOON: &str = "endpoint closed twice in a row";
const LATER: &str = "endpoint closed again an hour later";
const STOPPED: &str = "a device without an endpoint stopped";
const WAITED: &str = "another endpoint before the wait for a peer was over";
const APPROVED: &str = "a device approved without an endpoint";
pub(super) const CELLS: [&str; 7] = [LINKED, LONGEST, SOON, LATER, STOPPED, WAITED, APPROVED];

/// How long the device has to wait. The times are those of the table.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Waits {
    failed: u32,
    tried: u64,
}

impl Waits {
    fn next(&mut self, now: u64) -> u64 {
        if now - self.tried >= 900_000 {
            self.failed = 0;
        }
        let due = now + (1000 << self.failed).min(900_000);
        self.failed += 1;
        self.tried = due;
        due
    }
}

pub(super) fn draw(changes: &mut Vec<Change>, from: usize, tc: &hegel::TestCase) {
    let upto = |n: usize| tc.draw(gs::integers::<usize>().max_value(n));
    for _ in 0..upto(2) {
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(from)
                .max_value(changes.len()),
        );
        let third = changes[..at]
            .iter()
            .any(|c| matches!(c, Change::AddPeer(..)));
        let closing = Closing {
            peer: upto(if third { 2 } else { 1 }),
            refused: 5 * upto(1),
            fails: if upto(2) == 0 { 11 } else { upto(2) },
            again: [None, Some(false), Some(true)][upto(2)],
            approve: tc.draw(gs::booleans()),
            post: [None, Some(Channel)][upto(1)],
            stop: upto(2) == 2,
        };
        changes.insert(at, Change::Closing(closing));
    }
}

impl Closing {
    /// The bridge posts only here.
    pub(super) fn within(self, room: Room) -> Self {
        let post = self.post.map(|own| if self.peer == 2 { room } else { own });
        Self { post, ..self }
    }
}

impl Peer {
    fn contacts(&self) -> BTreeMap<u8, Contact> {
        let now = self.route.time();
        self.node.inspect_sync(|keeper, _, _, _| {
            (DEVICES.into_iter())
                .map(|d| (d, keeper.state(id(d), now)))
                .filter(|(_, state)| *state != Contact::Absent)
                .collect()
        })
    }

    /// The device reads its clock at every step that counts here. So `found`
    /// must not read it, or this would wake itself for ever.
    async fn reaches(&self, what: &str, found: impl Fn(&Self) -> bool) {
        let mut steps = self.route.asked.subscribe();
        while !found(self) {
            let missing = || {
                let (now, due, contacts) = (self.route.time(), self.route.due(), self.contacts());
                format!("now {now}, due {due:?}, {contacts:?}")
            };
            worker::waits_or(what, missing, steps.changed())
                .await
                .unwrap();
        }
    }

    /// The next dial of this device fails.
    async fn refused(&self) {
        let peer = self.route.peer();
        let state = |p: &Self| {
            p.node
                .inspect_sync(|k, _, _, _| k.state(peer, p.route.time()))
        };
        if let Contact::Waiting { due_ms } = state(self) {
            self.route.advance(due_ms);
        }
        self.reaches("a dial", |p| state(p) == Contact::Dialling)
            .await;
        self.route.refuse(&self.node);
        self.reaches("the end of a dial", |p| {
            matches!(state(p), Contact::Waiting { .. })
        })
        .await;
    }

    /// Nobody is dialed, and it counts against nobody.
    async fn offline(&self, before: &BTreeMap<u8, Contact>) {
        let now = self.route.time();
        let left = |state: Contact| {
            if matches!(state, Contact::Waiting { due_ms } if due_ms > now) {
                state
            } else {
                Contact::Ready
            }
        };
        let expected: BTreeMap<_, _> = before.iter().map(|(&d, &s)| (d, left(s))).collect();
        self.reaches("a device that dials nobody", |p| p.contacts() == expected)
            .await;
    }
}

impl History {
    pub(super) async fn closing(&mut self, plan: Closing, t: &mut Trace, totals: &mut Seen) {
        let i = plan.peer;
        first::target(i, format_args!("close endpoint"));
        let up = self.connected.is_some();
        for round in 0..=usize::from(plan.again.is_some()) {
            if round > 0 {
                let later = plan.again == Some(true);
                let route = &self.peers[i].route;
                route.advance(route.now() + if later { 3_600_000 } else { 0 });
                totals.count(if later { LATER } else { SOON });
            }
            if self.connected.is_none() {
                for _ in 0..plan.refused {
                    self.peers[i].refused().await;
                }
            }
            let mut before = self.peers[i].contacts();
            // First for real, so that its router ends as it does in the app.
            self.peers[i].node.endpoint().close().await;
            self.peers[i].route.close();
            if self.connected.is_some() {
                self.disconnect(t).await;
                totals.count(LINKED);
            }
            let voice = &mut self.peers[i].voice;
            if voice.mine.is_some() {
                voice.thrown_out(vec![Notice::ConnectionLost]);
                voice::saw(totals, "connection lost");
            }
            // It leaves before any time passes, so also before the next try.
            self.voices(totals, true).await;
            self.peers[i].offline(&before).await;
            for fail in 0..=plan.fails {
                let p = &mut self.peers[i];
                let due = p.closings.next(p.route.now());
                p.reaches("the next try", |p| p.route.opens_at(due)).await;
                p.offline(&before).await;
                if fail == 0 && plan.approve {
                    self.roster(i, 4).await;
                    // The list also brings what this device missed before.
                    let own = self.peers[i].seed;
                    before = (DEVICES.into_iter())
                        .filter(|&d| d != own && self.head.listed(d))
                        .map(|d| (d, before.get(&d).copied().unwrap_or(Contact::Ready)))
                        .collect();
                    if self.head.listed(4) {
                        totals.count(APPROVED);
                    }
                    self.peers[i].offline(&before).await;
                }
                if fail == 0
                    && let Some(room) = plan.post
                {
                    self.post(i, room, totals).await;
                }
                if fail == plan.fails && plan.stop {
                    self.restart(i, t).await;
                    totals.count(STOPPED);
                    if up {
                        self.connect().await;
                    }
                    return;
                }
                let route = &self.peers[i].route;
                let tried = {
                    let mut tries = route.tries.lock().unwrap();
                    tries.1 = fail < plan.fails;
                    tries.0
                };
                if due - route.now() == 900_000 {
                    totals.count(LONGEST);
                }
                route.advance(due);
                self.peers[i]
                    .reaches("another endpoint", |p| {
                        p.route.tries.lock().unwrap().0 > tried
                    })
                    .await;
            }
            let now = self.peers[i].route.time();
            if (before.values()).any(|s| matches!(s, Contact::Waiting { due_ms } if *due_ms > now))
            {
                totals.count(WAITED);
            }
            // Without any more time.
            self.peers[i]
                .reaches("a dial of every device", |p| {
                    p.contacts().values().all(|s| *s == Contact::Dialling)
                })
                .await;
        }
        if up {
            self.connect().await;
            // The files outlive the endpoint, on the giving and the taking side.
            let other = if i == 0 { 1 } else { 0 };
            self.take_files(other, i).await;
            self.take_files(i, other).await;
        }
    }
}
