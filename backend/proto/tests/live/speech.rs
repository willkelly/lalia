use super::*;

struct Participant {
    device: u8,
    call: Call,
    voices: Voices,
    spare: u8,
}

impl Participant {
    fn key(device: u8, serial: u8) -> VoiceKey {
        let mut bytes = [serial; 32];
        bytes[0] = device;
        VoiceKey::new(bytes)
    }

    fn new(device: u8) -> Self {
        let mut this = Self {
            device,
            call: Call::new(device),
            voices: Voices::new(id(device), 0, Self::key(device, 1)),
            spare: 1,
        };
        this.step(Event::Talk(true));
        let Mic::Opening(request) = this.call.live.mine().unwrap().mic else {
            panic!("microphone")
        };
        this.step(Event::MicAnswer {
            request,
            open: Ok(()),
        });
        this
    }

    fn step(&mut self, event: Event) {
        if let Event::Forward(change) = &event {
            self.voices.change(change);
        }
        self.call.step(event);
        self.voices.settle(&self.call.live, &self.call.rights);
        if self.voices.needs_key() {
            self.spare += 1;
            self.voices.refill(Self::key(self.device, self.spare));
        }
    }

    fn add(&mut self, other: &Self, path: Path, house: bool) {
        let h = link(self.device, other.device);
        self.step(Event::LinkUp(h, 1));
        self.step(Event::Forward(Change::Path(h, path, house)));
    }

    fn word(&self, to: u8) -> Told {
        let mut here = self.call.wanted().tell[&link(self.device, to)].clone();
        if let Some(h) = &mut here {
            self.voices.tell(id(to), h);
        }
        self.call.live.say(here)
    }

    fn hear(&mut self, other: &Self) {
        self.step(Event::Heard(
            link(self.device, other.device),
            other.word(self.device),
        ));
    }

    fn meet(&mut self, other: &mut Self) {
        self.add(other, Path::OwnRelay, false);
        other.add(self, Path::OwnRelay, false);
        self.hear(other);
        other.hear(self);
    }

    fn route(&self) -> Route {
        self.voices.dial().unwrap().0
    }

    fn connect(&mut self) {
        self.step(Event::Forward(Change::Connected {
            route: self.route(),
            group: 0,
        }));
    }

    fn flows(&mut self, listeners: &[u8]) {
        let route = self.route();
        let report = Carries {
            number: 1,
            gives: [(
                route,
                listeners.iter().map(|&d| (id(d), Status::Flows)).collect(),
            )]
            .into(),
            takes: BTreeMap::new(),
        };
        assert_eq!(self.voices.report(route.server, 1, &report), None);
    }

    fn take(&mut self, other: &Self) {
        self.hear(other);
        let route = other.route();
        let source = Source {
            giver: id(other.device),
            route,
        };
        let mut tells = Tells::default();
        self.voices.declare(route.server, &mut tells);
        assert!(tells.takes.contains(&source));
        let report = Carries {
            number: 1,
            gives: BTreeMap::new(),
            takes: [(source, Status::Flows)].into(),
        };
        assert_eq!(self.voices.report(route.server, 1, &report), None);
    }

    fn send(&mut self, ms: u64) -> Vec<u8> {
        let voice = Voice {
            number: self.call.live.mine().unwrap().number,
            sequence: u32::try_from(ms / 20).unwrap(),
            opus: &[9; 80],
        };
        let packet = self.voices.packet(ms, &voice.encode()).unwrap();
        assert_eq!(packet.len(), 190);
        packet
    }

    fn open(&mut self, packet: &[u8]) -> Option<Option<Progress>> {
        let (header, body) = Media::split(packet)?;
        let (voice, p) = self
            .voices
            .open(1, header, &mut body.to_vec())
            .map(|(v, p)| (v.opus.to_vec(), p))?;
        assert_eq!(voice, [9; 80]);
        Some(p)
    }

