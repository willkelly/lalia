use super::*;
use crate::{
    line::{End, pair},
    mix::LIFT,
    wire::Packet,
};
use hegel::{TestCase, generators as gs};

fn id(n: u64) -> Serial {
    Serial::new(n).unwrap()
}

#[test]
fn echo_off_forgets_the_played_sound_even_on_an_immediate_return() {
    let mut link = Link::new();
    let device = &mut *link.device;
    let mut out = [[0.; BLOCK]; OPEN];
    lalia_device_echoes(Some(device), true);
    lalia_device_played(Some(device), Some(&[0.7; BLOCK]));
    lalia_device_echoes(Some(device), true);
    assert_eq!(
        lalia_device_reference(Some(device), 0, true, Some(&mut out)),
        0
    );
    assert_eq!(out[OPEN - 1], [0.7; BLOCK]);
    lalia_device_echoes(Some(device), false);
    lalia_device_played(Some(device), Some(&[0.3; BLOCK]));
    assert_eq!(
        lalia_device_reference(Some(device), 0, true, Some(&mut out)),
        -1
    );
    lalia_device_echoes(Some(device), true);
    assert_eq!(
        lalia_device_reference(Some(device), 0, true, Some(&mut out)),
        0
    );
    assert_eq!(out, [[0.; BLOCK]; OPEN]);
}

// Declared last in Link so the device has already gone away at drop.
struct Owned([Line; 2]);

struct Link {
    device: Box<Device>,
    control: End,
    media: End,
    _lines: Owned,
}

impl Drop for Owned {
    fn drop(&mut self) {
        for line in self.0 {
            // SAFETY: the device was the sole borrower.
            unsafe { line.drop() };
        }
    }
}

impl Link {
    fn new() -> Self {
        Self::with_lines(pair(), pair())
    }

    fn with_lines([control, c]: [End; 2], [media, m]: [End; 2]) -> Self {
        extern "C" fn clock() -> i64 {
            1_000_000
        }
        let lines = [c, m].map(Line::from);
        let mut device = lalia_device_create(Some(&lines)).unwrap();
        lalia_device_clock(Some(&mut device), clock);
        Self {
            device,
            control,
            media,
            _lines: Owned(lines),
        }
    }

    fn send(&mut self, g: u64, message: Message) {
        let frame = Frame {
            generation: id(g),
            message,
        };
        let mut end = if frame.lane() == Lane::Received {
            &self.media
        } else {
            &self.control
        };
        end.write_all(frame.encode().unwrap().as_ref()).unwrap();
    }

    fn pump(&mut self) -> State {
        let mut state = State::default();
        assert!(lalia_device_pump(Some(&mut self.device), Some(&mut state)));
        state
    }

    fn event(&mut self, state: &State, event: u8) -> State {
        assert!(lalia_device_event(
            Some(&mut self.device),
            Some(state),
            event
        ));
        self.pump()
    }

    fn response(&self, g: u64, message: Message) {
        loop {
            let frame = Reader::new(Lane::ToPeer).read(&self.control);
            let frame = frame.unwrap_or_else(|_| panic!("nobody is told of it"));
            assert!(frame.generation == id(g));
            if frame.message == message {
                return;
            }
            assert!(Self::runs(&frame.message));
        }
    }

    fn mic_response(&self, g: u64, n: u64, expected: Microphone) {
        let frame = Reader::new(Lane::ToPeer).read(&self.control).unwrap();
        let Message::Mic { request, state } = frame.message else {
            panic!("expected microphone response {expected:?}")
        };
        assert_eq!((frame.generation, request, state), (id(g), id(n), expected));
    }

    /// The first sound came, or a second is over. `only_what_i_say_goes_out`
    /// and `Room::block` look at when.
    fn runs(message: &Message) -> bool {
        let state = Microphone::Runs;
        *message == Message::Second
            || matches!(message, Message::Mic { state: s, .. } if *s == state)
    }

    /// So many seconds were over since the last look.
    fn seconds(&self) -> usize {
        let mut reader = Reader::new(Lane::ToPeer);
        let frames = std::iter::from_fn(|| reader.read(&self.control).ok());
        frames.filter(|f| f.message == Message::Second).count()
    }

    fn quiet(&self) {
        for (lane, end) in [(Lane::ToPeer, &self.control), (Lane::Encoded, &self.media)] {
            let mut reader = Reader::new(lane);
            let error = loop {
                match reader.read(end) {
                    Ok(frame) => assert!(Self::runs(&frame.message), "unexpected {lane:?}"),
                    Err(error) => break error,
                }
            };
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        }
    }

    fn open(&mut self, g: u64) -> State {
        self.send(g, Message::Open);
        let pending = self.pump();
        assert!(!pending.live && !pending.capture && pending.generation == g);
        let ready = self.event(&pending, 2);
        self.response(
            g,
            Message::Ready {
                recovery: None,
                route: Route::Duplex,
            },
        );
        assert!(ready.live && !ready.capture);
        ready
    }

    fn talk(&mut self, g: u64, n: u64) -> State {
        self.listen(g, n, Way::Hold)
    }

    /// Opens the microphone.
    fn listen(&mut self, g: u64, n: u64, way: Way) -> State {
        self.prepare(g, n, way, None)
    }

    fn prepare(&mut self, g: u64, n: u64, way: Way, deadline_us: Option<i64>) -> State {
        let request = id(n);
        self.send(
            g,
            Message::Prepare {
                request,
                way,
                deadline_us,
            },
        );
        self.send(
            g,
            Message::Gate {
                request,
                open: true,
            },
        );
        let pending = self.pump();
        assert!(pending.request == n && !pending.capture);
        let granted = self.event(&pending, 4);
        self.response(
            g,
            Message::Mic {
                request,
                state: Microphone::Ready,
            },
        );
        assert!(!granted.capture);
        self.send(
            g,
            Message::Gate {
                request,
                open: true,
            },
        );
        let talking = self.pump();
        assert!(talking.capture);
        talking
    }

    fn record(&mut self, state: &State, block: &[f32; BLOCK], sure: f32) {
        self.record_at(state, block, sure, self.device.micros.unwrap()());
    }

    fn record_at(&mut self, state: &State, block: &[f32; BLOCK], sure: f32, first_us: i64) {
        assert!(lalia_device_capture(
            Some(&mut self.device),
            Some(state),
            Some(block),
            sure,
            first_us,
        ));
    }

    fn tick(&mut self, state: &State, mic: Option<&[f32; BLOCK]>) -> Stereo {
        if let Some(block) = mic {
            self.record(state, block, 0.);
        }
        let mut output = [[1.; 2]; BLOCK];
        assert!(lalia_device_tick(
            Some(&mut self.device),
            Some(state),
            Some(&[[0.; 2]; BLOCK]),
            Some(&mut output)
        ));
        output
    }
}

#[test]
fn global_hold_retires_an_opening_or_queued_packet_without_the_node() {
    thread_local! {
        static NOW: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }
    extern "C" fn micros() -> i64 {
        NOW.get()
    }
    let mut link = Link::new();
    link.open(1);
    let prepare = |n, end| Message::Prepare {
        request: id(n),
        way: Way::Hold,
        deadline_us: Some(end),
    };
    // Missing clock, then a stamp from the future, then a late prepare.
    link.device.micros = None;
    link.send(1, prepare(1, 12));
    assert_eq!(link.pump().request, 0);
    lalia_device_clock(Some(&mut link.device), micros);
    NOW.set(11);
    link.send(1, prepare(2, 12 + wire::GLOBAL_HOLD_US));
    link.send(1, prepare(3, 11));
    assert_eq!(link.pump().request, 0);
    link.send(1, prepare(4, 12));
    let opening = link.pump();
    assert_eq!(opening.request, 4);
    NOW.set(12);
    assert_eq!(link.event(&opening, 4).request, 0);
    link.send(1, prepare(4, 30));
    assert_eq!(link.pump().request, 0);
    link.quiet();

    let open = link.prepare(1, 5, Way::Hold, Some(20));
    link.send(1, prepare(5, 30));
    assert!(link.pump().capture);
    assert_eq!(lalia_device_deadline(Some(&link.device)), 20);
    link.tick(&open, Some(&[0.2; BLOCK]));
    link.tick(&open, Some(&[0.2; BLOCK]));
    NOW.set(20);
    let off = link.pump();
    assert!(off.live && !off.capture && !off.sending && off.request == 0);
    assert_eq!(lalia_device_deadline(Some(&link.device)), 0);
    link.tick(&open, Some(&[0.2; BLOCK]));
    link.quiet();

    let local = link.talk(1, 6);
    NOW.set(i64::MAX);
    link.tick(&local, Some(&[0.2; BLOCK]));
    link.tick(&local, Some(&[0.2; BLOCK]));
    assert!(link.pump().sending);
    let frame = Reader::new(Lane::Encoded).read(&link.media).unwrap();
    assert!(matches!(frame.message, Message::Encoded { request, .. } if request == id(6)));
}

