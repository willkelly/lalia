use super::*;
use lalia_proto::live::forward::*;

#[path = "speech.rs"]
mod speech;

fn id(i: u8) -> DeviceId {
    DeviceId::from_bytes([i; 32])
}

fn route() -> Route {
    Route {
        join: u64::MAX,
        stream: u64::MAX,
        server: 1,
        number: u64::MAX,
    }
}

fn keys(byte: u8) -> Keys {
    Keys::new([byte; 32], [byte ^ 1; 32])
}

fn word() -> Told {
    let n = u64::MAX;
    let film = FilmId {
        message: MessageRef {
            device: id(2),
            event_id: EventId::from_bytes([1; 16]),
        },
        part: u32::MAX,
        file: Some(BlobHash::from_bytes([3; 32])),
    };
    let step = Step {
        count: n,
        by: id(3),
        join: n,
        playing: true,
        position_ms: n,
        at_us: i64::MAX,
        speed_milli: Some(4000),
    };
    let film = Showing::new(chat(0), film, step, Some(Sign::Loads(95)));
    let offer = Offer {
        stream: n,
        width: MAX_SIDE,
        height: MAX_SIDE,
        viewers: (1..=27).map(id).collect(),
        sound: Some(n),
    };
    let via = Via {
        route: route(),
        epoch: n,
        group: n,
        keys: Some(keys(42)),
    };
    Told {
        number: n,
        here: Some(Here {
            number: n,
            audience: None,
            muted: false,
            mic: true,
            offer: Some(offer),
            watching: Some((id(2), n)),
            film: Some(Box::new(film)),
            forward: Some(true),
            voices: Some(true),
            speaking: Some(Box::new(Speaking {
                listener: n,
                epoch: Epoch {
                    route: Route {
                        stream: 0,
                        ..route()
                    },
                    number: n,
                },
                previous: Some(n - 1),
                key: Some(VoiceKey::new([33; 32])),
            })),
            ready: Some(Box::new(Epoch {
                route: Route {
                    stream: 0,
                    ..route()
                },
                number: n,
            })),
            via: Some(Box::new(via)),
            over: Some(Box::new(Epoch {
                route: route(),
                number: n,
            })),
        }),
    }
}

#[test]
fn the_largest_share_with_a_film_fits_one_note() {
    let message = Message::State(word());
    let raw = message.encode().unwrap();
    assert!(raw.len() <= note::MAX_NOTE_BYTES);
    assert_eq!(Message::decode(&raw[4..]).unwrap(), message);
    let mut changed = word();
    changed.here.as_mut().unwrap().via.as_mut().unwrap().keys = Some(keys(186));
    changed
        .here
        .as_mut()
        .unwrap()
        .speaking
        .as_mut()
        .unwrap()
        .key = Some(VoiceKey::new([61; 32]));
    let changed = Message::State(changed);
    assert_ne!(changed.encode().unwrap(), raw);
    assert_eq!(format!("{message:?}"), format!("{changed:?}"));
    assert_eq!(format!("{message:#?}"), format!("{changed:#?}"));
}

#[test]
fn each_link_has_to_deliver_the_keys_itself() {
    let mut first = LinkKeys::default();
    let mut second = LinkKeys::default();
    let mut reader = LinkKeys::default();
    let full = word();
    let mut outgoing = full.clone();
    first.shorten(&mut outgoing);
    // The unsent word was replaced in the watch channel.
    first.shorten(&mut outgoing);
    assert_eq!(outgoing, full);
    first.delivered(&mut outgoing).unwrap();
    reader.delivered(&mut outgoing).unwrap();
    first.shorten(&mut outgoing);
    assert_ne!(outgoing, full);
    assert!(
        !Message::State(outgoing.clone())
            .encode()
            .unwrap()
            .windows(32)
            .any(|b| b == [42; 32] || b == [33; 32])
    );
    assert!(second.delivered(&mut outgoing).is_err());
    reader.delivered(&mut outgoing).unwrap();
    assert_eq!(outgoing, full);
    for change in 0..3 {
        let mut changed = full.clone();
        let via = changed.here.as_mut().unwrap().via.as_mut().unwrap();
        match change {
            0 => via.route.number -= 1,
            1 => via.epoch -= 1,
            _ => via.route.stream -= 1,
        }
        let mut copy = changed.clone();
        first.shorten(&mut copy);
        assert_eq!(
            copy.here.as_ref().unwrap().via,
            changed.here.as_ref().unwrap().via
        );
        reader.delivered(&mut copy).unwrap();
        assert_eq!(copy, changed);
    }
}