    fn receipt(&mut self, from: u8, p: Progress) {
        let raw = p.encode();
        assert_eq!(raw.len(), 42);
        assert_eq!(Progress::decode(&raw), Some(p));
        assert_eq!(Progress::decode(&raw[1..]), None);
        assert_eq!(Progress::decode(&raw[..41]), None);
        assert!(Voice::decode(&raw).is_none());
        self.voices.progress(link(self.device, from), p);
    }

    fn link(&self, d: u8) -> bool {
        self.voices.on_link(id(d))
    }
}

fn pair() -> (Participant, Participant) {
    let (mut a, mut b) = (Participant::new(0), Participant::new(1));
    a.meet(&mut b);
    a.connect();
    b.take(&a);
    a.hear(&b);
    (a, b)
}

// The history runs the real speakers, listeners and both server tables.
// Its ledger records evidence from the wire, not predictions of the routes.
#[derive(Default)]
struct Ledger {
    keys: Vec<(Epoch, VoiceKey, BTreeMap<u8, u64>)>,
    sent: BTreeMap<Route, u64>,
    receipts: BTreeMap<(Route, u8), (Progress, u64)>,
    installed: BTreeSet<(Route, u64, u8)>,
    last: Option<(Epoch, u64)>,
    preparing: Option<(Epoch, u64, u64)>,
    overdue: Option<Epoch>,
}

#[derive(Default)]
struct Coverage {
    added: usize,
    removed: usize,
    late: usize,
    early: usize,
    partial: usize,
}

struct Room<'a> {
    people: Vec<Participant>,
    ledger: Vec<Ledger>,
    old: BTreeSet<u8>,
    notes: BTreeMap<(u8, u8), Told>,
    replies: Vec<(u8, u8, Progress)>,
    delayed: BTreeMap<(u8, u8), Carries>,
    now: u64,
    coverage: &'a mut Coverage,
}