#[test]
fn a_burst_wakes_the_worker_again_until_both_lines_are_drained() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let listen = || {
        let ends = pair();
        let woken = Arc::new(AtomicBool::new(false));
        let tell = Arc::clone(&woken);
        ends[1].wakes(Some(Box::new(move || tell.store(true, Ordering::Relaxed))));
        (ends, move || woken.swap(false, Ordering::Relaxed))
    };
    let (controls, command) = listen();
    let (packets, packet) = listen();
    let mut link = Link::with_lines(controls, packets);
    for _ in 0..32 {
        link.send(1, Message::Open);
    }
    link.send(2, Message::Open);
    for sequence in 0..65 {
        link.send(
            1,
            Message::Received {
                stream: id(1),
                arrival_us: 1,
                packet: Packet::new(sequence, &[0; 40]).unwrap(),
            },
        );
    }
    assert!(command() && packet());
    assert_eq!(link.pump().generation, 1);
    // No new writes, ticks or device events to get the worker going again.
    assert!(command() && packet());
    assert_eq!(link.pump().generation, 2);
    assert!(!command() && !packet());
}

#[test]
fn close_is_terminal_and_stale_device_completions_cannot_reopen_capture() {
    let mut link = Link::new();
    link.open(4);
    link.send(
        4,
        Message::Prepare {
            request: id(1),
            way: Way::Hold,
            deadline_us: None,
        },
    );
    let pending = link.pump();
    link.send(
        4,
        Message::Gate {
            request: id(1),
            open: false,
        },
    );
    link.send(
        4,
        Message::Gate {
            request: id(1),
            open: true,
        },
    );
    link.pump();
    assert_eq!(link.event(&pending, 4).request, 0);
    let old = link.talk(4, 2);
    link.send(4, Message::Open);
    link.send(3, Message::Close);
    assert!(link.pump().capture);
    link.send(4, Message::Close);
    link.send(4, Message::Close);
    link.send(4, Message::Open);
    link.send(
        4,
        Message::Prepare {
            request: id(3),
            way: Way::Hold,
            deadline_us: None,
        },
    );
    assert_eq!(link.pump().generation, 0);
    link.response(4, Message::Closed);
    link.quiet();
    link.open(5);
    link.send(
        5,
        Message::Prepare {
            request: id(2),
            way: Way::Hold,
            deadline_us: None,
        },
    );
    link.pump();
    for event in [0, 2, 3, 4] {
        let current = link.event(&old, event);
        assert!(current.live && !current.capture && current.request == 2);
    }
    link.quiet();
}

#[test]
fn the_same_press_sends_before_during_and_after_speaker_recovery() {
    let mut link = Link::new();
    link.send(1, Message::Open);
    let talk = link.prepare(1, 1, Way::Hold, Some(2_000_000));
    assert!(!talk.live);
    let tone = &[0.2; BLOCK];
    let mut reader = Reader::new(Lane::Encoded);
    let packet = |link: &Link, reader: &mut Reader, seq| {
        let Message::Encoded {
            request, packet, ..
        } = reader.read(&link.media).unwrap().message
        else {
            panic!()
        };
        assert_eq!((request, packet.sequence()), (id(1), seq));
    };
    link.record(&talk, tone, 1.);
    link.record(&talk, tone, 1.);
    let live = link.event(&talk, 2);
    packet(&link, &mut reader, 0);
    link.response(
        1,
        Message::Ready {
            recovery: None,
            route: Route::Duplex,
        },
    );
    // Lose playback with one queued packet and half of the next.
    for _ in 0..3 {
        link.record(&talk, tone, 1.);
    }
    let lost = link.event(&live, 10);
    assert!(!lost.live && lost.capture);
    link.response(
        1,
        Message::OutputLost {
            loss: id(1),
            chosen: false,
            input: false,
        },
    );
    packet(&link, &mut reader, 1);
    link.record(&talk, tone, 1.);
    assert!(link.pump().capture);
    packet(&link, &mut reader, 2);
    let token = Recovery {
        loss: id(1),
        request: id(7),
    };
    link.send(1, Message::Revalidate(token));
    let opening = link.pump();
    assert!(!link.event(&live, 2).live);
    let resumed = link.event(&opening, 2);
    assert!(resumed.live && resumed.capture && resumed.request == 1);
    assert_eq!(lalia_device_deadline(Some(&link.device)), 2_000_000);
    link.response(
        1,
        Message::Ready {
            recovery: Some(token),
            route: Route::Duplex,
        },
    );
    link.record(&talk, tone, 1.);
    link.record(&talk, tone, 1.);
    link.pump();
    packet(&link, &mut reader, 3);
    // The original microphone's failure must still close it.
    assert!(!link.event(&talk, 3).capture);
    link.mic_response(1, 1, Microphone::Failed);
    link.quiet();
}

#[test]
fn successive_interruptions_cancel_half_packets_and_overtaken_reopens() {
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    link.tick(&talk, Some(&[0.2; BLOCK]));
    let first = link.event(&talk, 0);
    assert!(!first.live && !first.capture && first.request == 0);
    link.response(
        1,
        Message::OutputLost {
            loss: id(1),
            chosen: false,
            input: true,
        },
    );
    let token = Recovery {
        loss: id(1),
        request: id(7),
    };
    link.send(1, Message::Revalidate(token));
    let opening = link.pump();
    assert_eq!(opening.recovery, 7);
    let second = link.event(&opening, 0);
    assert_eq!(second.loss, 2);
    link.response(
        1,
        Message::OutputLost {
            loss: id(2),
            chosen: false,
            input: true,
        },
    );
    link.send(1, Message::Revalidate(token));
    link.send(
        1,
        Message::Prepare {
            request: id(8),
            way: Way::Hold,
            deadline_us: None,
        },
    );
    link.send(
        1,
        Message::Gate {
            request: id(8),
            open: true,
        },
    );
    link.send(
        1,
        Message::Bind {
            stream: id(1),
            account: [9; 32],
            kind: Kind::Voice,
        },
    );
    assert_eq!(link.pump().recovery, 0);
    let current = Recovery {
        loss: id(2),
        request: id(7),
    };
    link.send(1, Message::Revalidate(current));
    let opening2 = link.pump();
    assert!(!link.event(&opening, 2).live);
    link.quiet();
    let resumed = link.event(&opening2, 2);
    // It was asked for while there was no speaker, and is not open yet.
    assert!(resumed.live && resumed.request == 8 && !resumed.capture);
    link.response(
        1,
        Message::Ready {
            recovery: Some(current),
            route: Route::Duplex,
        },
    );
    link.send(
        1,
        Message::Gate {
            request: id(1),
            open: true,
        },
    );
    link.send(
        1,
        Message::Bind {
            stream: id(2),
            account: [9; 32],
            kind: Kind::Voice,
        },
    );
    assert!(!link.pump().capture);
    let fresh = link.talk(1, 9);
    link.tick(&fresh, Some(&[0.1; BLOCK]));
    link.pump();
    link.quiet();
}

/// Whatever ends a press, the loudness comes back, and it never steps.
#[hegel::test(test_cases = 128)]
fn playback_is_softer_only_while_my_sound_comes(tc: TestCase) {
    // A constant sound shows the loudness in each sample.
    const FILM: f32 = 0.1;
    // The way down is 6 dB in 50 ms. The way up takes four times as long.
    const STEP: f32 = FILM * 0.5 / 2400. * 1.01;
    let mut link = Link::new();
    let (mut call, mut request) = (1, 0);
    let mut state = link.open(call);
    let mut echoes = tc.draw(gs::booleans());
    lalia_device_echoes(Some(&mut link.device), echoes);
    let mut last = None::<f32>;
    let (mut soft, mut full) = (0, 0);
    // With an open microphone my voice makes the others softer. The key does
    // it by itself. The ear hears me for some blocks more.
    let (mut way, mut hears) = (Way::Hold, 0);
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(40)) {
        match tc.draw(gs::integers::<u8>().max_value(8)) {
            0..=3 if !state.capture => {
                request += 1;
                hears = 0;
                way = [Way::Hold, Way::Speak, Way::Open]
                    [tc.draw(gs::integers::<usize>().max_value(2))];
                let (request, open) = (id(request), true);
                link.send(
                    call,
                    Message::Prepare {
                        request,
                        way,
                        deadline_us: None,
                    },
                );
                link.send(call, Message::Gate { request, open });
                let pending = link.pump();
                link.event(&pending, 4);
                link.send(call, Message::Gate { request, open });
                state = link.pump();
            }
            0..=3 if request != 0 => {
                let (request, open) = (id(request), false);
                link.send(call, Message::Gate { request, open });
                state = link.pump();
            }
            4 | 5 => {
                echoes = tc.draw(gs::booleans());
                lalia_device_echoes(Some(&mut link.device), echoes);
            }
            6 if state.capture => state = link.event(&state, 3),
            7 => {
                let lost = link.event(&state, 0);
                request += 1;
                link.send(
                    call,
                    Message::Revalidate(Recovery {
                        loss: id(lost.loss),
                        request: id(request),
                    }),
                );
                let opening = link.pump();
                state = link.event(&opening, 2);
                (last, soft, full) = (None, 0, 0);
            }
            8 => {
                link.send(call, Message::Close);
                link.pump();
                call += 1;
                link.send(call, Message::Open);
                let pending = link.pump();
                state = link.event(&pending, 2);
                (last, soft, full) = (None, 0, 0);
            }
            _ => {}
        }
        assert!(state.live);
        // The speaker may ask between two microphone blocks.
        let dry = tc.draw(gs::integers::<u8>().max_value(60));
        // I talk up to this block. The pause can be longer than the ear holds.
        let stops = tc.draw(gs::integers::<u8>().max_value(70));
        for n in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(70)) {
            let talks = n < stops;
            let mic = (state.capture && n != dry).then_some(&[0.05; BLOCK]);
            if let Some(mic) = mic {
                link.record(&state, mic, f32::from(talks));
                hears = if talks { 40 } else { hears.max(1) - 1 };
            }
            let mut output = [[1.; 2]; BLOCK];
            assert!(lalia_device_tick(
                Some(&mut link.device),
                Some(&state),
                Some(&[[FILM; 2]; BLOCK]),
                Some(&mut output)
            ));
            (soft, full) = if mic.is_some() && echoes && (way == Way::Hold || hears > 0) {
                (soft + 1, 0)
            } else {
                (0, full + 1)
            };
            for [left, right] in output {
                assert_eq!(left, right);
                if let Some(last) = last {
                    assert!((left - last).abs() <= STEP, "{last} to {left}");
                    // The limiter holds 5 ms.
                    if soft > 6 {
                        assert!((left - FILM / 2.).abs() < 1e-4, "{left} while I talk");
                    }
                    if full > 21 {
                        assert!((left - FILM).abs() < 1e-4, "{left} is not back");
                    }
                }
                last = last.map(|_| left);
            }
            last = last.or(Some(output[BLOCK - 1][0]));
            state = link.pump();
        }
    }
}