#[hegel::test(test_cases = 200)]
fn only_the_current_two_consents_count(tc: TestCase) {
    let mut table = Server::default();
    let mut conn = [1, 2, 3, 4].map(|i| table.connect(id(i)).0);
    let mut willing = [false; 3];
    let mut given = [false; 3];
    let source = Source {
        giver: id(1),
        route: route(),
    };
    for number in 1..=36 {
        let i = tc.draw(gs::integers::<usize>().max_value(2));
        let event = tc.draw(gs::integers::<usize>().max_value(5));
        match event {
            0 | 1 => {
                given[i] = event == 0;
                let viewers = (0..3)
                    .filter(|&j| given[j])
                    .map(|j| conn[j + 1].device)
                    .collect();
                table.tell(
                    conn[0],
                    number,
                    Tells {
                        gives: BTreeMap::from([(route(), viewers)]),
                        ..Tells::default()
                    },
                );
            }
            2 | 3 => {
                willing[i] = event == 2;
                table.tell(
                    conn[i + 1],
                    number,
                    Tells {
                        takes: willing[i].then_some(source).into_iter().collect(),
                        ..Tells::default()
                    },
                );
            }
            _ => {
                let j = if event == 4 { 0 } else { i + 1 };
                if j == 0 {
                    given.fill(false)
                } else {
                    willing[i] = false
                }
                let old = conn[j];
                let (new, replaced) = table.connect(old.device);
                assert_eq!(replaced, Some(old));
                conn[j] = new;
                table.tell(
                    old,
                    number + 1,
                    Tells {
                        takes: BTreeSet::from([source]),
                        ..Tells::default()
                    },
                );
                table.end(old);
                assert!(table.carries(old).is_none());
                assert!(table.recipients(old, route(), number, 0).is_none());
            }
        }
        let sends = table
            .recipients(conn[0], route(), number, 123)
            .cloned()
            .unwrap_or_default();
        let report = table.carries(conn[0]).unwrap();
        for j in 0..3 {
            let taker = conn[j + 1];
            let both = given[j] && willing[j];
            assert_eq!(sends.contains(&taker), both);
            let status = if both { Status::Flows } else { Status::Pending };
            assert_eq!(
                report
                    .gives
                    .get(&route())
                    .and_then(|g| g.get(&taker.device))
                    .copied(),
                given[j].then_some(status)
            );
            let report = table.carries(taker).unwrap();
            assert!(report.gives.is_empty());
            assert_eq!(
                report.takes.get(&source).copied(),
                willing[j].then_some(status)
            );
        }
    }
}

#[test]
fn full_and_excess_rate_are_explicit_refusals() {
    let mut table = Server::default();
    let giver = table.connect(id(0)).0;
    let source = Source {
        giver: id(0),
        route: route(),
    };
    let gives = BTreeMap::from([(route(), (1..=25).map(id).collect())]);
    table.tell(
        giver,
        1,
        Tells {
            gives,
            ..Tells::default()
        },
    );
    let mut viewers = vec![];
    for i in (1..=25).rev() {
        let c = table.connect(id(i)).0;
        table.tell(
            c,
            1,
            Tells {
                takes: BTreeSet::from([source]),
                ..Tells::default()
            },
        );
        viewers.push(c);
    }
    let last = viewers[24];
    assert_eq!(table.carries(last).unwrap().takes[&source], Status::Full);
    assert_eq!(
        table
            .recipients(giver, route(), 1, 1_500_000)
            .unwrap()
            .len(),
        24
    );
    table.end(viewers[0]);
    assert_eq!(table.carries(last).unwrap().takes[&source], Status::Flows);
    assert!(table.recipients(giver, route(), 101, 150_000).is_some());
    assert!(table.recipients(giver, route(), 101, 1).is_none());
    assert_eq!(table.carries(last).unwrap().takes[&source], Status::TooFast);
    assert!(table.recipients(giver, route(), 9000, 1).is_none());
    table.end(giver);
    assert_eq!(table.carries(last).unwrap().takes[&source], Status::Pending);
}

#[derive(Default)]
struct Rights(BTreeSet<DeviceId>);

impl Access for Rights {
    fn may(&self, d: DeviceId, _: AudienceId) -> bool {
        !self.0.contains(&d)
    }
    fn person(&self, d: DeviceId) -> Option<MemberId> {
        Some(MemberId::from_bytes(*d.as_bytes()))
    }
}

fn link(local: u8, peer: u8) -> Handle {
    Keeper::new(id(local), network(), [0; 16])
        .admit(id(peer), 0)
        .unwrap()
}

struct Call {
    rights: Rights,
    live: Live,
    number: u64,
    spare: u8,
}

impl Call {
    fn new(local: u8) -> Self {
        let mut call = Self {
            rights: Rights::default(),
            live: Live::new(
                id(local),
                Relayed::Light,
                Duration::ZERO,
                Way::Hold,
                false,
                0,
            )
            .with_forwarder(1, keys(1)),
            number: 0,
            spare: 1,
        };
        call.step(Event::Join {
            place: chat(0).into(),
            now_ms: 7,
            now_us: 0,
        });
        call
    }
    fn share() -> Self {
        let mut call = Self::new(0);
        call.step(Event::Share);
        call.step(Event::Picked {
            stream: 1,
            size: Some((400, 300)),
        });
        call
    }
    fn step(&mut self, event: Event) {
        self.live.step(&self.rights, Duration::ZERO, event);
        if self.wanted().forward.need_keys {
            self.spare += 1;
            self.live.refill(keys(self.spare));
        }
    }
    fn change(&mut self, change: Change) {
        self.step(Event::Forward(change));
    }
    fn wanted(&self) -> Wanted {
        self.live.wanted(&self.rights)
    }
    fn viewer(&mut self, i: u8, capable: bool, path: Path, house: bool, over: Option<Epoch>) {
        let handle = link(0, i);
        self.step(Event::LinkUp(handle, 1));
        self.change(Change::Path(handle, path, house));
        self.number += 1;
        let here = Here {
            number: 9,
            audience: Some(chat(0)),
            mic: false,
            muted: false,
            offer: None,
            watching: Some((id(0), 1)),
            film: None,
            forward: capable.then_some(true),
            voices: None,
            speaking: None,
            ready: None,
            via: None,
            over: over.map(Box::new),
        };
        self.step(Event::Heard(
            handle,
            Told {
                number: self.number,
                here: Some(here),
            },
        ));
    }
    fn connect(&mut self) -> Epoch {
        self.connect_at(0)
    }
    fn connect_at(&mut self, group: u64) -> Epoch {
        let (route, _) = self.wanted().forward.dial.unwrap();
        self.change(Change::Connected { route, group });
        Epoch {
            route,
            number: self.wanted().forward.upload.unwrap().1.epoch,
        }
    }
    fn group(&mut self, epoch: Epoch, group: u64) {
        self.start(epoch, group, true);
    }
    fn start(&mut self, epoch: Epoch, group: u64, regular: bool) {
        self.change(Change::Group {
            epoch,
            group,
            regular,
            now_ms: 100,
            jitter: 0,
        });
    }
    fn send(&self, to: &mut Self) {
        let here = self.wanted().tell[&link(0, 1)].clone();
        to.step(Event::Heard(link(1, 0), self.live.say(here)));
    }
}