impl Room<'_> {
    fn devices(&self) -> std::ops::Range<u8> {
        0..u8::try_from(self.people.len()).unwrap()
    }

    fn peer(&mut self, d: u8) -> &mut Participant {
        &mut self.people[usize::from(d)]
    }

    fn path(&mut self, a: u8, b: u8, path: Option<(Path, bool)>) {
        for (i, j) in [(a, b), (b, a)] {
            let h = link(i, j);
            if let Some((path, house)) = path {
                if self.peer(i).call.live.best(id(j)).is_none() {
                    self.peer(i).step(Event::LinkUp(h, 1));
                }
                self.peer(i)
                    .step(Event::Forward(Change::Path(h, path, house)));
            } else {
                self.notes.remove(&(i, j));
                self.peer(i).step(Event::LinkDown(h));
            }
        }
    }

    fn join(&mut self, d: u8) {
        if self.peer(d).call.live.mine().is_none() {
            let now_ms = self.now;
            self.peer(d).step(Event::Join {
                place: chat(0).into(),
                now_ms,
                now_us: 0,
            });
            self.peer(d).step(Event::Talk(true));
            if let Some(Mic::Opening(request)) = self.peer(d).call.live.mine().map(|m| m.mic) {
                self.peer(d).step(Event::MicAnswer {
                    request,
                    open: Ok(()),
                });
            }
        }
    }

    fn rights(&mut self, d: u8, allow: bool) {
        for p in &mut self.people {
            if allow {
                p.call.rights.0.remove(&id(d));
            } else {
                p.call.rights.0.insert(id(d));
            }
            p.step(Event::AccessChanged);
        }
    }

    fn note(&mut self, from: u8, to: u8, hold: bool) {
        if from == to || self.peer(from).call.live.best(id(to)).is_none() {
            return;
        }
        let mut word = self.peer(from).word(to);
        if self.old.contains(&from)
            && let Some(h) = &mut word.here
        {
            h.voices = None;
            h.speaking = None;
            h.ready = None;
        }
        if hold {
            self.notes.entry((from, to)).or_insert(word);
        } else {
            self.notes.remove(&(from, to));
            self.deliver(from, to, word);
        }
    }

    fn deliver(&mut self, from: u8, to: u8, word: Told) {
        let l = &mut self.ledger[usize::from(to)];
        if let Some(epoch) = word.here.as_ref().and_then(|h| h.ready.as_deref())
            && l.installed.insert((epoch.route, epoch.number, from))
            && (l.overdue.as_ref() == Some(epoch)
                || l.preparing.is_some_and(|(next, _, start)| {
                    next == *epoch
                        && l.sent.get(&epoch.route).copied().unwrap_or_default() >= start + 10
                }))
        {
            self.coverage.late += 1;
        }
        self.peer(to).step(Event::Heard(link(to, from), word));
    }

    // Build a complete report from the latest declarations. Delaying the
    // giver's copy lets an opening reach it before the pairing report.
    fn pairs(&mut self, delay: Option<u8>) {
        for server in [0, 1] {
            let mut table = Server::default();
            let mut clients = Vec::new();
            for p in &self.people {
                let (c, _) = table.connect(id(p.device));
                let mut tells = Tells::default();
                p.voices.declare(server, &mut tells);
                assert_eq!(table.tell(c, 1, tells), Declaration::Applied);
                clients.push(c);
            }
            for (p, c) in self.people.iter_mut().zip(clients) {
                let report = table.carries(c).unwrap();
                if delay == Some(p.device) {
                    self.delayed.insert((p.device, server), report);
                } else {
                    self.delayed.remove(&(p.device, server));
                    assert_eq!(p.voices.report(server, 1, &report), None);
                }
            }
        }
    }

    fn deliver_pairs(&mut self, d: u8) {
        for server in [0, 1] {
            if let Some(report) = self.delayed.remove(&(d, server)) {
                assert_eq!(self.peer(d).voices.report(server, 1, &report), None);
            }
        }
    }

    fn settle(&mut self) {
        // Presence, keys, ready answers. A single note may replace many.
        for _ in 0..3 {
            for i in self.devices() {
                for j in self.devices() {
                    self.note(i, j, false);
                }
                if self.peer(i).voices.dial().is_some() && self.peer(i).voices.sending().is_none() {
                    self.peer(i).connect();
                }
            }
        }
        self.pairs(None);
    }

    fn progress(&mut self, speaker: u8, listener: u8, p: Progress) {
        let i = usize::from(speaker);
        let l = &mut self.ledger[i];
        let route = p.epoch.route;
        if l.last.is_some_and(|(epoch, _)| epoch == p.epoch)
            && l.receipts
                .get(&(route, listener))
                .is_none_or(|(prev, _)| p.counter > prev.counter)
        {
            l.receipts.insert((route, listener), (p, l.sent[&route]));
        }
        self.people[i].receipt(listener, p);
    }

    fn fail(&mut self, speaker: u8) {
        let now_ms = self.now;
        if let Some((route, _)) = self.peer(speaker).voices.dial() {
            self.peer(speaker).step(Event::Forward(Change::Failed {
                route,
                now_ms,
                jitter: 0,
            }));
        }
    }

    // Remember everyone who could have received each key, even if the
    // last note was coalesced or that device has since discarded its key.
    fn observe(&mut self, speaker: u8) {
        let i = usize::from(speaker);
        let p = &self.people[i];
        let l = &mut self.ledger[i];
        let wanted = p.call.wanted();
        let present = p.call.live.people(&p.call.rights, chat(0).into());
        let mut audience = BTreeMap::new();
        let mut offered: Option<Box<Speaking>> = None;
        for (h, note) in &wanted.tell {
            let Some(mut here) = note.clone() else {
                assert!(!wanted.voice.contains(h));
                continue;
            };
            p.voices.tell(h.peer, &mut here);
            let d = h.peer.as_bytes()[0];
            if let Some(s) = here.speaking {
                assert!(wanted.voice.contains(h));
                assert_eq!(present[&h.peer].number, s.listener);
                assert_eq!(present[&h.peer].voices, Some(true));
                if let Some(other) = &offered {
                    assert_eq!(other.epoch, s.epoch);
                    assert_eq!(other.key, s.key);
                }
                audience.insert(d, s.listener);
                offered = Some(s);
            }
            if !p.link(d) {
                let route = p.voices.sending().unwrap();
                let (receipt, at) = l.receipts[&(route, d)];
                assert_eq!(audience.get(&d), Some(&receipt.listener));
                assert!(l.sent[&route] - at <= 30);
            }
        }
        let Some(s) = offered else {
            l.preparing = None;
            return;
        };
        if let Some((epoch, key, prior)) = l.keys.last()
            && *epoch == s.epoch
        {
            assert_eq!(s.key.as_ref(), Some(key));
            assert_eq!(*prior, audience);
            return;
        }
        let key = s.key.unwrap();
        assert!(!l.keys.iter().any(|(e, k, _)| *e == s.epoch || k == &key));
        if let Some(previous) = s.previous {
            // An installed answer can promote a key without any speech
            // between the two additions. Follow the named predecessor.
            let mut start = l.sent.get(&s.epoch.route).copied().unwrap_or_default();
            if let Some((old, prior, n)) = l.preparing
                && old.route == s.epoch.route
                && prior == previous
            {
                self.coverage.added += 1;
                start = n;
            }
            l.preparing = Some((s.epoch, previous, start));
        } else if let Some((old, _, _)) = l.preparing.take()
            && old.route == s.epoch.route
        {
            self.coverage.removed += 1;
        }
        l.keys.push((s.epoch, key, audience));
    }

    fn send(&mut self, speaker: u8, loss: Option<u8>, hold: bool, healthy: bool) -> BTreeSet<u8> {
        self.now += 20;
        self.observe(speaker);
        let i = usize::from(speaker);
        let p = &mut self.people[i];
        if p.voices.sending().is_none() {
            assert!(!healthy, "no route after recovery");
            return BTreeSet::new();
        }
        let packet = p.send(self.now);
        let (m, body) = Media::split(&packet).unwrap();
        let epoch = Epoch {
            route: m.source.route,
            number: m.epoch,
        };
        let n = u64::from_be_bytes(*body.first_chunk().unwrap());
        let l = &mut self.ledger[i];
        let sent = l.sent.entry(epoch.route).or_default();
        assert_eq!(n, *sent + 1, "route counter");
        *sent = n;
        let pause = l.last.is_some_and(|(_, t)| self.now - t >= 300);
        l.last = Some((epoch, self.now));
        let (offer, _, current) = l.keys.last().unwrap();
        if *offer == epoch {
            if l.preparing.is_some_and(|(_, _, start)| n > start + 10) {
                l.overdue = Some(epoch);
            }
            l.preparing = None;
        } else {
            let (_, previous, start) = l.preparing.unwrap();
            assert_eq!(epoch.number, previous);
            assert!(n <= start + 10, "proposal extended");
        }
        let (_, _, holders) = l.keys.iter().find(|(e, _, _)| *e == epoch).unwrap();
        assert!(
            holders.iter().all(|(d, j)| current.get(d) == Some(j)),
            "removed listener kept the key"
        );
        let audience = holders.clone();
        let wanted = p.call.wanted().voice;
        for h in &wanted {
            let d = h.peer.as_bytes()[0];
            if !p.link(d) {
                let (receipt, at) = l.receipts[&(epoch.route, d)];
                assert_eq!(audience.get(&d), Some(&receipt.listener));
                assert!(n - at <= 30, "no recent progress");
                if receipt.epoch != epoch {
                    assert!(l.installed.contains(&(epoch.route, epoch.number, d)));
                }
            }
        }
        let mut received = BTreeSet::new();
        for d in self.devices().filter(|&d| d != speaker) {
            let copy = wanted.contains(&link(speaker, d)) && self.peer(speaker).link(d);
            let opened = if loss == Some(d) || loss == Some(speaker) {
                None
            } else {
                self.peer(d).open(&packet)
            };
            if let Some(report) = opened {
                assert_eq!(
                    audience.get(&d).copied(),
                    self.peer(d).call.live.mine().map(|m| m.number)
                );
                assert!(self.peer(d).open(&packet).is_none(), "replayed at playout");
                received.insert(d);
                if let Some(r) = report {
                    if hold {
                        self.replies.push((speaker, d, r));
                    } else {
                        self.progress(speaker, d, r);
                    }
                }
            }
            if healthy {
                assert!(
                    !copy && opened.is_some(),
                    "missing or repeated delivery at {d}, pause={pause}"
                );
            }
        }
        if loss.is_some_and(|d| d != speaker && audience.contains_key(&d)) && !received.is_empty() {
            self.coverage.partial += 1;
        }
        if self.peer(speaker).voices.stalled().is_some() {
            self.fail(speaker);
        }
        received
    }
}