#[hegel::test(test_cases = 64)]
fn local_playback_changes_the_echo_reference_but_not_the_live_encode(tc: TestCase) {
    let mic_level = f32::from(tc.draw(gs::integers::<u8>())) / 255.;
    let period = tc.draw(gs::integers::<usize>().min_value(8).max_value(480));
    // Include peaks beyond unity, as from two players sharing a bus.
    let media_level = f32::from(tc.draw(gs::integers::<u8>().min_value(1))) / 125.;
    let half = tc.draw(gs::integers::<usize>().min_value(1).max_value(240));
    let record = |media: &Stereo| {
        let mut link = Link::new();
        link.open(1);
        let talk = link.talk(1, 1);
        let mut packets = Vec::new();
        let mut output = [[0.; 2]; BLOCK];
        let mut reader = Reader::new(Lane::Encoded);
        for n in 0..20 {
            let mic = std::array::from_fn(|i| {
                if (i + n * BLOCK) % period < period / 2 {
                    mic_level
                } else {
                    -mic_level
                }
            });
            link.record(&talk, &mic, 0.);
            assert!(lalia_device_tick(
                Some(&mut link.device),
                Some(&talk),
                Some(media),
                Some(&mut output)
            ));
            assert_eq!(
                output.iter().any(|s| s[0].abs() > 0.0001),
                media[0][0] != 0.
            );
            link.pump();
            if n % 2 == 1 {
                let frame = reader.read(&link.media).unwrap();
                packets.push(frame.encode().unwrap().as_ref().to_vec());
            }
        }
        packets
    };

    let tone = std::array::from_fn(|i| {
        [if (i / half).is_multiple_of(2) {
            media_level
        } else {
            -media_level
        }; 2]
    });
    assert_eq!(record(&tone), record(&[[0.; 2]; BLOCK]));
}

#[test]
fn post_grant_failure_is_once_only_and_remote_playout_survives() {
    post_grant_failure(3, Microphone::Failed);
    post_grant_failure(9, Microphone::Refused);
}

fn post_grant_failure(event: u8, reason: Microphone) {
    let mut link = Link::new();
    link.open(1);
    let request = id(1);
    let talk = link.talk(1, 1);
    link.send(
        1,
        Message::Rate {
            request,
            rate: Rate::Medium,
            loss: 7,
        },
    );
    link.pump();
    let mut samples = [0.; BLOCK];
    for (i, sample) in samples.iter_mut().enumerate() {
        *sample = (f32::from(u16::try_from(i).unwrap()) * 0.05).sin() * 0.2;
    }
    for _ in 0..2 {
        link.tick(&talk, Some(&samples));
    }
    assert!(link.pump().sending);
    link.mic_response(1, 1, Microphone::Runs);
    let frame = Reader::new(Lane::Encoded).read(&link.media).unwrap();
    let Message::Encoded {
        request: r, packet, ..
    } = frame.message
    else {
        panic!()
    };
    assert_eq!(
        (frame.generation, r, packet.sequence(), packet.opus().len()),
        (id(1), request, 0, 60)
    );
    let stream = id(1);
    let received = Message::Received {
        stream,
        arrival_us: u64::MAX - 20000,
        packet,
    };
    link.send(2, received);
    link.send(1, received);
    link.pump(); // media before bind is not retained
    link.send(
        1,
        Message::Bind {
            stream,
            account: [5; 32],
            kind: Kind::Voice,
        },
    );
    link.pump();
    let silence = [[0.; 2]; BLOCK];
    // A second packet is waiting to go out when the microphone is lost.
    for _ in 0..2 {
        link.tick(&talk, Some(&samples));
    }
    let listen = link.event(&talk, event);
    assert!(listen.live && !listen.capture && !listen.sending);
    assert_eq!(listen.request, 0);
    link.mic_response(1, 1, reason);
    link.event(&talk, event);
    link.event(&talk, 4);
    for _ in 0..2 {
        link.tick(&talk, Some(&samples));
    }
    link.pump();
    link.quiet();
    for _ in 0..6 {
        assert_eq!(link.tick(&listen, None), silence);
    }
    link.send(1, received);
    link.pump();
    for _ in 0..4 {
        assert_eq!(link.tick(&listen, None), silence);
    }
    assert_ne!(link.tick(&listen, None), silence);
    link.send(1, Message::Flush(stream));
    link.send(1, received);
    link.pump();
    assert_eq!(link.tick(&listen, None), silence);
    link.quiet();
}

#[test]
fn permission_withdrawn_while_listening_ends_only_that_request() {
    let mut link = Link::new();
    link.open(1);
    let old = link.listen(1, 7, Way::Speak);
    for _ in 0..2 {
        link.tick(&old, Some(&[0.1; BLOCK]));
    }
    let listening = link.pump();
    assert!(listening.capture && !listening.sending);
    link.mic_response(1, 7, Microphone::Runs);
    link.quiet();
    let stopped = link.event(&listening, 9);
    assert!(stopped.live && !stopped.capture && !stopped.sending);
    link.mic_response(1, 7, Microphone::Refused);
    link.quiet();

    // A late denial and samples from the old opening cannot affect a new one.
    let fresh = link.talk(1, 8);
    assert!(link.event(&listening, 9).capture);
    link.record(&listening, &[0.1; BLOCK], 1.);
    link.tick(&fresh, Some(&[0.; BLOCK]));
    link.pump();
    link.mic_response(1, 8, Microphone::Runs);
    link.quiet();
    link.tick(&fresh, Some(&[0.; BLOCK]));
    assert!(link.pump().sending);
    let frame = Reader::new(Lane::Encoded).read(&link.media).unwrap();
    assert!(matches!(frame.message, Message::Encoded { request, .. } if request == id(8)));
    link.quiet();
}

#[test]
fn a_full_line_discards_oldest_unstarted_speech_without_ending_capture() {
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    // Fill the line itself before any audio exists, then account for
    // exactly those bytes when opening the reader.
    let mut filled = 0;
    loop {
        match (&link.device.media).write(&[0; 4096]) {
            Ok(n) if n > 0 => filled += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            _ => panic!("could not fill the line"),
        }
    }
    for _ in 0..40 {
        link.tick(&talk, Some(&[0.1; BLOCK]));
        assert!(link.pump().capture);
    }
    std::io::Read::read_exact(&mut &link.media, &mut vec![0; filled]).unwrap();
    assert!(link.pump().capture);
    let mut reader = Reader::new(Lane::Encoded);
    for seq in 11..20 {
        let Message::Encoded {
            request, packet, ..
        } = reader.read(&link.media).unwrap().message
        else {
            panic!()
        };
        assert_eq!((request, packet.sequence()), (id(1), seq));
    }
    link.quiet();
}