#[test]
fn the_old_app_waits_for_the_first_server_picture() {
    let mut c = Call::share();
    for i in 1..=3 {
        c.viewer(i, true, Path::Direct, true, None);
    }
    assert!(c.wanted().forward.dial.is_none());
    c.viewer(4, false, Path::Direct, true, None);
    let epoch = c.connect();
    let old = link(0, 4);
    let before = c.wanted();
    assert_eq!(before.pictures.len(), 3);
    assert!(!before.pictures.contains(&old));
    assert!(before.tell[&old].as_ref().unwrap().via.is_none());
    let moved = before.forward.upload.unwrap().0.viewers;
    assert_eq!(moved, BTreeSet::from([id(3)]));
    c.change(Change::Flows(epoch, moved.clone()));
    c.viewer(3, true, Path::Direct, true, Some(epoch));
    let after = c.wanted();
    assert!(after.pictures.contains(&old));
    assert!(!after.pictures.contains(&link(0, 3)));
    c.step(Event::LinkDown(old));
    assert_eq!(c.wanted().forward.upload.unwrap().0.viewers, moved);
}

#[test]
fn a_lost_pair_resumes_the_link_before_the_viewers_next_word() {
    let mut c = Call::share();
    let viewer = link(0, 1);
    c.viewer(1, true, Path::OwnRelay, false, None);
    let epoch = c.connect();
    c.change(Change::Flows(epoch, BTreeSet::from([id(1)])));
    c.viewer(1, true, Path::OwnRelay, false, Some(epoch));
    assert!(c.wanted().pictures.is_empty());

    // The server can notice the disconnect before the viewer does.
    c.change(Change::Flows(epoch, BTreeSet::new()));
    assert!(c.wanted().pictures.contains(&viewer));
    assert_eq!(c.wanted().quality, Some(Quality::Light));
    for group in 2..=5 {
        c.group(epoch, group);
    }
    assert_eq!(c.wanted().forward.dial.unwrap().0, epoch.route);
    c.viewer(1, true, Path::OwnRelay, false, None);
    c.change(Change::Flows(epoch, BTreeSet::from([id(1)])));
    assert!(c.wanted().pictures.contains(&viewer));
    c.viewer(1, true, Path::OwnRelay, false, Some(epoch));
    assert!(c.wanted().pictures.is_empty());
}

#[test]
fn a_lost_server_restarts_the_link_and_changes_route_before_retrying() {
    let mut c = Call::share();
    c.viewer(1, true, Path::OwnRelay, false, None);
    let first = c.connect();
    assert_eq!(first.route.server, 1);
    c.viewer(1, true, Path::OwnRelay, false, Some(first));
    // The Link can win the race with the server's first report.
    assert!(c.wanted().pictures.contains(&link(0, 1)));
    c.change(Change::Flows(first, BTreeSet::from([id(1)])));
    assert!(c.wanted().pictures.is_empty());
    let fail = |route| Change::Failed {
        route,
        now_ms: 100,
        jitter: 0,
    };
    c.change(fail(first.route));
    let w = c.wanted();
    assert!(w.forward.upload.is_none());
    assert_eq!(w.quality, Some(Quality::Light));
    let (next, due) = w.forward.dial.unwrap();
    assert_ne!(next.server, first.route.server);
    assert_eq!(due, 100);
    c.change(Change::Connected {
        route: first.route,
        group: 99,
    });
    assert_eq!(c.wanted(), w);
    c.change(fail(next));
    let (again, due) = c.wanted().forward.dial.unwrap();
    assert_eq!(due, 1100);
    assert_eq!(again.server, first.route.server);
    assert_ne!(again.number, first.route.number);
    c.connect();
    assert_eq!(c.wanted().pictures.len(), 1);
    c.step(Event::Path(link(0, 1), Path::PublicRelay));
    assert!(c.wanted().pictures.is_empty());
    c.step(Event::StopShare);
    assert_eq!(c.wanted().forward, Plan::default());
}

#[test]
fn a_pair_starting_at_the_end_of_a_group_has_time_for_the_next() {
    for (current, late) in [(20, false), (20, true), (25, false), (25, true)] {
        let mut giver = Call::share();
        giver.viewer(1, true, Path::OwnRelay, false, None);
        let first = giver.connect_at(20);
        // Starts forced before pairing change the encoder's group number
        // but do not advance the group published on the Link.
        for group in 21..=current {
            giver.start(first, group, false);
        }
        let mut taker = Call::new(1);
        let from = link(1, 0);
        taker.step(Event::LinkUp(from, 1));
        giver.send(&mut taker);
        taker.step(Event::Watch {
            device: id(0),
            stream: 1,
        });
        let source = taker.wanted().forward.take.unwrap().0;
        taker.change(Change::Pair {
            source,
            connection: 1,
            status: Status::Flows,
        });
        giver.group(first, current + 1);
        giver.send(&mut taker);
        // An unchanged word does not use another group's time.
        giver.send(&mut taker);
        if late {
            giver.group(first, current + 2);
            giver.send(&mut taker);
        }
        taker.change(Change::Opened {
            source,
            connection: 1,
            epoch: first.number,
            group: current + 1,
        });
        let over = taker.wanted().tell[&from]
            .as_ref()
            .unwrap()
            .over
            .as_deref()
            .copied();
        assert_eq!(over, (!late).then_some(first));
        if late {
            giver.viewer(2, true, Path::Direct, false, None);
            let next = giver.connect();
            for group in current + 3..=current + 5 {
                giver.start(next, group, false);
            }
            giver.send(&mut taker);
            giver.group(next, current + 6);
            giver.send(&mut taker);
            taker.change(Change::Opened {
                source,
                connection: 1,
                epoch: next.number,
                group: current + 6,
            });
            assert_eq!(
                taker.wanted().tell[&from].as_ref().unwrap().over.as_deref(),
                Some(&next)
            );
        }
    }
}