fn speech_history(tc: &TestCase, coverage: &mut Coverage) {
    let n = tc.draw(gs::integers::<u8>().min_value(2).max_value(5));
    let mut r = Room {
        people: (0..n).map(Participant::new).collect(),
        ledger: (0..n).map(|_| Ledger::default()).collect(),
        old: BTreeSet::new(),
        notes: BTreeMap::new(),
        replies: Vec::new(),
        delayed: BTreeMap::new(),
        now: 1000,
        coverage,
    };
    let relay = Some((Path::OwnRelay, false));
    r.path(0, 1, relay);
    // The receiver can have its report while the speaker's is in flight.
    r.note(1, 0, false);
    r.peer(0).connect();
    r.note(0, 1, false);
    r.pairs(Some(0));
    r.send(0, None, false, false);
    assert!(r.peer(0).link(1));
    if r.ledger[0].receipts.len() == 1 {
        r.coverage.early += 1;
    }
    r.deliver_pairs(0);
    // Continuous speech must keep its Link through this short burst.
    // Deliver one progress report late, and sometimes repeat it while
    // the forwarder is silent. Only the first arrival buys thirty sends.
    let lag = tc.draw(gs::integers::<u8>().min_value(1).max_value(15));
    for _ in 0..5 + lag {
        r.send(0, None, true, false);
        assert!(r.peer(0).link(1));
    }
    let (_, _, late) = r.replies.remove(0);
    r.progress(0, 1, late);
    r.now += tc.draw(gs::integers::<u64>().min_value(300).max_value(700));
    let silent = tc.draw(gs::integers::<u8>().min_value(1).max_value(35));
    for n in 1..=silent {
        r.send(0, Some(0), false, false);
        assert_eq!(r.peer(0).link(1), n > 30);
        r.progress(0, 1, late);
    }
    r.settle();
    for _ in 0..5 {
        r.send(0, None, false, false);
    }
    r.now += 300;
    r.send(0, None, false, false);
    assert!(!r.peer(0).link(1));

    // More people arrive during a word. Vary the order of the first
    // changed note, its answer, the next change and the next ten packets.
    for newcomer in 2..n {
        r.path(0, newcomer, relay);
        r.note(newcomer, 0, false);
        r.observe(0);
        r.note(0, newcomer, false);
        if tc.draw(gs::booleans()) {
            r.note(0, 1, false);
        }
        r.pairs(None);
        let wait = tc.draw(gs::integers::<u8>().min_value(1).max_value(15));
        for _ in 0..wait {
            let heard = r.send(0, None, false, false);
            assert!(
                r.peer(0).link(1) || heard.contains(&1),
                "incumbent lost the old opener"
            );
        }
        if tc.draw(gs::booleans()) {
            r.note(0, 1, false);
            r.note(1, 0, false);
        }
        if tc.draw(gs::booleans()) {
            r.path(0, newcomer, None);
            r.observe(0);
        }
    }

    for _ in 0..32 {
        let a = tc.draw(gs::integers::<u8>().max_value(n - 1));
        let b = (a + tc.draw(gs::integers::<u8>().min_value(1).max_value(n - 1))) % n;
        let event = tc.draw(gs::integers::<u8>().max_value(21));
        r.now += 20;
        match event {
            0 => r.peer(a).step(Event::Leave),
            1 => r.join(a),
            2 | 3 => r.rights(a, event == 3),
            4 => r.path(a, b, None),
            5 => r.path(a, b, relay),
            6 | 7 => r.path(a, b, Some((Path::Direct, event == 7))),
            8 => {
                if !r.old.insert(a) {
                    r.old.remove(&a);
                }
                r.note(a, b, false);
            }
            9 | 10 => r.note(a, b, event == 9),
            11 => {
                if let Some(word) = r.notes.remove(&(a, b)) {
                    r.deliver(a, b, word);
                }
            }
            12 => {
                if r.peer(a).voices.dial().is_some() {
                    r.peer(a).connect();
                }
            }
            13 => r.fail(a),
            14 => r.pairs(Some(b)),
            15 => r.settle(),
            16 => {
                if let Some((i, j, p)) = r.replies.pop() {
                    r.progress(i, j, p);
                }
            }
            17 => r.now += tc.draw(gs::integers::<u64>().min_value(300).max_value(1000)),
            21 => r.deliver_pairs(a),
            _ => {
                let count = tc.draw(gs::integers::<u8>().min_value(1).max_value(55));
                let loss = match event {
                    18 => Some(a),
                    19 => Some(b),
                    _ => None,
                };
                for _ in 0..count {
                    r.send(a, loss, event == 20, false);
                }
            }
        }
        for i in r.devices() {
            r.observe(i);
        }
    }

    // Restore service in place. Nobody who is present leaves to reset
    // the protocol. All the listeners now need the forwarder.
    r.old.clear();
    let continuous = tc.draw(gs::integers::<u8>().max_value(9)) == 0;
    for i in r.devices() {
        r.rights(i, true);
        r.join(i);
        for j in 0..i {
            r.path(i, j, relay);
        }
    }
    r.settle();
    for i in r.devices() {
        // Finish any outstanding proposal, then deliver at least one
        // report even if the last four were lost. A pause must suffice.
        for _ in 0..15 {
            r.send(i, None, false, false);
        }
        if continuous && i == 0 {
            for _ in 0..500 {
                r.send(i, None, false, false);
            }
        } else {
            r.now += 300;
        }
        for _ in 0..8 {
            r.send(i, None, false, true);
        }
    }
}

