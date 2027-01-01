//! A voice driver between an invented worker and a peer that counts packets.
use std::io::Write;
use std::num::NonZeroU64 as Serial;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use lalia_proto::ids::NetworkId;
use lalia_proto::link::Keeper;
use lalia_proto::live::{Here, Told};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::trust;
use lalia_voice::wire::{self, Frame, GLOBAL_HOLD_US, Lane, Microphone, Reader};
use tokio::io::AsyncWriteExt;

use super::common::{TestRosterBuilder, seed_aud, seed_dev};
use super::*;
use crate::link_io::{IoFuture, Socket, Streams};

fn global(join: u64, press: u64) -> Hold {
    Hold {
        join,
        binding: 2,
        source: Source::Global,
        press,
    }
}

#[test]
fn only_the_owner_can_release_and_no_discarded_down_can_take_over() {
    let mut holds = hold::Holds::default();
    let first = global(1, 1);
    let second = global(1, 2);
    let button = Hold {
        source: Source::Button,
        ..global(1, 3)
    };
    let down = |holds: &mut hold::Holds, h| holds.down(h, 10, 20, Way::Hold);
    assert!(!holds.up(first));
    assert!(!down(&mut holds, first));
    assert!(down(&mut holds, second));
    assert!(!down(&mut holds, button));
    assert!(!holds.up(button));
    assert!(!holds.up(first));
    assert!(!holds.up(Hold {
        binding: 1,
        ..second
    }));
    assert!(!holds.up(Hold {
        source: Source::Key,
        ..second
    }));
    assert!(holds.up(second));
    assert!(!down(&mut holds, button));
    let stale = Hold {
        binding: 1,
        ..global(1, 4)
    };
    assert!(!down(&mut holds, stale));
    let next = global(1, 5);
    assert!(!holds.down(next, 10, 20, Way::Speak));
    assert!(!down(&mut holds, next));
    for (n, stamp) in [(6, -1), (7, 21), (8, i64::MAX)] {
        assert!(!holds.down(global(1, n), stamp, 20, Way::Hold));
    }
    assert!(!holds.down(global(1, 9), 20, 20 + GLOBAL_HOLD_US, Way::Hold));
    assert!(down(&mut holds, global(2, 1)));
    assert!(!holds.up(global(1, 100)));
    holds.follow(Way::Hold, Some((2, Mic::Off)));
    assert!(!down(&mut holds, global(2, 1)));
    assert!(down(&mut holds, global(2, 2)));
}

// Advancing the clock and delivering its alarm are separate events.
struct Time {
    now: AtomicU64,
    alarm: watch::Sender<u64>,
}

impl LinkClock for Time {
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn jitter(&self) -> u8 {
        0
    }

    fn until(&self, ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let mut alarm = self.alarm.subscribe();
        Box::pin(async move {
            alarm.wait_for(|&now| now >= ms).await.unwrap();
        })
    }
}

struct Peer(mpsc::UnboundedSender<u32>);

impl Socket for Peer {
    fn remote(&self) -> DeviceId {
        seed_dev(2)
    }

    fn network_stream(&self, _: bool) -> IoFuture<'_, Streams> {
        unreachable!()
    }

    fn send_datagram(&self, raw: Vec<u8>) -> bool {
        let packet = lalia_proto::live::Voice::decode(&raw).unwrap();
        // A connected transport can decline a packet.
        !(10..60).contains(&packet.sequence) && self.0.send(packet.sequence).is_ok()
    }

    fn close(&self) {}
}

struct SoundLines {
    join: Serial,
    control: Near,
    media: End,
}

impl SoundLines {
    async fn next(&self) -> wire::Message {
        let mut reader = Reader::new(Lane::ToRunner);
        loop {
            self.control.ready(false).await;
            if let Some(frame) = worker::now(reader.read(self.control.end())).unwrap() {
                assert_eq!(frame.generation, self.join);
                return frame.message;
            }
        }
    }

    async fn opening(&self, end: Option<i64>) -> Serial {
        let wire::Message::Prepare {
            request,
            way: wire::Way::Hold,
            deadline_us,
        } = self.next().await
        else {
            panic!("expected Hold");
        };
        assert_eq!(deadline_us, end);
        request
    }