#[test]
fn two_groups_behind_needs_a_new_epoch_or_connection() {
    let mut giver = Call::share();
    giver.viewer(1, true, Path::OwnRelay, false, None);
    let first = giver.connect();
    let mut taker = Call::new(1);
    let link = link(1, 0);
    taker.step(Event::LinkUp(link, 1));
    giver.send(&mut taker);
    taker.step(Event::Watch {
        device: id(0),
        stream: 1,
    });
    let source = taker.wanted().forward.take.unwrap().0;
    let over = |t: &Call| {
        t.wanted().tell[&link]
            .as_ref()
            .unwrap()
            .over
            .as_deref()
            .copied()
    };
    let pair = |connection, status| Change::Pair {
        source,
        connection,
        status,
    };
    let opened = |connection, epoch: Epoch, group| Change::Opened {
        source,
        connection,
        epoch: epoch.number,
        group,
    };
    taker.change(pair(1, Status::Pending));
    giver.group(first, 12);
    giver.send(&mut taker);
    assert_eq!(over(&taker), None);
    taker.change(pair(1, Status::Flows));
    // The direct copy won the race to the decoder.
    taker.step(Event::Pictures {
        device: id(0),
        stream: 1,
        state: Pictures::Playing,
    });
    taker.change(opened(1, first, 12));
    assert_eq!(over(&taker), Some(first));
    giver.group(first, 13);
    giver.send(&mut taker);
    assert_eq!(over(&taker), Some(first));
    giver.group(first, 14);
    giver.send(&mut taker);
    taker.change(opened(1, first, 14));
    assert_eq!(over(&taker), None);
    taker.change(Change::Disconnected(1));
    taker.change(pair(1, Status::Flows));
    taker.change(opened(1, first, 14));
    assert_eq!(over(&taker), None);
    taker.change(pair(2, Status::Flows));
    taker.change(opened(2, first, 15));
    assert_eq!(over(&taker), Some(first));
    giver.viewer(2, true, Path::Direct, false, None);
    let next = giver.connect();
    giver.send(&mut taker);
    taker.change(opened(2, first, 99));
    assert_eq!(over(&taker), Some(first));
    taker.change(opened(2, next, 16));
    assert_eq!(over(&taker), Some(next));
    taker.change(pair(2, Status::TooFast));
    assert_eq!(over(&taker), None);
    taker.step(Event::StopWatching);
    assert!(taker.wanted().forward.take.is_none());
}

#[hegel::test(test_cases = 120)]
fn house_estimates_never_cost_a_place(tc: TestCase) {
    let mut c = Call::share();
    let n = tc.draw(gs::integers::<u8>().min_value(4).max_value(27));
    for i in 1..=n {
        c.viewer(i, true, Path::Direct, tc.draw(gs::booleans()), None);
    }
    let epoch = c.connect();
    let w = c.wanted();
    let (give, _) = w.forward.upload.unwrap();
    assert!(give.viewers.len() <= 24);
    c.change(Change::Flows(epoch, give.viewers.clone()));
    for i in 1..=n {
        let here = w.tell[&link(0, i)].as_ref().unwrap();
        assert_eq!(here.via.is_some(), give.viewers.contains(&id(i)));
    }
    for i in 1..=n {
        if give.viewers.contains(&id(i)) {
            c.viewer(i, true, Path::Direct, false, Some(epoch));
        }
    }
    let w = c.wanted();
    let (give, _) = w.forward.upload.unwrap();
    assert!(w.pictures.len() <= 3);
    assert_eq!(give.viewers.len() + w.pictures.len(), usize::from(n));
    let leave = *give.viewers.first().unwrap();
    c.rights.0.insert(leave);
    c.step(Event::AccessChanged);
    let w = c.wanted();
    if let Some((give, via)) = w.forward.upload {
        assert_ne!(via.epoch, epoch.number);
        assert_ne!(via.keys, Some(keys(1)));
        assert!(!give.viewers.contains(&leave));
    }
    for (h, here) in w.tell {
        if h.peer == leave {
            assert!(here.is_none());
        }
        if let Some(via) = here.and_then(|h| h.via) {
            assert_ne!(via.keys, Some(keys(1)));
        }
    }
}