#[test]
fn speech_recovers_after_changes_and_loss() {
    let mut coverage = Coverage::default();
    Hegel::new(|tc| speech_history(&tc, &mut coverage))
        .settings(Settings::new().test_cases(240))
        .run();
    for (name, count) in [
        ("addition during proposal", coverage.added),
        ("removal during proposal", coverage.removed),
        ("ready after ten packets", coverage.late),
        ("receipt before pair", coverage.early),
        ("one listener silent", coverage.partial),
    ] {
        eprintln!("speech\t{count}\t{name}");
        assert!(count > 0, "missing {name}");
    }
}

#[test]
fn a_new_listener_gets_only_the_new_key_and_the_previous_window_survives() {
    let (mut a, mut b) = pair();
    let mut c = Participant::new(2);
    let first = a.send(0);
    let mut bad = first.clone();
    bad[Media::LEN] ^= 128;
    assert!(b.open(&bad).is_none());
    let p = b.open(&first).unwrap().unwrap();
    // Progress reached us before the pair report.
    a.receipt(1, p);
    a.send(300);
    assert!(a.link(1));
    a.flows(&[1]);
    a.send(600);
    assert!(!a.link(1));
    a.meet(&mut c);
    c.take(&a);
    a.hear(&c);
    a.flows(&[1, 2]);
    let old = a.send(620);
    assert!(!a.link(1) && a.link(2));
    assert!(c.open(&old).is_none());
    b.hear(&a);
    assert!(b.open(&first).is_none());
    a.hear(&b);
    let new = a.send(640);
    assert!(!a.link(1) && a.link(2));
    assert!(b.open(&new).unwrap().is_some());
    assert_eq!(b.open(&old), Some(None));
    assert!(b.open(&old).is_none());
    a.receipt(2, c.open(&new).unwrap().unwrap());
    a.send(940);
    assert!(!a.link(1) && !a.link(2));
    let mut d = Participant::new(3);
    a.meet(&mut d);
    b.hear(&a);
    d.take(&a);
    a.call.rights.0.insert(id(3));
    a.step(Event::AccessChanged);
    let after = a.send(960);
    assert!(a.link(1) && a.link(2));
    assert!(a.word(3).here.is_none());
    assert!(!a.call.wanted().voice.contains(&link(0, 3)));
    assert!(d.open(&after).is_none() && b.open(&after).is_none());
    b.hear(&a);
    assert!(b.open(&after).unwrap().is_some());
    a.step(Event::Sleep);
    assert!(a.voices.dial().is_none());
    assert!(a.voices.packet(980, &[]).is_none());
}