    fn answer(&self, message: wire::Message) {
        let frame = Frame {
            generation: self.join,
            message,
        };
        let mut line = if frame.lane() == Lane::Encoded {
            &self.media
        } else {
            self.control.end()
        };
        line.write_all(frame.encode().unwrap().as_ref()).unwrap();
    }

    async fn expect(&self, expected: wire::Message) {
        fn name(message: wire::Message) -> String {
            use wire::Message::*;
            match message {
                Open => "Open".into(),
                Prepare { request, .. } => format!("Prepare({request})"),
                Gate { request, open } => format!("Gate({request}, {open})"),
                Bind { stream, .. } => format!("Bind({stream})"),
                Flush(stream) => format!("Flush({stream})"),
                Volume { stream, .. } => format!("Volume({stream})"),
                Place { stream, .. } => format!("Place({stream})"),
                Rate { request, .. } => format!("Rate({request})"),
                Revalidate(_) => "Revalidate".into(),
                Close => "Close".into(),
                Ready { .. }
                | Mic { .. }
                | OutputLost { .. }
                | Closed
                | Second
                | Received { .. }
                | Encoded { .. }
                | Shared(_)
                | Plays(_) => unreachable!("not a message to the runner"),
            }
        }
        let got = self.next().await;
        if got != expected {
            panic!("expected {}, got {}", name(expected), name(got));
        }
    }

    async fn gate(&self, request: Serial, open: bool) {
        if open {
            self.answer(wire::Message::Mic {
                request,
                state: Microphone::Ready,
            });
        }
        self.expect(wire::Message::Gate { request, open }).await;
    }

    fn packet(&self, request: Serial, sequence: u32, first_us: i64) {
        self.answer(wire::Message::Encoded {
            request,
            first_us,
            packet: wire::Packet::new(sequence, &[1; 40]).unwrap(),
        });
    }

    async fn ready(&self, recovery: Option<wire::Recovery>) -> Serial {
        self.answer(wire::Message::Ready {
            recovery,
            route: wire::Route::Duplex,
        });
        let wire::Message::Bind { stream, .. } = self.next().await else {
            panic!("expected Bind");
        };
        stream
    }
}

fn setup() -> (Setup, Arc<Time>, watch::Sender<Arc<Trust>>) {
    let network = NetworkId::from_bytes([7; 32]);
    let (local, chat) = (seed_dev(1), seed_aud(1));
    let roster = TestRosterBuilder::new(network, 250)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        .audience(chat, AudienceKind::Channel, &[1, 2])
        .sign();
    let mut trust = Trust::new(network, seed_dev(250), local);
    trust::step_mut(&mut trust, trust::Event::Roster(roster)).unwrap();
    // The driver stops when its roster source closes.
    let (roster, trust) = watch::channel(Arc::new(trust));
    let time = Arc::new(Time {
        now: AtomicU64::new(120_999),
        alarm: watch::channel(0).0,
    });
    let setup = Setup {
        relays: None,
        local,
        clock: Arc::new(crate::SystemClock),
        deadlines: time.clone(),
        trust,
        choices: VoiceChoices {
            way: Way::Hold,
            muted: true,
            ..VoiceChoices::default()
        },
        screen: Arc::new(lalia_screen::NoScreen),
        first: 10,
    };
    (setup, time, roster)
}