/// Exercise complete words, including an older word arriving on the other
/// Link. No state retained by a Link may overrule the newest live state.
#[hegel::test(test_cases = 160)]
fn recovery_by_the_first_good_group(tc: TestCase) {
    let mut giver = Call::share();
    let mut taker = Call::new(1);
    let from = link(1, 0);
    let mut keeper = Keeper::new(id(1), network(), [0; 16]);
    keeper.admit(id(3), 0).unwrap();
    let other = keeper.admit(id(0), 0).unwrap();
    assert_ne!(other, from);
    for h in [from, other] {
        taker.step(Event::LinkUp(h, 1));
    }
    giver.viewer(1, true, Path::OwnRelay, false, None);
    let mut epoch = giver.connect();
    giver.send(&mut taker);
    taker.step(Event::Watch {
        device: id(0),
        stream: 1,
    });
    let mut group = 0;
    let mut old = None;
    for (connection, turn) in (1..).zip(2..12) {
        let event = tc.draw(gs::integers::<u8>().max_value(3));
        match event {
            0 => {
                giver.change(Change::Failed {
                    route: epoch.route,
                    now_ms: 0,
                    jitter: 0,
                });
                // New viewers on direct Links never confirmed in this
                // history. They keep their places when the server fails.
                let fallback = giver.wanted();
                if fallback.pictures.contains(&link(0, 1)) {
                    assert_eq!(fallback.quality, Some(Quality::Light));
                } else {
                    assert_eq!(fallback.pictures.len(), MAX_VIEWERS);
                    assert_eq!(fallback.quality, Some(Quality::Normal));
                }
                epoch = giver.connect_at(group);
            }
            1 => {
                giver.viewer(turn, true, Path::Direct, false, None);
                epoch = giver.connect_at(group);
            }
            2 => {
                giver.group(epoch, group + 2);
                group += 2;
                giver.send(&mut taker);
                assert!(taker.wanted().tell[&from].as_ref().unwrap().over.is_none());
            }
            _ => {}
        }
        taker.change(Change::Disconnected(connection - 1));
        giver.send(&mut taker);
        if let Some(late) = old.take() {
            taker.step(Event::Heard(other, late));
        }
        let source = Source {
            giver: id(0),
            route: epoch.route,
        };
        assert_eq!(taker.wanted().forward.take.unwrap().0, source);
        giver.change(Change::Flows(epoch, BTreeSet::from([id(1)])));
        taker.change(Change::Pair {
            source,
            connection,
            status: Status::Flows,
        });
        group += 1;
        let before = giver.wanted().tell[&link(0, 1)].clone();
        old = Some(giver.live.say(before));
        let opened = Change::Opened {
            source,
            connection,
            epoch: epoch.number,
            group,
        };
        let early = tc.draw(gs::booleans());
        if early {
            taker.change(opened.clone());
        }
        giver.group(epoch, group);
        giver.send(&mut taker);
        if !early {
            taker.change(opened);
        }
        let answer = taker.wanted().tell[&from].clone();
        assert_eq!(answer.as_ref().unwrap().over.as_deref(), Some(&epoch));
        giver.step(Event::Heard(link(0, 1), taker.live.say(answer)));
        assert!(!giver.wanted().pictures.contains(&link(0, 1)));
        assert!(
            giver
                .wanted()
                .forward
                .upload
                .unwrap()
                .0
                .viewers
                .contains(&id(1))
        );
    }
}

#[hegel::test(test_cases = 80)]
fn rekeying_keeps_the_confirmed_path(tc: TestCase) {
    let mut giver = Call::share();
    giver.viewer(1, true, Path::OwnRelay, false, None);
    let epoch = giver.connect();
    giver.change(Change::Flows(epoch, BTreeSet::from([id(1)])));
    let mut taker = Call::new(1);
    let from = link(1, 0);
    taker.step(Event::LinkUp(from, 1));
    giver.send(&mut taker);
    taker.step(Event::Watch {
        device: id(0),
        stream: 1,
    });
    let source = Source {
        giver: id(0),
        route: epoch.route,
    };
    taker.change(Change::Pair {
        source,
        connection: 1,
        status: Status::Flows,
    });
    taker.change(Change::Opened {
        source,
        connection: 1,
        epoch: epoch.number,
        group: 1,
    });
    giver.viewer(1, true, Path::OwnRelay, false, Some(epoch));
    let mut present = BTreeSet::new();
    let mut group = 1;
    let mut confirmed = epoch;
    for _ in 0..30 {
        let i = tc.draw(gs::integers::<u8>().min_value(2).max_value(8));
        if present.insert(i) {
            giver.viewer(i, true, Path::Direct, false, None);
        } else {
            present.remove(&i);
            giver.step(Event::LinkDown(link(0, i)));
        }
        let (give, via) = giver.wanted().forward.upload.unwrap();
        let current = Epoch {
            route: via.route,
            number: via.epoch,
        };
        giver.change(Change::Flows(current, give.viewers));
        // A join, new keys and pairing can all force a group before
        // any picture gets through. The note wins every race here.
        for _ in 0..if present.contains(&i) { 3 } else { 1 } {
            group += 1;
            giver.start(current, group, false);
            let w = giver.wanted();
            assert_eq!(w.forward.dial.unwrap().0, epoch.route);
            assert!(!w.pictures.contains(&link(0, 1)));
            assert_eq!(w.quality, Some(Quality::Normal));
            assert!(w.tell[&link(0, 1)].as_ref().unwrap().via.is_some());
            giver.send(&mut taker);
            assert_eq!(
                taker.wanted().tell[&from].as_ref().unwrap().over.as_deref(),
                Some(&confirmed)
            );
        }
        taker.change(Change::Opened {
            source,
            connection: 1,
            epoch: current.number,
            group,
        });
        confirmed = current;
        giver.viewer(1, true, Path::OwnRelay, false, Some(confirmed));
        group += 1;
        giver.group(current, group);
        giver.send(&mut taker);
        assert_eq!(
            taker.wanted().tell[&from].as_ref().unwrap().over.as_deref(),
            Some(&confirmed)
        );
    }
}