#[test]
fn replacing_a_proposal_does_not_buy_ten_more_packets() {
    let (mut a, mut b) = pair();
    a.flows(&[1]);
    let p = b.open(&a.send(0)).unwrap().unwrap();
    a.receipt(1, p);
    a.send(300);
    let mut c = Participant::new(2);
    a.meet(&mut c);
    b.hear(&a);
    let stale = b.word(0);
    let mut d = Participant::new(3);
    for i in 1..=10 {
        if i == 8 {
            a.meet(&mut d);
            a.step(Event::Heard(link(0, 1), stale.clone()));
        }
        let old = a.send(300 + 20 * i);
        assert!(b.open(&old).is_some());
        assert!(!a.link(1) && a.link(2));
    }
    let next = a.send(520);
    assert!(a.link(1) && a.link(2) && a.link(3));
    assert!(b.open(&next).is_none());
    b.hear(&a);
    a.hear(&b);
    a.send(820);
    assert!(a.link(1));
    let fresh = b.open(&next).unwrap().unwrap();
    assert_eq!(fresh.counter, 13);
    a.receipt(1, fresh);
    a.send(1120);
    assert!(!a.link(1));
    // One coalesced note changes the join without changing the device.
    b.step(Event::Leave);
    b.step(Event::Join {
        place: chat(0).into(),
        now_ms: 123,
        now_us: 0,
    });
    a.hear(&b);
    a.receipt(1, fresh);
    let changed = a.send(1420);
    assert!(a.link(1));
    b.take(&a);
    assert!(b.open(&next).is_none());
    a.receipt(1, b.open(&changed).unwrap().unwrap());
    a.send(1720);
    assert!(!a.link(1));
}