#[hegel::test(test_cases = 128)]
fn capture_requires_both_current_grants_across_interrupted_ticks(tc: TestCase) {
    let mut link = Link::new();
    let mut state = link.open(1);
    let mut pending = None;
    let mut granted = false;
    let mut talking = false;
    let mut half = false;
    let mut ticks = 0u32;
    let mut callbacks = vec![state];
    for serial in 1..=72 {
        let mut response = None;
        let mut media = false;
        let mut prepared = false;
        match tc.draw(gs::integers::<u8>().max_value(9)) {
            0 | 1 if !talking => {
                pending = Some(id(serial));
                granted = false;
                prepared = true;
                link.send(
                    1,
                    Message::Prepare {
                        request: id(serial),
                        way: Way::Hold,
                        deadline_us: None,
                    },
                );
            }
            action @ 2..=4 => {
                let token = if action == 4 {
                    callbacks[tc.draw(gs::integers::<usize>().max_value(callbacks.len() - 1))]
                } else {
                    state
                };
                let success = action != 3;
                if let Some(request) = pending
                    && token.request == request.get()
                    && (!success || !granted)
                {
                    let state = if success {
                        Microphone::Ready
                    } else {
                        Microphone::Failed
                    };
                    response = Some(Message::Mic { request, state });
                    granted = success;
                    if !success {
                        pending = None;
                        talking = false;
                    }
                }
                link.event(&token, if success { 4 } else { 3 });
            }
            action @ 5..=7 => {
                let request = if action == 7 {
                    id(serial)
                } else {
                    pending.unwrap_or(id(serial))
                };
                let open = action != 6;
                link.send(1, Message::Gate { request, open });
                if pending == Some(request) {
                    talking = granted && open;
                    if !open {
                        pending = None;
                        granted = false;
                    }
                }
            }
            _ => {
                link.tick(&state, Some(&[0.2; BLOCK]));
                media = talking && half;
                half = talking && !half;
                ticks += u32::from(talking);
            }
        }
        if !talking {
            half = false;
        }
        state = link.pump();
        assert_eq!(state.request, pending.map_or(0, Serial::get));
        assert_eq!(state.capture, talking);
        if prepared {
            callbacks.push(state);
        }
        if let Some(message) = response {
            link.response(1, message);
        }
        if media {
            let Message::Encoded {
                request, packet, ..
            } = Reader::new(Lane::Encoded)
                .read(&link.media)
                .unwrap()
                .message
            else {
                panic!()
            };
            assert_eq!(
                (Some(request), packet.sequence()),
                (pending, (ticks - 2) / 2)
            );
        }
        link.quiet();
    }
}

#[test]
fn only_the_current_open_gate_accepts_sound_even_from_a_late_microphone() {
    let mut link = Link::new();
    link.open(1);
    link.send(
        1,
        Message::Prepare {
            request: id(1),
            way: Way::Hold,
            deadline_us: None,
        },
    );
    let pending = link.pump();
    let granted = link.event(&pending, 4);
    link.response(
        1,
        Message::Mic {
            request: id(1),
            state: Microphone::Ready,
        },
    );
    let samples = [0.9; BLOCK];
    for state in [pending, granted] {
        link.record(&state, &samples, 1.);
        assert!(!link.pump().capture);
        link.quiet();
    }
    link.send(
        1,
        Message::Gate {
            request: id(1),
            open: true,
        },
    );
    let first = link.pump();
    link.record(&first, &samples, 1.);
    link.pump();
    link.mic_response(1, 1, Microphone::Runs);
    link.send(
        1,
        Message::Gate {
            request: id(1),
            open: false,
        },
    );
    let next = link.talk(1, 2);
    link.record(&first, &samples, 1.);
    // Ten seconds without a block. A source that wakes up slowly has not
    // failed: only the sound system knows that, and then it says so.
    for _ in 0..1000 {
        assert_eq!(link.tick(&next, None), [[0.; 2]; BLOCK]);
        assert!(link.pump().capture);
    }
    link.quiet();
    link.record(&next, &samples, 1.);
    assert!(link.pump().capture);
    link.mic_response(1, 2, Microphone::Runs);
    link.quiet();
    link.record(&next, &samples, 1.);
    assert!(link.pump().capture);
    let frame = Reader::new(Lane::Encoded).read(&link.media).unwrap();
    assert!(matches!(frame.message, Message::Encoded { request, .. } if request == id(2)));
}

#[test]
fn input_rebuffer_discards_partial_capture_without_changing_rate_or_permission() {
    use crate::rate::Rate;
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    link.send(
        1,
        Message::Rate {
            request: id(1),
            rate: Rate::Low,
            loss: 3,
        },
    );
    link.pump();
    link.tick(&talk, Some(&[0.8; BLOCK]));
    assert!(link.event(&talk, 6).capture);
    for _ in 0..4 {
        link.tick(&talk, None);
        assert!(link.pump().capture);
    }
    link.tick(&talk, Some(&[0.; BLOCK]));
    link.pump();
    link.quiet();
    link.tick(&talk, Some(&[0.; BLOCK]));
    assert!(link.pump().capture);
    let Message::Encoded {
        request, packet, ..
    } = Reader::new(Lane::Encoded)
        .read(&link.media)
        .unwrap()
        .message
    else {
        panic!()
    };
    assert_eq!(request, id(1));
    // One discarded block and two fresh ones. No microphone time elapsed
    // in the four intervening playback blocks.
    assert_eq!((packet.sequence(), packet.opus().len()), (0, 40));
    for _ in 0..1000 {
        assert!(link.event(&talk, 6).capture);
        link.tick(&talk, None);
        assert!(link.pump().capture);
    }
    link.quiet();
    link.send(
        1,
        Message::Gate {
            request: id(1),
            open: false,
        },
    );
    assert!(!link.pump().capture);
    assert!(!link.event(&talk, 6).capture);
    let next = link.talk(1, 2);
    link.tick(&next, Some(&[0.; BLOCK]));
    link.event(&talk, 6);
    link.tick(&next, Some(&[0.; BLOCK]));
    assert!(link.pump().capture);
    let Message::Encoded { request, .. } = Reader::new(Lane::Encoded)
        .read(&link.media)
        .unwrap()
        .message
    else {
        panic!()
    };
    assert_eq!(request, id(2));
    link.quiet();
}

#[test]
fn the_first_microphone_block_cannot_hide_a_played_second() {
    let mut link = Link::new();
    let state = link.open(1);
    for _ in 0..99 {
        link.tick(&state, None);
    }
    let talk = link.talk(1, 1);
    link.tick(&talk, Some(&[0.1; BLOCK]));
    link.pump();
    link.mic_response(1, 1, Microphone::Runs);
    assert_eq!(link.seconds(), 1);

    // A slow reader needs just one reminder, even after a long pause.
    for _ in 0..4000 {
        link.tick(&talk, None);
    }
    link.pump();
    assert_eq!(link.seconds(), 1);
}

#[test]
fn a_cold_or_stopped_speaker_costs_no_word_and_no_film_time() {
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    let mut decoder = crate::codec::Decoder::new().unwrap();
    let mut reader = Reader::new(Lane::Encoded);
    for n in 0..500 {
        // Only the middle second has any playback at all.
        if (200..300).contains(&n) {
            link.tick(&talk, None);
        }
        let tone = std::array::from_fn(|i| (i as f32 * std::f32::consts::TAU / 48.).sin() * 0.3);
        link.record(&talk, &tone, 1.);
        assert!(link.pump().capture);
        if n == 0 {
            link.mic_response(1, 1, Microphone::Runs);
        }
        assert_eq!(link.seconds(), usize::from(n == 299));
        if n % 2 == 1 {
            let frame = reader.read(&link.media).unwrap();
            let Message::Encoded {
                request, packet, ..
            } = frame.message
            else {
                panic!("no voice packet")
            };
            assert_eq!((request, packet.sequence()), (id(1), n / 2));
            let mut heard = [0.; 2 * BLOCK];
            let input = crate::codec::Input::Packet(packet.opus());
            decoder.decode(input, &mut heard).unwrap();
            assert!(heard.iter().any(|s| s.abs() > 0.05));
        }
        link.quiet();
    }
}

#[test]
fn playback_cannot_advance_or_interrupt_an_open_microphone() {
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    for _ in 0..6 {
        link.tick(&talk, None);
    }
    assert!(link.pump().capture);
    link.quiet();
    link.tick(&talk, Some(&[0.2; BLOCK]));
    link.tick(&talk, None);
    assert!(link.pump().capture);
    link.quiet();
    link.tick(&talk, Some(&[0.2; BLOCK]));
    assert!(link.pump().sending);
    let frame = Reader::new(Lane::Encoded).read(&link.media).unwrap();
    assert!(matches!(frame.message, Message::Encoded { packet, .. } if packet.sequence() == 0));
    // Only the input device can report its own failure.
    let listen = link.event(&talk, 3);
    assert!(listen.live && !listen.capture);
    link.response(
        1,
        Message::Mic {
            request: id(1),
            state: Microphone::Failed,
        },
    );
    link.quiet();
    link.send(2, Message::Open);
    let opening = link.pump();
    assert_eq!(link.event(&opening, 5).generation, 0);
    link.response(2, Message::Closed);
    assert_eq!(link.event(&opening, 2).generation, 0);
    link.quiet();
    link.open(3);
}

#[test]
fn letting_go_purges_unsent_speech_and_reused_stream_ids_are_fatal() {
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    let bind = Message::Bind {
        stream: id(3),
        account: [3; 32],
        kind: Kind::Voice,
    };
    link.send(1, bind);
    link.pump();
    for _ in 0..2 {
        link.tick(&talk, Some(&[0.1; BLOCK]));
    }
    link.send(
        1,
        Message::Gate {
            request: id(1),
            open: false,
        },
    );
    let current = link.pump();
    assert!(!current.capture && current.request == 0);
    link.quiet();
    link.open(2);
    link.send(2, bind);
    assert!(!lalia_device_pump(
        Some(&mut link.device),
        Some(&mut State::default())
    ));
}