#[test]
fn three_groups_without_any_confirmation_switch_the_server() {
    let mut c = Call::share();
    c.viewer(1, true, Path::Direct, false, None);
    c.viewer(2, true, Path::Direct, false, None);
    let first = c.connect();
    c.group(first, 9); // Pending pairs do not count.
    let viewers = BTreeSet::from([id(1), id(2)]);
    c.change(Change::Flows(first, viewers.clone()));
    for group in 10..=14 {
        c.start(first, group, false);
    }
    assert_eq!(c.wanted().forward.dial.unwrap().0, first.route);
    c.viewer(1, true, Path::Direct, false, Some(first));
    c.group(first, 15);
    c.group(first, 16);
    c.group(first, 17);
    assert_eq!(c.wanted().forward.dial.unwrap().0, first.route);
    c.viewer(1, true, Path::Direct, false, None);
    c.group(first, 18);
    c.viewer(3, true, Path::Direct, false, None);
    let current = c.connect();
    c.change(Change::Flows(current, viewers.clone()));
    for group in 19..=21 {
        c.start(current, group, false);
    }
    c.group(current, 22);
    assert_eq!(c.wanted().forward.dial.unwrap().0, first.route);
    c.group(current, 23);
    let (other, due) = c.wanted().forward.dial.unwrap();
    assert_ne!(other.server, first.route.server);
    assert_eq!(due, 100);
    assert!(c.wanted().forward.upload.is_none());
    assert_eq!(c.wanted().pictures.len(), 3);
    let next = c.connect();
    c.change(Change::Flows(next, viewers));
    c.group(first, 99);
    assert_eq!(c.wanted().forward.dial.unwrap().0, other);
    for group in 24..=26 {
        c.group(next, group);
    }
    assert_eq!(c.wanted().forward.dial.unwrap().1, 1100);
}

#[test]
fn the_groups_sent_before_dialling_are_not_missing() {
    let mut c = Call::share();
    c.viewer(1, true, Path::OwnRelay, false, None);
    let epoch = c.connect_at(40);
    assert_eq!(c.wanted().forward.upload.unwrap().1.group, 39);
    c.change(Change::Flows(epoch, BTreeSet::from([id(1)])));
    c.group(epoch, 41);
    c.group(epoch, 41);
    c.group(epoch, 41);
    assert_eq!(c.wanted().forward.dial.unwrap().0, epoch.route);
    c.group(epoch, 42);
    c.group(epoch, 43);
    assert_ne!(c.wanted().forward.dial.unwrap().0, epoch.route);
}

#[test]
fn a_returning_viewer_must_confirm_again() {
    let mut c = Call::share();
    c.viewer(1, true, Path::OwnRelay, false, None);
    c.viewer(2, true, Path::Direct, false, None);
    let first = c.connect();
    c.change(Change::Flows(first, BTreeSet::from([id(1)])));
    c.viewer(1, true, Path::OwnRelay, false, Some(first));
    assert!(!c.wanted().pictures.contains(&link(0, 1)));
    c.step(Event::LinkDown(link(0, 1)));
    c.viewer(1, true, Path::OwnRelay, false, Some(first));
    let current = c.connect();
    c.change(Change::Flows(current, BTreeSet::from([id(1)])));
    let w = c.wanted();
    assert!(w.pictures.contains(&link(0, 1)));
    let (_, via) = w.forward.upload.unwrap();
    assert_eq!(via.route, first.route);
    assert!(via.epoch > first.number);
}

#[test]
fn a_fourth_viewer_is_waiting_on_the_first_dial() {
    let mut c = Call::share();
    for d in 2..=4 {
        c.viewer(d, false, Path::Direct, true, None);
    }
    c.viewer(1, true, Path::Direct, true, None);
    let mut t = Call::new(1);
    let from = link(1, 0);
    t.step(Event::LinkUp(from, 1));
    t.step(Event::Path(from, Path::Direct));
    c.send(&mut t);
    t.step(Event::Watch {
        device: id(0),
        stream: 1,
    });
    assert_eq!(
        t.live.tile(&t.rights, id(0)),
        Some(Tile::Watching(Pictures::Waiting))
    );
    let route = c.wanted().forward.dial.unwrap().0;
    c.change(Change::Failed {
        route,
        now_ms: 0,
        jitter: 0,
    });
    c.send(&mut t);
    assert_eq!(t.live.tile(&t.rights, id(0)), Some(Tile::Full));
}