#[test]
fn three_hundred_ms_round_trip_bursts_and_pauses() {
    let (mut a, mut b) = pair();
    a.flows(&[1]);
    let mut arriving = VecDeque::new();
    let route = a.route();
    for t in 0..2000u64 {
        while arriving.front().is_some_and(|&(due, _)| due <= t) {
            a.receipt(1, arriving.pop_front().unwrap().1);
        }
        // 1.6 seconds of speech and 400 ms of silence, eight packets
        // of history arriving together at each new sentence.
        let beat = t % 100;
        if beat >= 80 {
            continue;
        }
        for _ in 0..if beat == 0 { 9 } else { 1 } {
            let packet = a.send(t * 20);
            if let Some(p) = b.open(&packet).unwrap() {
                arriving.push_back((t + 15, p));
            }
            assert_eq!(a.link(1), t < 100, "tick {t}");
            assert_eq!(a.voices.stalled(), None);
            assert_eq!(a.route(), route);
        }
    }
}

#[test]
fn only_new_voice_progress_can_stop_a_fallback_or_server_change() {
    let (mut a, mut b) = pair();
    for t in 0..80 {
        a.send(t * 20);
        assert_eq!(a.voices.stalled(), None);
    }
    a.flows(&[1]);
    let p = b.open(&a.send(1600)).unwrap().unwrap();
    // Fourteen more packets leave before this receipt arrives. They
    // cannot shorten the period of grace that starts on its arrival.
    for t in 1..=14 {
        a.send(1600 + t * 20);
    }
    a.receipt(1, p);
    for t in 1..=50 {
        a.send(2180 + t * 20);
        a.flows(&[1]);
        a.receipt(1, p);
        assert_eq!(a.link(1), t > 30);
        assert_eq!(a.voices.stalled().is_some(), t == 50);
    }
    let route = a.route();
    a.step(Event::Forward(Change::Failed {
        route,
        now_ms: 3190,
        jitter: 0,
    }));
    assert_ne!(a.route().server, route.server);
    a.connect();
    a.flows(&[1]);
    a.receipt(1, p);
    assert!(b.open(&a.send(3200)).is_none());
    assert!(a.link(1));
    b.take(&a);
    let p = b.open(&a.send(3220)).unwrap().unwrap();
    a.receipt(1, p);
    a.send(3520);
    assert!(!a.link(1));
    a.flows(&[]);
    assert!(a.link(1));
}