/// Two people, told apart by their tones.
#[test]
fn volume_changes_one_person_until_they_are_bound_again() {
    let mut link = Link::new();
    link.open(1);
    let bind = |n: u64, who: u8| Message::Bind {
        stream: id(n),
        account: [who; 32],
        kind: Kind::Voice,
    };
    let mut speakers = [Encoder::new().unwrap(), Encoder::new().unwrap()];
    // Both tones fit into a block a whole number of times.
    let wave = |hz: f32, i: usize| std::f32::consts::TAU * hz * i as f32 / 48_000.;
    let mut at = 0u64;
    // The power of both, for the streams that they have now.
    let mut hear = |link: &mut Link, streams: [u64; 2]| {
        let mut power = [0f32; 2];
        for n in 0..100u16 {
            for (who, encoder) in speakers.iter_mut().enumerate() {
                let hz = [400., 1000.][who];
                let tone = std::array::from_fn(|i| 0.05 * wave(hz, i).sin());
                let Some(opus) = encoder.capture(at * 480, &tone).unwrap() else {
                    continue;
                };
                let packet = Packet::new(u32::try_from(at / 2).unwrap(), opus).unwrap();
                link.send(
                    1,
                    Message::Received {
                        stream: id(streams[who]),
                        arrival_us: at * 10_000,
                        packet,
                    },
                );
            }
            let state = link.pump();
            let output = link.tick(&state, None);
            at += 1;
            if n < 50 {
                continue;
            }
            for (who, hz) in [400., 1000.].into_iter().enumerate() {
                let (mut re, mut im) = (0., 0.);
                for (i, [left, _]) in output.iter().enumerate() {
                    re += left * wave(hz, i).cos();
                    im += left * wave(hz, i).sin();
                }
                power[who] += re * re + im * im;
            }
        }
        power
    };
    link.send(1, bind(1, 7));
    link.send(1, bind(2, 8));
    let both = hear(&mut link, [1, 2]);
    assert!(both[0] > 0. && both[1] > 0.);
    let near = |a: f32, b: f32| (a / b - 1.).abs() < 0.1;

    let volume = |stream, percent| Message::Volume {
        stream: id(stream),
        percent,
    };
    link.send(1, volume(1, 50));
    let half = hear(&mut link, [1, 2]);
    assert!(near(half[0] * 4., both[0]) && near(half[1], both[1]));
    link.send(1, volume(1, 0));
    let mute = hear(&mut link, [1, 2]);
    assert!(mute[0] < both[0] * 1e-4 && near(mute[1], both[1]));

    // A return starts at the level that was sent. Nothing hears the old one.
    link.send(1, Message::Flush(id(1)));
    link.send(1, bind(3, 7));
    link.send(1, volume(1, 0));
    let back = hear(&mut link, [3, 2]);
    assert!(
        near(back[0], both[0]) && near(back[1], both[1]),
        "{both:?} {half:?} {mute:?} {back:?}"
    );
}

/// A voice in the middle and an app with another tone in each ear.
#[test]
fn a_shared_app_keeps_its_two_channels_and_has_a_volume_of_its_own() {
    let mut link = Link::new();
    link.open(1);
    let bind = |n: u64, kind| Message::Bind {
        stream: id(n),
        // One device can bring both.
        account: [7; 32],
        kind,
    };
    let volume = |stream, percent| Message::Volume {
        stream: id(stream),
        percent,
    };
    let mut voice = Encoder::new().unwrap();
    let mut app = crate::codec::SharedEncoder::new().unwrap();
    let mut at = 0u32;
    // The voice, then the tones of the app where they belong, and elsewhere.
    let mut hear = |link: &mut Link, stream: u64| {
        let mut heard = [0.; 3];
        for n in 0..100 {
            let tone = tone(400., 0.05);
            let left = self::tone(1000., 0.1);
            let right = self::tone(2000., 0.1);
            let opus = voice.capture(u64::from(at) * 480, &tone).unwrap();
            if let Some(opus) = opus {
                let sequence = at / 2;
                let both = |i: usize| [left[i % BLOCK], right[i % BLOCK]];
                let sound = app.encode(&std::array::from_fn(both)).unwrap();
                for (stream, packet) in [
                    (1, Packet::new(sequence, opus)),
                    (stream, Packet::shared(sequence, sound)),
                    // Neither kind is taken for the other.
                    (1, Packet::shared(sequence, sound)),
                    (stream, Packet::new(sequence, opus)),
                ] {
                    let received = Message::Received {
                        stream: id(stream),
                        arrival_us: u64::from(at) * 10_000,
                        packet: packet.unwrap(),
                    };
                    link.send(1, received);
                }
            }
            let state = link.pump();
            let output = link.tick(&state, None);
            at += 1;
            if n < 60 {
                continue;
            }
            let [low, one, two] = [400., 1000., 2000.].map(|hz| level(&output, hz));
            for (heard, now) in
                heard
                    .iter_mut()
                    .zip([low[0].min(low[1]), one[0].min(two[1]), one[1].max(two[0])])
            {
                *heard += now / 40.;
            }
        }
        let mut ids = [[0; 32]; wire::MAX_STREAMS];
        // Only the voice counts as somebody who speaks.
        assert_eq!(lalia_device_speaking(Some(&link.device), Some(&mut ids)), 1);
        heard
    };
    link.send(1, bind(1, Kind::Voice));
    link.send(1, bind(2, Kind::App));
    let near = |a: f32, b: f32| (a / b - 1.).abs() < 0.1;
    let [voice, app, across] = hear(&mut link, 2);
    assert!(
        voice > 0.01 && near(app, 0.1) && across < 0.005,
        "{voice} {app} {across}"
    );
    link.send(1, volume(2, 50));
    let half = hear(&mut link, 2);
    assert!(near(half[0], voice) && near(half[1], 0.05), "{half:?}");
    // Another choice starts anew, and nothing of the last one is heard.
    link.send(1, bind(3, Kind::App));
    assert!(near(hear(&mut link, 3)[1], 0.1));
    let old = hear(&mut link, 2);
    assert!(near(old[0], voice) && old[1] < 0.001, "{old:?}");
    link.send(1, Message::Flush(id(3)));
    let gone = hear(&mut link, 3);
    assert!(near(gone[0], voice) && gone[1] < 0.001, "{gone:?}");
}

/// Two computers with sound cards of their own, in made time. Every packet of
/// the voice is a tone that tells its number modulo `TONES`, so the test hears
/// what a person hears: which word, in which order and how late.
struct Call {
    link: Link,
    state: State,
    words: Vec<[u8; 80]>,
    /// Between sentences only this is said.
    silence: [u8; 80],
    quiet: bool,
    waves: Vec<[(f32, f32); BLOCK]>,
    /// Real time in ns.
    now: u64,
    /// Their next word, when it is spoken to its end, and when it arrives.
    word: u64,
    spoken: u64,
    arrives: u64,
    /// When my speaker takes its next blocks, and how many at once.
    due: u64,
    takes: u64,
    /// How uneven the network is, in ns, and a source of chance for it.
    uneven: u64,
    chance: u64,
    /// The length of 10 ms on each sound card, in ns.
    theirs: u64,
    mine: u64,
    heard: Option<usize>,
    count: u64,
    /// After which word another one came that was not the next, and when, in ms.
    jumps: Vec<(u64, usize, usize)>,
    latest: u64,
    /// The next word when the first one was heard.
    first: u64,
    /// What the network held back since the last pause, in ms.
    behind: u64,
}

/// Their round is longer than any delay.
const TONES: usize = 24;

fn hz(word: usize) -> f32 {
    400. + 200. * f32::from(u8::try_from(word * 7 % TONES).unwrap())
}

impl Call {
    fn new(theirs: i64, mine: i64, takes: u64, uneven_ms: u64) -> Self {
        let mut link = Link::new();
        link.open(1);
        link.send(
            1,
            Message::Bind {
                stream: id(1),
                account: [7; 32],
                kind: Kind::Voice,
            },
        );
        let state = link.pump();
        let mut encoder = Encoder::new().unwrap();
        let mut words = Vec::new();
        // The second round has the past that every later one has as well.
        for block in 0..4 * TONES {
            let word = block / 2 % TONES;
            let tone = std::array::from_fn(|i| {
                let at = (block % 2 * BLOCK + i) as f32 / 48_000.;
                0.2 * (std::f32::consts::TAU * hz(word) * at).sin()
            });
            let at = u64::try_from(block * BLOCK).unwrap();
            if let Some(opus) = encoder.capture(at, &tone).unwrap() {
                words.push(opus.try_into().unwrap());
            }
        }
        words.drain(..TONES);
        let mut silence = [0; 80];
        for block in 4 * TONES..4 * TONES + 20 {
            let at = u64::try_from(block * BLOCK).unwrap();
            if let Some(opus) = encoder.capture(at, &[0.; BLOCK]).unwrap() {
                silence = opus.try_into().unwrap();
            }
        }
        let wave = |word| {
            std::array::from_fn(|i| {
                let at = std::f32::consts::TAU * hz(word) * i as f32 / 48_000.;
                (at.cos(), at.sin())
            })
        };
        let length = |ppm: i64| u64::try_from(10_000_000 + 10 * ppm).unwrap();
        Self {
            link,
            state,
            words,
            silence,
            quiet: false,
            waves: (0..TONES).map(wave).collect(),
            now: 0,
            word: 0,
            spoken: 2 * length(theirs),
            arrives: 2 * length(theirs),
            due: 0,
            takes,
            uneven: uneven_ms * 1_000_000 + 1,
            chance: 1,
            theirs: length(theirs),
            mine: length(mine),
            heard: None,
            count: 0,
            jumps: Vec::new(),
            latest: 0,
            first: 0,
            behind: 0,
        }
    }