#[test]
fn only_authentic_packets_advance_the_receive_window() {
    let via = Via {
        route: route(),
        epoch: 1,
        group: 0,
        keys: Some(keys(9)),
    };
    let mut seal = Sealer::new(id(1), &via).unwrap();
    let mut open = Opener::new(id(1), &via).unwrap();
    let first = seal.header(5);
    let raw = seal.seal(5, 0, b"private picture").unwrap();
    assert_eq!(Media::split(&first.encode()), Some((first, &[][..])));
    assert_eq!(raw.len(), 4 + Media::OVERHEAD + 15);
    assert!(!raw.windows(15).any(|w| w == b"private picture"));
    for i in 4..raw.len() {
        let mut bad = raw.clone();
        bad[i] ^= 1;
        assert!(open.open(first, 0, &mut bad[4..]).is_none());
    }
    for i in 0..Media::LEN {
        let mut bad = first.encode();
        bad[i] ^= 1;
        let (wrong, _) = Media::split(&bad).unwrap();
        assert!(open.open(wrong, 0, &mut raw.clone()[4..]).is_none());
    }
    assert!(open.open(first, 1, &mut raw.clone()[4..]).is_none());
    let sound = seal.seal(0, 0, b"app").unwrap();
    let (header, packet) = Media::split(&sound).unwrap();
    assert_eq!(
        open.open(header, 0, &mut packet.to_vec()),
        Some(&b"app"[..])
    );
    assert!(open.open(header, 0, &mut packet.to_vec()).is_none());
    // Sound can overtake a keyframe on a slow reliable stream. Neither
    // track can push the other out of its replay window.
    for _ in 0..80 {
        let sound = seal.seal(0, 0, b"app").unwrap();
        let (header, packet) = Media::split(&sound).unwrap();
        assert!(open.open(header, 0, &mut packet.to_vec()).is_some());
    }
    assert_eq!(
        open.open(first, 0, &mut raw.clone()[4..]),
        Some(&b"private picture"[..])
    );
    assert!(open.open(first, 0, &mut raw.clone()[4..]).is_none());
    let mut fresh = Opener::new(
        id(1),
        &Via {
            keys: Some(keys(10)),
            ..via
        },
    )
    .unwrap();
    assert!(fresh.open(first, 0, &mut raw.clone()[4..]).is_none());
    let mut old = seal.seal(5, 1, b"delayed").unwrap();
    for n in 2..=65 {
        let mut next = seal.seal(5, n, b"next").unwrap();
        assert!(open.open(first, n, &mut next[4..]).is_some());
    }
    assert!(open.open(first, 1, &mut old[4..]).is_none());
}

#[test]
fn declarations_are_bounded_in_both_directions_on_the_wire() {
    use lalia_proto::link::FrameError;
    let source = Source {
        giver: id(0),
        route: route(),
    };
    let sources = |n: u8| {
        (1..=n)
            .map(|i| Source {
                giver: id(i),
                ..source
            })
            .collect::<Vec<_>>()
    };
    let gives = |n: u8| {
        (1..=n)
            .map(|i| {
                (
                    Route {
                        number: u64::from(i),
                        ..route()
                    },
                    (1..=64).map(id).collect(),
                )
            })
            .collect()
    };
    let tells = Tells {
        gives: gives(4),
        takes: sources(64).into_iter().collect(),
    };
    let mut table = Server::default();
    let a = table.connect(id(0)).0;
    table.tell(a, u64::MAX, tells.clone());
    let carries = table.carries(a).unwrap();
    let sent = tells.encode(u64::MAX).unwrap();
    let answer = carries.encode().unwrap();
    for raw in [&sent, &answer] {
        assert_eq!(
            control_length(raw[..4].try_into().unwrap()).unwrap(),
            raw.len() - 4
        );
    }
    assert_eq!(Tells::decode(&sent[4..]).unwrap(), (u64::MAX, tells));
    assert_eq!(Carries::decode(&answer[4..]).unwrap(), carries);
    assert!(control_length(u32::MAX.to_be_bytes()).is_err());
    assert!(control_length([0; 4]).is_err());
    assert!(Tells::decode(&sent[4..sent.len() - 1]).is_err());
    assert!(Carries::decode(&answer[4..answer.len() - 1]).is_err());
    let raw = |gives: BTreeMap<Route, BTreeSet<DeviceId>>, takes: Vec<Source>| {
        let mut out = minicbor::Encoder::new(Vec::new());
        out.map(4)
            .unwrap()
            .u8(0)
            .unwrap()
            .u8(1)
            .unwrap()
            .u8(1)
            .unwrap()
            .encode(gives)
            .unwrap()
            .u8(2)
            .unwrap()
            .encode(takes)
            .unwrap()
            .u8(99)
            .unwrap()
            .bool(false)
            .unwrap();
        out.into_writer()
    };
    assert!(Tells::decode(&raw(gives(1), sources(1))).is_ok());
    for body in [
        raw(gives(5), vec![]),
        raw(gives(0), sources(65)),
        raw(
            BTreeMap::from([(route(), (1..=65).map(id).collect())]),
            vec![],
        ),
    ] {
        assert_eq!(Tells::decode(&body), Err(FrameError::TooLarge));
    }
    assert_eq!(
        Tells::decode(&raw(gives(1), vec![source, source])),
        Err(FrameError::Malformed)
    );
}

#[test]
fn several_streams_share_credit_and_have_separate_consent() {
    let mut server = Server::default();
    let a = server.connect(id(1)).0;
    let b = server.connect(id(2)).0;
    let source = |stream| Source {
        giver: a.device,
        route: Route {
            stream: stream + 1,
            ..route()
        },
    };
    let tells = |streams: u64, n: u8| Tells {
        gives: (0..streams)
            .map(|i| (source(i).route, (2..=n + 1).map(id).collect()))
            .collect(),
        takes: BTreeSet::new(),
    };
    let take = |n| Tells {
        takes: (0..n).map(source).collect(),
        ..Tells::default()
    };
    assert_eq!(server.tell(a, 1, tells(4, 64)), Declaration::Applied);
    assert_eq!(server.tell(b, 1, take(64)), Declaration::Applied);
    assert!(!tells(5, 1).fits());
    assert!(!tells(1, 65).fits());
    assert!(!take(65).fits());
    assert_eq!(server.tell(b, 2, take(1)), Declaration::Applied);
    assert_eq!(server.tell(b, 1, take(4)), Declaration::Stale);
    assert_eq!(
        server.carries(a).unwrap().gives[&source(1).route][&b.device],
        Status::Pending
    );
    assert_eq!(
        server.recipients(a, source(0).route, 0, 1_000_000),
        Some(&BTreeSet::from([b]))
    );
    assert_eq!(
        server.recipients(a, source(1).route, 0, 500_000),
        Some(&BTreeSet::new())
    );
    assert!(server.recipients(a, source(2).route, 0, 1).is_none());
    assert_eq!(
        server.carries(b).unwrap().takes[&source(0)],
        Status::TooFast
    );
    assert_eq!(server.tell(b, 3, take(65)), Declaration::TooLarge);
    assert!(server.carries(b).is_none());
    assert_eq!(
        server.carries(a).unwrap().gives[&source(0).route][&b.device],
        Status::Pending
    );
}