#[tokio::test]
async fn a_refused_forwarded_packet_still_goes_over_the_link() {
    use lalia_proto::live::forward::{Carries, Change, Status};
    let (setup, time, _roster) = setup();
    let (local, peer, chat) = (seed_dev(1), seed_dev(2), seed_aud(1));
    let mut driver = Driver {
        forward: forward::Network::new(local, None),
        relays: None,
        probe: Probe::default(),
        live: Live::new(local, Relayed::Light, Duration::ZERO, Way::Open, false, 1),
        clock: setup.clock,
        deadlines: time.clone(),
        trust: setup.trust.borrow().clone(),
        links: BTreeMap::new(),
        holds: hold::Holds::default(),
        progress: progress::Progress::default(),
        worker: None,
        listeners: BTreeSet::new(),
        volumes: BTreeMap::new(),
        seats: Places::new(BTreeMap::new()),
        notice: None,
        reason: None,
        screens: Screens::new(setup.screen, Watched::default()).0,
        view: watch::channel(Arc::new(View::default())).0,
        offer: Offer::default(),
        recording: None,
        recordings: Recordings::default(),
        viewers: BTreeSet::new(),
        app_volumes: BTreeMap::new(),
    };
    let (sent, mut heard) = mpsc::unbounded_channel();
    let (lines, mut events, _) = Lines::new();
    let link = Keeper::new(local, NetworkId::from_bytes([7; 32]), [0; 16])
        .admit(peer, 0)
        .unwrap();
    let (_far, near) = tokio::io::duplex(4096);
    let socket = Arc::new(Peer(sent));
    let run = lines.run(link, 1, socket.clone(), tokio::io::sink(), near);
    tokio::select! {
        _ = run => panic!("Link ended"),
        event = events.recv() => driver.link(event.unwrap().take().unwrap()),
    }
    driver.step(Event::Join {
        place: chat.into(),
        now_ms: 7,
        now_us: 0,
    });
    // The first server answer can only enable forwarding after joining.
    driver.forward.enable(&mut driver.live, 0);
    let Mic::Opening(request) = driver.live.mine().unwrap().mic else {
        panic!()
    };
    driver.step(Event::MicAnswer {
        request,
        open: Ok(()),
    });
    driver.step(Event::Forward(Change::Path(link, Path::OwnRelay, false)));
    let mut here = driver.live.wanted(&*driver.trust).tell[&link]
        .clone()
        .unwrap();
    here.number = 4;
    here.voices = Some(true);
    driver.step(Event::Heard(
        link,
        Told {
            number: 1,
            here: Some(here),
        },
    ));
    driver.listeners = driver.live.wanted(&*driver.trust).voice;
    let route = driver.forward.voices.as_ref().unwrap().dial().unwrap().0;
    driver.step(Event::Forward(Change::Connected { route, group: 0 }));
    let v = driver.forward.voices.as_mut().unwrap();
    let report = Carries {
        number: 1,
        gives: [(route, [(peer, Status::Flows)].into())].into(),
        takes: BTreeMap::new(),
    };
    v.report(0, 1, &report);
    v.packet(0, &[1; 40]).unwrap();
    v.progress(
        link,
        lalia_proto::live::Progress {
            listener: 4,
            epoch: lalia_proto::live::forward::Epoch { route, number: 1 },
            counter: 1,
        },
    );
    v.packet(300, &[1; 40]).unwrap();
    assert!(!v.on_link(peer));
    // The protocol still has a confirmed route, but there is no socket.
    driver.speak(request, time.micros(), 3, &[1; 40]);
    assert_eq!(heard.try_recv(), Ok(3));
    assert!(!driver.forward.voices.as_ref().unwrap().on_link(peer));
}