    /// Their next word arrives, or my speaker takes its next blocks.
    fn step(&mut self, awake: bool) {
        if self.arrives <= self.due || !awake {
            self.now = self.arrives;
            let opus = match self.quiet {
                true => self.silence,
                false => self.words[usize::try_from(self.word).unwrap() % TONES],
            };
            self.link.send(
                1,
                Message::Received {
                    stream: id(1),
                    arrival_us: self.now / 1000,
                    packet: Packet::new(u32::try_from(self.word).unwrap(), &opus).unwrap(),
                },
            );
            self.link.pump();
            self.word += 1;
            self.spoken += 2 * self.theirs;
            self.travel();
            return;
        }
        self.now = self.due;
        for _ in 0..self.takes {
            self.due += self.mine;
            let sound = self.link.tick(&self.state, None);
            self.listen(&sound);
        }
    }

    fn travel(&mut self) {
        self.chance = self.chance.wrapping_mul(6_364_136_223_846_793_005) + 1;
        let late = (self.chance >> 33) % self.uneven;
        self.arrives = self.arrives.max(self.spoken + late);
    }

    /// The last block was made up, or a part of it.
    fn fills(&self) -> bool {
        let engine = &self.link.device.call.as_ref().unwrap().engine;
        engine.streams[&1].voiced != engine.next
    }

    fn listen(&mut self, sound: &Stereo) {
        // The strongest tone of the middle, away from the edges of a word.
        let power = |word: usize| {
            let (mut re, mut im) = (0., 0.);
            for ([left, _], (cos, sin)) in sound.iter().zip(&self.waves[word]) {
                re += left * cos;
                im += left * sin;
            }
            (re * re + im * im) / (LIFT * LIFT)
        };
        let all: [f32; TONES] = std::array::from_fn(power);
        let sum = all.iter().sum::<f32>().max(4.);
        let there = |word: usize| all[word] >= 0.25 * sum;
        let best = (0..TONES).max_by(|&a, &b| all[a].total_cmp(&all[b]));
        // Words overlap, so one can be there and never alone. One that is
        // lost is not there at all.
        let best = match self.heard {
            Some(word) if there((word + 1) % TONES) => (word + 1) % TONES,
            Some(word) if there(word) => return,
            // What fills a gap is no word, and can sound like the one before
            // the last.
            _ if self.fills() => return,
            _ => match best.filter(|&word| all[word] >= 0.6 * sum.max(100.)) {
                Some(best) => best,
                None => return,
            },
        };
        let before = self.heard.replace(best);
        let steps = before.map_or(0, |b| (best + TONES - b) % TONES);
        if let Some(before) = before.filter(|_| steps > 1) {
            self.jumps.push((self.now / 1_000_000, before, best));
        }
        self.count += u64::from(steps == 1);
        // Some were spoken and are still on their way.
        let late = (self.now + 2 * self.theirs).saturating_sub(self.spoken) / (2 * self.theirs);
        let last = usize::try_from(self.word + late).unwrap() + TONES;
        // How long ago the word was spoken to its end.
        let words = u64::try_from((last - 1 - best) % TONES).unwrap();
        self.latest = self.latest.max(words * 20);
    }

    /// My speaker stands still, and their voice keeps coming.
    fn sleep(&mut self, ns: u64) {
        let until = self.now + ns;
        while self.now < until {
            self.step(false);
        }
        self.due = self.now;
        // First comes the rest of the word that it stopped in.
        self.run(20);
        self.begins();
    }

    /// They let go of the key, and their numbers go on meanwhile, or not.
    fn fall_silent(&mut self, ns: u64, count: bool) {
        // What was said before is heard to its end.
        self.spoken += ns;
        if count {
            self.word += ns / (2 * self.theirs);
        }
        self.travel();
        while self.now + 2 * self.theirs < self.arrives {
            self.step(true);
        }
        self.begins();
    }

    /// Nothing gets through, and then all of it at once.
    fn stall(&mut self, ns: u64) {
        self.arrives = self.arrives.max(self.now + ns);
        self.behind += ns / 1_000_000;
    }

    /// They say nothing for a moment. So much is enough to catch up.
    fn pause(&mut self) {
        self.quiet = true;
        self.run(500);
        self.quiet = false;
        self.behind = 0;
        self.begins();
    }

    /// How late a word may be, in ms. Four packets wait at most, and one
    /// more is about to be spoken to its end. A speaker that takes more at
    /// once needs that much more, and so does what the network held back.
    fn bound(&self) -> u64 {
        100 + 20 * (self.takes - 1) + self.behind
    }

    fn run(&mut self, ms: u64) {
        let end = self.now + ms * 1_000_000;
        while self.now < end {
            self.step(true);
        }
    }

    /// The first word after a break comes in time. It is still to be spoken,
    /// and while it overlaps with the second one it is not clear.
    fn begins(&mut self) {
        self.jumps.clear();
        (self.count, self.latest, self.heard) = (0, 0, None);
        let start = self.now;
        while self.heard.is_none() {
            self.step(true);
            let ms = (self.now - start) / 1_000_000;
            assert!(ms <= self.bound() + 40, "nothing in the first {ms} ms");
        }
        self.first = self.word;
    }

    /// Everything is heard, in order and in time.
    fn talk(&mut self, seconds: u64) {
        self.run(1000 * seconds);
        let (words, jumps, latest) = (self.count, &self.jumps, self.latest);
        let (bound, spoken) = (self.bound(), self.word - self.first);
        assert!(
            jumps.is_empty() && latest <= bound && words + bound / 20 + 1 >= spoken,
            "after {} s: {words} of {spoken} words, {latest} ms late of {bound}, jumps (ms, from, to \
             of {TONES}): {jumps:?}; {} blocks at once",
            self.now / 1_000_000_000,
            self.takes,
        );
    }
}

#[hegel::test(test_cases = 24)]
fn every_word_is_heard_in_time_after_every_break(tc: TestCase) {
    let ppm = || tc.draw(gs::integers::<i64>().min_value(-300).max_value(300));
    let up_to = |max| tc.draw(gs::integers::<u64>().max_value(max));
    let mut call = Call::new(ppm(), ppm(), 1 + up_to(2), up_to(5));
    for _ in 0..=up_to(11) {
        match up_to(3) {
            // Up to 100 ms it could as well be a speaker that takes a lot.
            0 => call.sleep((150 + up_to(2850)) * 1_000_000),
            // In a shorter one the words from before are still heard.
            1 => call.fall_silent((200 + up_to(2800)) * 1_000_000, tc.draw(gs::booleans())),
            _ => call.stall((50 + up_to(150)) * 1_000_000),
        }
        call.talk(2);
        call.pause();
        call.talk(1);
    }
}

#[test]
fn every_word_is_heard_in_time_through_a_long_call() {
    for (theirs, mine, takes) in [(300, -300, 1), (-300, 300, 3)] {
        let mut call = Call::new(theirs, mine, takes, 5);
        for n in 0..100 {
            call.stall((50 + 37 * n % 151) * 1_000_000);
            call.talk(5);
            call.pause();
        }
    }
}

/// Three people and a film play all the time, each a tone of its own, so the
/// test hears each of them alone. What is drawn is all that happens to them at
/// once: switches, places, volumes, presses, lost packets, a network that
/// stands still, people who come and go.
struct Room {
    /// The same call four times. In each of the later ones, one person is
    /// silent: what is missing there is the part of this person.
    links: [Link; 4],
    state: State,
    people: [Person; 3],
    streams: u64,
    request: u64,
    positional: bool,
    echoes: bool,
    /// Blocks since the loudness of all has last changed its aim.
    soft: u32,
    full: u32,
    at: u64,
    /// None after a voice was cut off, which is meant to be at once.
    last: Option<[f32; 2]>,
}

struct Person {
    encoder: Encoder,
    /// Sends as many packets without a sound.
    silent: Encoder,
    stream: u64,
    place: i8,
    volume: u8,
    /// Blocks since their volume, their place, or their packets were disturbed.
    level: u32,
    moved: u32,
    whole: u32,
    held: Vec<[Packet; 2]>,
    /// So many packets are still held back.
    stands: u32,
}

const VOICE: f32 = 0.05;
const FILM: f32 = 0.04;
/// Whole periods in a block. The last two are the channels of the film.
const PITCH: [f32; 5] = [400., 700., 1100., 1900., 2600.];
const SECOND: u32 = 100;

fn tone(pitch: f32, level: f32) -> [f32; BLOCK] {
    std::array::from_fn(|i| level * (std::f32::consts::TAU * pitch * i as f32 / 48_000.).sin())
}

/// How loud a tone is in each ear.
fn level(sound: &Stereo, pitch: f32) -> [f32; 2] {
    let mut sums = [[0f32; 2]; 2];
    for (i, frame) in sound.iter().enumerate() {
        let (sin, cos) = (std::f32::consts::TAU * pitch * i as f32 / 48_000.).sin_cos();
        for (sum, v) in sums.iter_mut().zip(frame) {
            sum[0] += v * sin / 240.;
            sum[1] += v * cos / 240.;
        }
    }
    sums.map(|[a, b]| a.hypot(b))
}