#[test]
fn one_silent_listener_recovers_while_the_other_keeps_the_route() {
    let (mut a, mut b) = pair();
    let mut c = Participant::new(2);
    a.meet(&mut c);
    b.hear(&a);
    c.take(&a);
    a.hear(&b);
    a.hear(&c);
    a.flows(&[1, 2]);
    let route = a.route();
    let first = a.send(0);
    a.receipt(1, b.open(&first).unwrap().unwrap());
    a.receipt(2, c.open(&first).unwrap().unwrap());
    let mut late = None;
    for t in 1..=60 {
        let packet = a.send(300 + t * 20);
        if let Some(p) = b.open(&packet).unwrap()
            && t % 10 == 0
        {
            // Lose alternate reports from B and all reports from C.
            a.receipt(1, p);
        }
        if t == 30 {
            late = c.open(&packet).unwrap();
        }
        assert!(!a.link(1));
        assert_eq!(a.link(2), t > 30);
        assert_eq!(a.voices.stalled(), None);
    }
    a.receipt(2, late.unwrap());
    let next = a.send(1800);
    assert!(a.link(2));
    a.receipt(2, c.open(&next).unwrap().unwrap());
    a.send(1820);
    assert!(a.link(2));
    a.send(2120);
    assert!(!a.link(2));
    assert_eq!(a.route(), route);
}

#[test]
fn a_voice_key_is_known_only_on_the_link_that_delivered_it() {
    let (mut a, mut b) = pair();
    let mut keys = LinkKeys::default();
    let mut first = a.word(1);
    keys.shorten(&mut first);
    keys.delivered(&mut first).unwrap();
    let mut next = a.word(1);
    let full = next.clone();
    keys.shorten(&mut next);
    assert_ne!(next, full);
    assert!(LinkKeys::default().delivered(&mut next.clone()).is_err());
    keys.delivered(&mut next).unwrap();
    assert_eq!(next, full);
    b.step(Event::Leave);
    a.hear(&b);
    keys.delivered(&mut a.word(1)).unwrap();
    let mut shortened = full;
    shortened
        .here
        .as_mut()
        .unwrap()
        .speaking
        .as_mut()
        .unwrap()
        .key = None;
    assert!(keys.delivered(&mut shortened).is_err());
}

#[test]
fn outside_listener_nine_moves_the_capable_ones_and_never_the_house() {
    let mut a = Participant::new(0);
    for i in 1..=10 {
        let mut b = Participant::new(i);
        a.add(&b, Path::Direct, i == 1);
        b.add(&a, Path::Direct, false);
        let mut word = b.word(0);
        if i == 2 {
            word.here.as_mut().unwrap().voices = None;
        }
        a.step(Event::Heard(link(0, i), word));
        assert_eq!(a.voices.dial().is_some(), i == 10);
    }
    a.connect();
    let mut tells = Tells::default();
    a.voices.declare(0, &mut tells);
    assert_eq!(tells.gives[&a.route()], (3..=10).map(id).collect());
    a.step(Event::LinkDown(link(0, 10)));
    assert!(a.voices.sending().is_some());
}

#[test]
fn continuous_speech_switches_after_five_hundred_confirmed_packets() {
    let (mut a, mut b) = pair();
    a.flows(&[1]);
    for i in 0..=502 {
        let packet = a.send(i * 20);
        if let Some(p) = b.open(&packet).unwrap() {
            a.receipt(1, p);
        }
        assert_eq!(a.link(1), i <= 500, "packet index {i}");
    }
}