#[test]
fn a_burst_of_pictures_cannot_silence_a_speaker_who_is_also_listening() {
    let mut server = Server::default();
    let a = server.connect(id(1)).0;
    let b = server.connect(id(2)).0;
    let voice = Route {
        stream: 0,
        ..route()
    };
    let picture = route();
    let listeners: BTreeSet<_> = (2..=65).map(id).collect();
    let incoming = Source {
        giver: b.device,
        route: voice,
    };
    let outgoing = Source {
        giver: a.device,
        route: voice,
    };
    server.tell(
        a,
        1,
        Tells {
            gives: [(picture, listeners.clone()), (voice, listeners)].into(),
            takes: [incoming].into(),
        },
    );
    for i in 2..=65 {
        let peer = if i == 2 { b } else { server.connect(id(i)).0 };
        server.tell(
            peer,
            1,
            Tells {
                gives: [(voice, [a.device].into())].into(),
                takes: [
                    outgoing,
                    Source {
                        giver: a.device,
                        route: picture,
                    },
                ]
                .into(),
            },
        );
    }
    assert_eq!(server.recipients(a, voice, 0, 190).unwrap().len(), 64);
    assert_eq!(
        server.recipients(a, picture, 0, 1_500_000).unwrap().len(),
        24
    );
    assert!(server.recipients(a, picture, 0, 1).is_none());
    let report = server.carries(a).unwrap();
    assert_eq!(report.gives[&picture][&b.device], Status::TooFast);
    assert_eq!(report.gives[&voice][&b.device], Status::Flows);
    assert_eq!(report.takes[&incoming], Status::Flows);
    assert_eq!(server.recipients(b, voice, 1, 190).unwrap(), &[a].into());
    assert!(server.recipients(a, voice, 1, 191).is_none());
    for _ in 1..84 {
        assert_eq!(server.recipients(a, voice, 1, 190).unwrap().len(), 64);
    }
    assert!(server.recipients(a, voice, 1, 190).is_none());
    assert_eq!(server.recipients(a, voice, 21, 190).unwrap().len(), 64);
    assert!(server.recipients(a, picture, 21, 1).is_none());
}

#[hegel::test(test_cases = 100)]
fn overload_preserves_voice_and_ends_the_newest_picture_first(tc: TestCase) {
    let mut table = Server::default();
    let give = [1, 2, 3, 4].map(|i| table.connect(id(i)).0);
    let voice = Route {
        stream: 0,
        ..route()
    };
    let picture = route();
    let listeners: BTreeSet<_> = (5..=45).map(|i| table.connect(id(i)).0).collect();
    let viewers: BTreeSet<_> = listeners.iter().map(|c| c.device).collect();
    for sender in give {
        table.tell(
            sender,
            1,
            Tells {
                gives: [(picture, viewers.clone()), (voice, viewers.clone())].into(),
                ..Tells::default()
            },
        );
    }
    let mut order: Vec<_> = listeners.iter().copied().collect();
    let take = |i: usize| Tells {
        takes: [
            Source {
                giver: give[i % 4].device,
                route: picture,
            },
            Source {
                giver: give[0].device,
                route: voice,
            },
        ]
        .into(),
        ..Tells::default()
    };
    for i in 0..40 {
        let j = tc.draw(gs::integers::<usize>().min_value(i).max_value(40));
        order.swap(i, j);
        table.tell(order[i], 1, take(i));
    }
    let status = |table: &Server, i: usize| {
        table.carries(order[i]).unwrap().takes[&Source {
            giver: give[i % 4].device,
            route: picture,
        }]
    };
    // Exactly one second's credit. A new viewer has no space even
    // though none of the individual streams is at its rate or pair limit.
    for sender in give {
        assert_eq!(
            table
                .recipients(sender, picture, 0, 1_250_000)
                .unwrap()
                .len(),
            10
        );
    }
    table.tell(order[40], 1, take(40));
    assert_eq!(status(&table, 40), Status::Full);
    assert_eq!(status(&table, 39), Status::Flows);
    // A repeated declaration must not change an incumbent's age.
    let old = tc.draw(gs::integers::<usize>().max_value(37));
    table.tell(order[old], 2, take(old));
    for step in 0..=10 {
        let now = step * 100;
        if step > 0 {
            for sender in give {
                table.recipients(sender, picture, now, 150_000).unwrap();
            }
        }
        let bytes = tc.draw(gs::integers::<u64>().min_value(100).max_value(190));
        assert_eq!(
            table.recipients(give[0], voice, now, bytes),
            Some(&listeners)
        );
        assert_eq!(table.reports_changed(), step == 0 || step == 10);
        let keep = if step == 10 { 38 } else { 39 };
        for i in 0..=40 {
            assert_eq!(
                status(&table, i),
                if i < keep {
                    Status::Flows
                } else {
                    Status::Full
                }
            );
        }
    }
    table.advance(1999);
    assert_eq!(status(&table, 40), Status::Full);
    table.advance(2000);
    assert!(table.reports_changed());
    for i in 0..=40 {
        assert_eq!(status(&table, i), Status::Flows);
    }
}