impl Room {
    fn new() -> Self {
        let mut links: [Link; 4] = std::array::from_fn(|_| Link::new());
        let [state, ..] = links.each_mut().map(|link| link.open(1));
        let mut room = Self {
            links,
            state,
            people: std::array::from_fn(|_| Person {
                encoder: Encoder::new().unwrap(),
                silent: Encoder::new().unwrap(),
                stream: 0,
                place: 0,
                volume: 100,
                level: 0,
                moved: 0,
                whole: 0,
                held: Vec::new(),
                stands: 0,
            }),
            streams: 0,
            request: 0,
            positional: false,
            echoes: false,
            soft: 0,
            full: 0,
            at: 0,
            last: None,
        };
        (0..3).for_each(|who| room.bind(who));
        room
    }

    fn send(&mut self, g: u64, message: Message) {
        self.links.iter_mut().for_each(|link| link.send(g, message));
    }

    fn pump(&mut self) -> State {
        self.links.each_mut().map(Link::pump)[0]
    }

    /// The node tells a new stream its volume and place at once.
    fn bind(&mut self, who: usize) {
        self.streams += 1;
        let person = &mut self.people[who];
        person.stream = self.streams;
        (person.level, person.moved, person.whole) = (0, 0, 0);
        let (stream, account) = (id(self.streams), [who as u8; 32]);
        let (percent, degrees) = (person.volume, person.place);
        let kind = Kind::Voice;
        self.send(
            1,
            Message::Bind {
                stream,
                account,
                kind,
            },
        );
        self.send(1, Message::Volume { stream, percent });
        self.send(1, Message::Place { stream, degrees });
        self.state = self.pump();
    }

    fn press(&mut self) {
        self.request += 1;
        let (request, open) = (id(self.request), true);
        self.send(
            1,
            Message::Prepare {
                request,
                way: Way::Hold,
                deadline_us: None,
            },
        );
        self.send(1, Message::Gate { request, open });
        let pending = self.pump();
        for link in &mut self.links {
            link.event(&pending, 4);
        }
        self.send(1, Message::Gate { request, open });
        self.state = self.pump();
        assert!(self.state.capture);
    }

    fn act(&mut self, tc: &TestCase) {
        let up_to = |max| tc.draw(gs::integers::<u8>().max_value(max));
        let who = usize::from(up_to(2));
        let person = &mut self.people[who];
        let stream = id(person.stream);
        let act = up_to(9);
        let (pressed, key) = (self.state.capture, matches!(act, 5 | 6));
        match act {
            0 | 1 => {
                person.place = tc.draw(gs::integers::<i8>().min_value(-90).max_value(90));
                person.moved = 0;
                let degrees = person.place;
                self.send(1, Message::Place { stream, degrees });
            }
            2 => {
                person.volume = up_to(200);
                person.level = 0;
                if person.volume == 0 {
                    self.last = None;
                }
                let percent = person.volume;
                self.send(1, Message::Volume { stream, percent });
            }
            3 => {
                self.positional ^= true;
                self.people.iter_mut().for_each(|p| p.moved = 0);
                for link in &mut self.links {
                    lalia_device_positional(Some(&mut link.device), self.positional);
                }
            }
            4 => {
                self.echoes ^= true;
                for link in &mut self.links {
                    lalia_device_echoes(Some(&mut link.device), self.echoes);
                }
            }
            5 | 6 if !self.state.capture => self.press(),
            5 | 6 => {
                let (request, open) = (id(self.request), false);
                self.send(1, Message::Gate { request, open });
            }
            7 => person.stands = 1 + u32::from(up_to(9)),
            8 => {
                // Lost on the way. The next one tells.
                person.held.clear();
                person.stands = person.stands.max(1);
                person.whole = 0;
            }
            _ => {
                self.send(1, Message::Flush(stream));
                self.last = None;
                self.bind(who);
            }
        }
        self.state = self.pump();
        // Only the key ends a press.
        assert_eq!(self.state.capture, if key { !pressed } else { pressed });
    }

    /// 10 ms for everybody.
    fn block(&mut self, lose: Option<usize>) {
        for (who, person) in self.people.iter_mut().enumerate() {
            let sound = tone(PITCH[who], VOICE / LIFT);
            let sound = person.encoder.capture(self.at * 480, &sound).unwrap();
            let silent = person.silent.capture(self.at * 480, &[0.; BLOCK]).unwrap();
            if let (Some(sound), Some(silent)) = (sound, silent) {
                let sequence = u32::try_from(self.at / 2).unwrap();
                let packet = [sound, silent].map(|opus| Packet::new(sequence, opus).unwrap());
                if lose == Some(who) {
                    person.whole = 0;
                } else {
                    person.held.push(packet);
                }
                if person.stands > 0 {
                    person.stands -= 1;
                    person.whole = 0;
                    continue;
                }
                for [sound, silent] in person.held.drain(..) {
                    for (n, link) in self.links.iter_mut().enumerate() {
                        let message = Message::Received {
                            stream: id(person.stream),
                            arrival_us: self.at * 10_000,
                            packet: if n == who + 1 { silent } else { sound },
                        };
                        link.send(1, message);
                    }
                }
            }
        }
        self.state = self.pump();
        let film = [tone(PITCH[3], FILM), tone(PITCH[4], FILM)];
        let state = self.state;
        let sounds = self.links.each_mut().map(|link| {
            let mut sound = [[1.; 2]; BLOCK];
            if state.capture {
                link.record(&state, &[0.05; BLOCK], 0.);
            }
            assert!(lalia_device_tick(
                Some(&mut link.device),
                Some(&state),
                Some(&std::array::from_fn(|i| film.map(|ear| ear[i]))),
                Some(&mut sound)
            ));
            sound
        });
        (self.soft, self.full) = if self.state.capture && self.echoes {
            (self.soft + 1, 0)
        } else {
            (0, self.full + 1)
        };
        for person in &mut self.people {
            person.level += 1;
            person.moved += 1;
            person.whole += 1;
        }
        self.at += 1;
        self.pump();
        for link in &self.links {
            let second = self.at.is_multiple_of(u64::from(SECOND));
            assert_eq!(link.seconds(), usize::from(second), "seconds of sound");
        }
        self.smooth(&sounds[0]);
        self.judge(&sounds);
    }

    /// Nothing in the sound is steeper than the tones themselves.
    fn smooth(&mut self, sound: &Stereo) {
        let steep = |pitch: f32, level: f32| std::f32::consts::TAU * pitch / 48_000. * level;
        // Both ears together are as loud as the voice, so one is at most that.
        let voices: f32 = (0..3).map(|who| steep(PITCH[who], 2. * VOICE)).sum();
        let bound = 1.3 * (voices + steep(PITCH[4], FILM));
        let mut before = self.last;
        for &frame in sound {
            if let Some(last) = before {
                for (a, b) in last.into_iter().zip(frame) {
                    assert!((b - a).abs() <= bound, "{a} to {b} at block {}", self.at);
                }
            }
            before = before.map(|_| frame);
        }
        self.last = Some(sound[BLOCK - 1]);
    }

    /// Everybody is as loud, and where, as the last wish says.
    fn judge(&self, [sound, without @ ..]: &[Stereo; 4]) {
        let all = match (self.soft > 7, self.full > 22) {
            (true, _) => 0.5,
            (_, true) => 1.,
            _ => return,
        };
        let near = |is: f32, wants: f32| (is - wants).abs() <= 0.05 * wants + 0.0003;
        // Without anybody's voice: what a voice leaves behind a lost packet
        // is at the film's pitch as well.
        let film: Stereo = std::array::from_fn(|i| {
            std::array::from_fn(|ear| {
                without.iter().map(|all| all[i][ear]).sum::<f32>() - 2. * sound[i][ear]
            })
        });
        for (ear, pitch) in [(0, PITCH[3]), (1, PITCH[4])] {
            let is = level(&film, pitch);
            assert!(
                near(is[ear], FILM * all) && near(is[1 - ear], 0.),
                "film {is:?}"
            );
        }
        for (who, person) in self.people.iter().enumerate() {
            if person.whole < SECOND || person.level < 4 {
                continue;
            }
            let wants = VOICE * f32::from(person.volume) / 100. * all;
            let own = std::array::from_fn(|i| {
                let (all, others) = (sound[i], without[who][i]);
                [all[0] - others[0], all[1] - others[1]]
            });
            let is = level(&own, PITCH[who]);
            // Also on the way to another place.
            assert!(near(is[0].hypot(is[1]), wants), "{who} {is:?} not {wants}");
            if person.moved > 27 {
                let degrees = if self.positional { person.place } else { 0 };
                let (right, left) = ((f32::from(degrees) + 90.) / 2.).to_radians().sin_cos();
                assert!(
                    near(is[0], wants * left) && near(is[1], wants * right),
                    "{who} at {degrees}: {is:?} of {wants}"
                );
            }
        }
    }
}