#[tokio::test]
async fn global_hold_expires_idle_and_before_the_first_packet_even_when_the_alarm_is_late() {
    let (setup, time, _roster) = setup();
    let (local, peer, chat) = (seed_dev(1), seed_dev(2), seed_aud(1));
    let network = NetworkId::from_bytes([7; 32]);
    let (tasks, voice) = NodeTasks::launch(move |tasks| async move {
        let voice = Voice::start(&tasks, setup, None);
        Ok((tasks, voice))
    })
    .await
    .unwrap();
    let mut view = voice.view();
    voice.send(Command::Join(chat.into()));
    let (sent, mut heard) = mpsc::unbounded_channel();
    let (mut far, near) = tokio::io::duplex(4096);
    let lines = voice.lines.clone();
    let link = Keeper::new(local, network, [0; 16]).admit(peer, 0).unwrap();
    let job = tokio::spawn(async move {
        lines
            .run(link, 1, Arc::new(Peer(sent)), tokio::io::sink(), near)
            .await
    });
    let here = Here {
        number: 4,
        audience: Some(chat),
        mic: false,
        muted: false,
        offer: None,
        watching: None,
        film: None,
        forward: None,
        voices: None,
        speaking: None,
        ready: None,
        via: None,
        over: None,
    };
    let told = Message::State(Told {
        number: 1,
        here: Some(here),
    });
    far.write_all(&told.encode().unwrap()).await.unwrap();
    view.wait_for(|v| v.mine.is_some() && !v.places.is_empty())
        .await
        .unwrap();
    let join = view.borrow().mine.as_ref().unwrap().number;
    let [control, media] = voice.take_lines(join).unwrap();
    let sound = SoundLines {
        join: Serial::new(join).unwrap(),
        control: control.into(),
        media,
    };
    assert!(sound.next().await == wire::Message::Open);
    sound.ready(None).await;

    let first = global(join, 1);
    voice.send(Command::Talk(first, 1_000_000));
    let a = sound.opening(Some(121_000_000)).await;
    voice.send(Command::Talk(first, time.micros()));
    voice.send(Command::Hush(global(join - 1, 1)));
    sound.gate(a, true).await;
    time.now.store(121_000, Ordering::SeqCst);
    sound.packet(a, 1, time.micros());
    sound.gate(a, false).await;
    assert!(view.borrow().muted);

    // A new down before release, a late answer and a delayed packet.
    voice.send(Command::Talk(global(join, 2), time.micros()));
    voice.send(Command::Hush(first));
    sound.answer(wire::Message::Mic {
        request: a,
        state: Microphone::Ready,
    });
    sound.packet(a, 2, time.micros());
    let next = global(join, 3);
    voice.send(Command::Talk(next, 2_000_000));
    let b = sound.opening(Some(122_000_000)).await;
    sound.gate(b, true).await;
    // Stale and future packets on a live request must not be handed on.
    sound.packet(b, 1, time.micros() - 300_000);
    sound.packet(b, 2, time.micros() + 1);
    sound.packet(b, 3, time.micros() - 299_999);
    assert_eq!(heard.recv().await, Some(3));
    // Waiting for a new speaker does not interrupt the current request.
    sound.answer(wire::Message::OutputLost {
        loss: Serial::MIN,
        chosen: false,
        input: false,
    });
    let wire::Message::Revalidate(token) = sound.next().await else {
        panic!("expected playback recovery alone");
    };
    sound.packet(b, 4, time.micros());
    assert_eq!(heard.recv().await, Some(4));
    sound.ready(Some(token)).await;
    let shows = |status| move |v: &Arc<View>| v.mine.as_ref().is_some_and(|m| m.outgoing == status);
    view.wait_for(shows(Outgoing::Sending)).await.unwrap();
    for seq in 10..60 {
        sound.packet(b, seq, time.micros());
    }
    view.wait_for(shows(Outgoing::NoConnection)).await.unwrap();
    sound.packet(b, 60, time.micros());
    assert_eq!(heard.recv().await, Some(60));
    view.wait_for(shows(Outgoing::Sending)).await.unwrap();
    // Replacing both devices gets another request, but no more time.
    // The alarm must close it with no further input.
    sound.answer(wire::Message::OutputLost {
        loss: Serial::new(2).unwrap(),
        chosen: false,
        input: true,
    });
    sound.gate(b, false).await;
    let c = sound.opening(Some(122_000_000)).await;
    assert!(c > b);
    let wire::Message::Revalidate(token) = sound.next().await else {
        panic!("expected a recovery");
    };
    let stream = sound.ready(Some(token)).await;
    sound.gate(c, true).await;
    assert!(shows(Outgoing::Quiet)(&view.borrow()));
    time.now.store(122_000, Ordering::SeqCst);
    time.alarm.send_replace(122_000);
    sound.gate(c, false).await;
    voice.send(Command::Hush(next));

    for (n, source) in [(4, Source::Key), (5, Source::Button)] {
        let local = Hold {
            source,
            ..global(join, n)
        };
        voice.send(Command::Talk(local, 0));
        let request = sound.opening(None).await;
        sound.gate(request, true).await;
        time.now.fetch_add(200_000, Ordering::SeqCst);
        sound.packet(request, 4, time.micros());
        assert_eq!(heard.recv().await, Some(4));
        if source == Source::Key {
            view.wait_for(shows(Outgoing::Sending)).await.unwrap();
            // Even a wake which needs no film work clears an idle sign.
            time.now.fetch_add(1000, Ordering::SeqCst);
            sound.answer(wire::Message::Second);
            view.wait_for(shows(Outgoing::Stopped)).await.unwrap();
        } else {
            // Losing the last listener does not release the button.
            far.shutdown().await.unwrap();
            {
                let alone = view.wait_for(|v| v.places.is_empty()).await.unwrap();
                assert_eq!(alone.mine.as_ref().unwrap().mic, Mic::On(request.get()));
            }
            sound.expect(wire::Message::Flush(stream)).await;
        }
        voice.send(Command::Hush(local));
        sound.gate(request, false).await;
    }
    job.await.unwrap();
    voice.close();
    tasks.shutdown().await;
}