#[hegel::test(test_cases = 64)]
fn everybody_stays_loud_and_in_place_whatever_happens_together(tc: TestCase) {
    let up_to = |max| tc.draw(gs::integers::<u32>().max_value(max));
    let mut room = Room::new();
    for _ in 0..=up_to(24) {
        for _ in 0..=up_to(3) {
            room.act(&tc);
        }
        let lose = (up_to(3) == 0).then(|| up_to(2) as usize);
        let lost = up_to(20);
        for n in 0..=up_to(60) {
            room.block(lose.filter(|_| n == lost));
        }
    }
    // A second without a change: as if it had always been so.
    (0..2 * SECOND + 30).for_each(|_| room.block(None));
}

/// Something loud, then the microphone closes in any way or its sound breaks
/// off, and what comes after it is silent. Nobody may hear the loud sound then,
/// whoever the ear hears.
#[hegel::test(test_cases = 128)]
fn nothing_from_before_goes_out_when_the_microphone_opens(tc: TestCase) {
    let up_to = |max| tc.draw(gs::integers::<u32>().max_value(max));
    let mut link = Link::new();
    let mut call = 1;
    link.open(call);
    for press in 1..=2 + up_to(4) {
        let way = [Way::Speak, Way::Hold, Way::Open][up_to(2) as usize];
        let mut state = link.listen(call, press.into(), way);
        let loud = press % 2 == 1;
        // The ear is not sure of anything, and then it may be.
        let (unsure, sure) = (up_to(30), up_to(1) * up_to(30));
        let broken = up_to(60);
        let mut decoder = crate::codec::Decoder::new().unwrap();
        for tick in 0..unsure + sure {
            if tick == broken {
                state = link.event(&state, 6);
                decoder = crate::codec::Decoder::new().unwrap();
            }
            let loud = loud && tick < broken;
            let sound: [f32; BLOCK] = std::array::from_fn(|i| {
                0.3 * f32::from(u8::from(loud)) * ((tick as usize * BLOCK + i) as f32 * 0.05).sin()
            });
            let how = f32::from(u8::from(tick >= unsure));
            link.record(&state, &sound, how);
            link.tick(&state, None);
            state = link.pump();
            while let Ok(frame) = Reader::new(Lane::Encoded).read(&link.media) {
                let Message::Encoded {
                    request, packet, ..
                } = frame.message
                else {
                    panic!("not a packet")
                };
                assert_eq!(request, id(press.into()));
                let mut heard = [0.; 2 * BLOCK];
                let input = crate::codec::Input::Packet(packet.opus());
                decoder.decode(input, &mut heard).unwrap();
                let peak = heard.iter().fold(0f32, |peak, x| peak.max(x.abs()));
                assert!(loud || peak < 0.003, "a sound from before goes out: {peak}");
            }
        }
        match up_to(1) {
            // A mute, another microphone, another way to talk: each closes it.
            0 => {
                let (request, open) = (id(press.into()), false);
                link.send(call, Message::Gate { request, open });
                assert!(!link.pump().capture);
            }
            _ => {
                link.send(call, Message::Close);
                link.pump();
                link.response(call, Message::Closed);
                call += 1;
                link.open(call);
            }
        }
    }
}

#[test]
fn the_latest_detection_sends_the_whole_word_in_one_turn() {
    thread_local! {
        static NOW: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }
    extern "C" fn clock() -> i64 {
        NOW.get()
    }
    let mut link = Link::new();
    lalia_device_clock(Some(&mut link.device), clock);
    link.open(1);
    let state = link.listen(1, 1, Way::Speak);
    let tone = std::array::from_fn(|i| (i as f32 * std::f32::consts::TAU / 48.).sin() * 0.3);
    for block in 0..18 {
        // The word begins in the second block and is recognized 16
        // blocks later. The first packet must go with the ninth.
        let sound = if block == 0 { &[0.; BLOCK] } else { &tone };
        let first = 1_000_000 + block * 10_000;
        // One block to capture and two in the noise suppressor.
        NOW.set(first + 30_000);
        link.record_at(&state, sound, f32::from(block == 17), first);
        let sent = link.pump().sending;
        assert_eq!(sent, block == 17);
        if block < 17 {
            link.quiet();
        }
    }
    let mut reader = Reader::new(Lane::Encoded);
    let mut decoder = crate::codec::Decoder::new().unwrap();
    for seq in 0..9 {
        let Message::Encoded {
            request,
            first_us,
            packet,
        } = reader.read(&link.media).unwrap().message
        else {
            panic!()
        };
        assert_eq!((request, packet.sequence()), (id(1), seq));
        assert_eq!(clock() - first_us, 200_000 - i64::from(seq) * 20_000);
        let mut heard = [0.; 2 * BLOCK];
        let input = crate::codec::Input::Packet(packet.opus());
        decoder.decode(input, &mut heard).unwrap();
        assert!(heard.iter().any(|s| s.abs() > 0.05));
    }
    link.quiet();
}

#[test]
fn the_first_sample_expires_before_a_write_even_when_the_second_is_fresh() {
    let mut link = Link::new();
    link.open(1);
    let state = link.talk(1, 1);
    for first in [700_000, 1_000_001, 700_001] {
        link.record_at(&state, &[0.2; BLOCK], 1., first);
        link.record_at(&state, &[0.2; BLOCK], 1., 1_000_000);
    }
    assert!(link.pump().capture);
    let frame = Reader::new(Lane::Encoded).read(&link.media).unwrap();
    let Message::Encoded {
        first_us, packet, ..
    } = frame.message
    else {
        panic!()
    };
    assert_eq!((first_us, packet.sequence()), (700_001, 2));
    link.quiet();
    for seq in 3..=4 {
        link.record_at(&state, &[0.2; BLOCK], 1., 700_000);
        link.record_at(&state, &[0.2; BLOCK], 1., 710_000);
        assert!(link.pump().capture);
        if seq == 3 {
            link.mic_response(1, 1, Microphone::Stale);
        }
        link.quiet();
    }
}

/// In each way to talk: what goes out, what the app is told, and that the
/// start of a word is not lost.
#[hegel::test(test_cases = 128)]
fn only_what_i_say_goes_out(tc: TestCase) {
    let up_to = |max| tc.draw(gs::integers::<u32>().max_value(max));
    let mut link = Link::new();
    link.open(1);
    let way = [Way::Speak, Way::Hold, Way::Open][up_to(2) as usize];
    let request = id(1);
    link.send(
        1,
        Message::Prepare {
            request,
            way,
            deadline_us: None,
        },
    );
    let pending = link.pump();
    link.event(&pending, 4);
    let state = Microphone::Ready;
    link.response(1, Message::Mic { request, state });
    let open = true;
    link.send(1, Message::Gate { request, open });
    let mut state = link.pump();
    assert!(state.capture && !state.sending);
    let needed = [0.2, 0.5, 1.][up_to(2) as usize];
    lalia_device_sure(Some(&mut link.device), needed);
    let (mut blocks, mut sent) = (0u32, Vec::new());
    // Of every block that the microphone took.
    let mut sure = Vec::new();
    // So many blocks after a word has begun, the detector says it.
    let late = up_to(16) as usize;
    for _ in 0..1 + up_to(5) {
        let (mine, count) = (tc.draw(gs::booleans()), 1 + up_to(80));
        for _ in 0..count {
            sure.push(mine);
            let said = sure.len() > late && sure[sure.len() - 1 - late];
            let how = if said { needed } else { needed - 0.1 };
            link.record(&state, &[0.1; BLOCK], how);
            blocks += 1;
            state = link.pump();
            if blocks == 1 {
                let state = Microphone::Runs;
                link.response(1, Message::Mic { request, state });
            }
            let mut packets = Vec::new();
            while let Ok(frame) = Reader::new(Lane::Encoded).read(&link.media) {
                let Message::Encoded { packet, .. } = frame.message else {
                    panic!("not a packet")
                };
                packets.push(packet.sequence());
            }
            if let Some(last) = packets.last() {
                assert!(state.sending, "sends in secret");
                assert_eq!(*last, blocks / 2 - 1);
                assert!(packets.is_sorted_by(|a, b| a + 1 == *b));
                sent.extend(packets);
            } else if blocks.is_multiple_of(2) {
                assert!(!state.sending, "it only says that it sends");
            }
        }
    }
    assert!(sent.is_sorted_by(|a, b| a < b), "a packet goes out twice");
    for packet in 0..blocks / 2 {
        // Its sound came with these blocks.
        let at = packet as usize * 2;
        let went = sent.contains(&packet);
        if way != Way::Speak {
            assert!(went);
            continue;
        }
        // The test may end before the detector knows, or before the packet
        // after that, and one goes with every second block.
        let known = at + 3 + late <= sure.len();
        let near = &sure[at.saturating_sub(40 + late)..(at + 18 - late).min(sure.len())];
        if known && sure[at..at + 2].contains(&true) {
            assert!(went, "a word is lost");
        }
        assert!(!went || near.contains(&true), "sends without a voice");
    }
    let (request, open) = (id(1), false);
    link.send(1, Message::Gate { request, open });
    state = link.pump();
    assert!(!state.sending && !state.capture);
    // What I say after a mute goes nowhere, whatever the ear thinks.
    let after = [0.1; BLOCK];
    for _ in 0..60 {
        link.record(&state, &after, 1.);
        link.tick(&state, None);
        state = link.pump();
        let sent = Reader::new(Lane::Encoded).read(&link.media);
        assert!(sent.is_err() && !state.sending, "sends after a mute");
    }
}
