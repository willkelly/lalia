use super::*;
use hegel::{TestCase, generators as gs};
use std::os::fd::AsRawFd;

fn id(n: u64) -> Serial {
    Serial::new(n).unwrap()
}

struct Link {
    control: UnixStream,
    media: UnixStream,
    device: Box<Device>,
}

impl Link {
    fn new() -> Self {
        let (control, c) = UnixStream::pair().unwrap();
        let (media, m) = UnixStream::pair().unwrap();
        let device = lalia_device_create(c.as_raw_fd(), m.as_raw_fd()).unwrap();
        control.set_nonblocking(true).unwrap();
        media.set_nonblocking(true).unwrap();
        Self {
            control,
            media,
            device,
        }
    }

    fn send(&mut self, g: u64, message: Message) {
        let frame = Frame {
            generation: id(g),
            message,
        };
        let socket = if frame.lane() == Lane::Received {
            &mut self.media
        } else {
            &mut self.control
        };
        socket.write_all(frame.encode().unwrap().as_ref()).unwrap();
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
        let frame = Reader::new(Lane::ToPeer).read(&self.control).unwrap();
        assert!(frame.generation == id(g) && frame.message == message);
    }

    fn quiet(&self) {
        for (lane, socket) in [(Lane::ToPeer, &self.control), (Lane::Encoded, &self.media)] {
            let mut byte = [0];
            assert_eq!(
                std::io::Read::read(&mut &*socket, &mut byte)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock,
                "unexpected {lane:?}"
            );
        }
    }

    fn open(&mut self, g: u64) -> State {
        self.send(
            g,
            Message::Open {
                genesis: [1; 32],
                call: [2; 32],
            },
        );
        let pending = self.pump();
        assert!(!pending.live && !pending.capture && pending.generation == g);
        let ready = self.event(&pending, 2);
        self.response(
            g,
            Message::Ready {
                recovery: None,
                route: Route::MonoEchoControlled,
            },
        );
        assert!(ready.live && !ready.capture);
        ready
    }

    fn talk(&mut self, g: u64, n: u64) -> State {
        let request = id(n);
        self.send(g, Message::Prepare(request));
        self.send(
            g,
            Message::Gate {
                request,
                open: true,
            },
        );
        let pending = self.pump();
        assert!(pending.request == n && !pending.capture);
        let granted = self.event(&pending, 5);
        self.response(
            g,
            Message::Mic {
                request,
                success: true,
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

    fn tick(&mut self, state: &State, mic: Option<&[f32; BLOCK]>) -> Stereo {
        let mut output = [[1.; 2]; BLOCK];
        assert!(lalia_device_tick(
            Some(&mut self.device),
            Some(state),
            Some(&[[0.; 2]; BLOCK]),
            mic,
            Some(&mut output)
        ));
        output
    }
}

#[test]
fn close_is_terminal_and_stale_device_completions_cannot_reopen_capture() {
    let mut link = Link::new();
    link.open(4);
    link.send(4, Message::Prepare(id(1)));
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
    assert_eq!(link.event(&pending, 5).request, 0);
    let old = link.talk(4, 2);
    link.send(
        4,
        Message::Open {
            genesis: [9; 32],
            call: [3; 32],
        },
    );
    link.send(3, Message::Close);
    assert!(link.pump().capture);
    link.send(4, Message::Close);
    link.send(4, Message::Close);
    link.send(
        4,
        Message::Open {
            genesis: [1; 32],
            call: [2; 32],
        },
    );
    link.send(4, Message::Prepare(id(3)));
    assert_eq!(link.pump().generation, 0);
    link.response(4, Message::Closed);
    link.quiet();
    link.open(5);
    link.send(5, Message::Prepare(id(2)));
    link.pump();
    for event in [0, 2, 4, 5] {
        let current = link.event(&old, event);
        assert!(current.live && !current.capture && current.request == 2);
    }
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
    link.response(1, Message::OutputLost(id(1)));
    let token = Recovery {
        loss: id(1),
        request: id(7),
    };
    link.send(1, Message::Revalidate(token));
    let opening = link.pump();
    assert_eq!(opening.recovery, 7);
    let second = link.event(&opening, 0);
    assert_eq!(second.loss, 2);
    link.response(1, Message::OutputLost(id(2)));
    link.send(1, Message::Revalidate(token));
    link.send(1, Message::Prepare(id(8)));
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
    assert!(resumed.live && resumed.request == 0);
    link.response(
        1,
        Message::Ready {
            recovery: Some(current),
            route: Route::MonoEchoControlled,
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
        },
    );
    assert!(!link.pump().capture);
    let fresh = link.talk(1, 9);
    link.tick(&fresh, Some(&[0.1; BLOCK]));
    link.pump();
    link.quiet();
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
            assert!(lalia_device_tick(
                Some(&mut link.device),
                Some(&talk),
                Some(media),
                Some(&mic),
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
    link.pump();
    let frame = Reader::new(Lane::Encoded).read(&link.media).unwrap();
    let Message::Encoded { request: r, packet } = frame.message else {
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
        },
    );
    link.pump();
    let silence = [[0.; 2]; BLOCK];
    let listen = link.event(&talk, 4);
    assert!(listen.live && !listen.capture);
    link.response(
        1,
        Message::Mic {
            request,
            success: false,
        },
    );
    link.event(&talk, 4);
    link.event(&talk, 5);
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
    let flushed = link.pump();
    assert!(flushed.flush > listen.flush);
    assert_eq!(link.tick(&flushed, None), silence);
    link.quiet();
}

#[test]
fn blocked_socket_discards_oldest_unstarted_speech_without_ending_capture() {
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    // Fill the socket itself before any audio exists, then account for
    // exactly those bytes when opening the reader.
    let mut filled = 0;
    loop {
        match link.device.media.write(&[0; 4096]) {
            Ok(n) if n > 0 => filled += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            _ => panic!("could not fill socket"),
        }
    }
    for _ in 0..40 {
        link.tick(&talk, Some(&[0.1; BLOCK]));
        assert!(link.pump().capture);
    }
    assert!(link.pump().write_media);
    std::io::Read::read_exact(&mut link.media, &mut vec![0; filled]).unwrap();
    assert!(link.pump().capture);
    let mut reader = Reader::new(Lane::Encoded);
    for seq in 12..20 {
        let Message::Encoded { request, packet } = reader.read(&link.media).unwrap().message else {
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
    let mut deaf = false;
    let mut half = false;
    let mut ticks = 0u32;
    let mut callbacks = vec![state];
    for serial in 1..=72 {
        let mut response = None;
        let mut media = false;
        let mut prepared = false;
        match tc.draw(gs::integers::<u8>().max_value(10)) {
            0 | 1 if !deaf && !talking => {
                pending = Some(id(serial));
                granted = false;
                prepared = true;
                link.send(1, Message::Prepare(id(serial)));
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
                    response = Some(Message::Mic { request, success });
                    granted = success;
                    if !success {
                        pending = None;
                        talking = false;
                    }
                }
                link.event(&token, if success { 5 } else { 4 });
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
            8 => {
                deaf = !deaf;
                pending = None;
                talking = false;
                granted = false;
                link.send(1, Message::Deafen(deaf));
            }
            _ => {
                link.tick(&state, Some(&[0.2; BLOCK]));
                media = talking && half;
                half = talking && !half;
                ticks += 1;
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
            let Message::Encoded { request, packet } = Reader::new(Lane::Encoded)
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
fn fifo_accepts_only_the_current_open_gate_and_priming_expires_by_sample_clock() {
    let mut link = Link::new();
    link.open(1);
    link.send(1, Message::Prepare(id(1)));
    let pending = link.pump();
    let granted = link.event(&pending, 5);
    link.response(
        1,
        Message::Mic {
            request: id(1),
            success: true,
        },
    );
    let samples = [0.9; 3 * BLOCK];
    for state in [pending, granted] {
        assert!(!lalia_capture_push(
            Some(&mut link.device),
            Some(&state),
            samples.as_ptr(),
            samples.len()
        ));
    }
    link.send(
        1,
        Message::Gate {
            request: id(1),
            open: true,
        },
    );
    let first = link.pump();
    let mut out = [1.; BLOCK];
    assert_eq!(
        lalia_capture_read(Some(&mut link.device), Some(&first), Some(&mut out)),
        0
    );
    assert!(lalia_capture_push(
        Some(&mut link.device),
        Some(&first),
        samples.as_ptr(),
        samples.len()
    ));
    link.send(
        1,
        Message::Gate {
            request: id(1),
            open: false,
        },
    );
    let next = link.talk(1, 2);
    assert!(!lalia_capture_push(
        Some(&mut link.device),
        Some(&first),
        samples.as_ptr(),
        samples.len()
    ));
    for n in 1..=100 {
        assert_eq!(
            lalia_capture_read(Some(&mut link.device), Some(&next), Some(&mut out)),
            0
        );
        assert_eq!(out, [0.; BLOCK]);
        link.tick(&next, None);
        assert_eq!(link.pump().capture, n < 100);
    }
    link.response(
        1,
        Message::Mic {
            request: id(2),
            success: false,
        },
    );
    link.quiet();
}

#[test]
fn playback_rebuffer_discards_partial_capture_without_extending_priming_or_changing_rate() {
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
    let queued = [0.8; 3 * BLOCK];
    assert!(lalia_capture_push(
        Some(&mut link.device),
        Some(&talk),
        queued.as_ptr(),
        queued.len()
    ));
    link.tick(&talk, Some(&[0.8; BLOCK]));
    assert!(link.event(&talk, 7).capture);
    let mut samples = [1.; BLOCK];
    assert_eq!(
        lalia_capture_read(Some(&mut link.device), Some(&talk), Some(&mut samples)),
        0
    );
    for _ in 0..4 {
        link.tick(&talk, None);
        assert!(link.pump().capture);
    }
    link.tick(&talk, Some(&[0.; BLOCK]));
    link.pump();
    link.quiet();
    link.tick(&talk, Some(&[0.; BLOCK]));
    assert!(link.pump().capture);
    let Message::Encoded { request, packet } = Reader::new(Lane::Encoded)
        .read(&link.media)
        .unwrap()
        .message
    else {
        panic!()
    };
    assert_eq!(request, id(1));
    assert_eq!((packet.sequence(), packet.opus().len()), (2, 40));
    for i in 1..=100 {
        assert!(link.event(&talk, 7).capture);
        link.tick(&talk, None);
        assert_eq!(link.pump().capture, i < 100);
    }
    link.response(
        1,
        Message::Mic {
            request: id(1),
            success: false,
        },
    );
    assert!(!link.event(&talk, 7).capture);
    let next = link.talk(1, 2);
    link.tick(&next, Some(&[0.; BLOCK]));
    link.event(&talk, 7);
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
fn input_primes_without_sending_and_a_later_gap_closes_only_the_mic() {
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
    let listen = link.pump();
    assert!(listen.live && !listen.capture);
    link.response(
        1,
        Message::Mic {
            request: id(1),
            success: false,
        },
    );
    link.quiet();
    link.send(
        2,
        Message::Open {
            genesis: [1; 32],
            call: [3; 32],
        },
    );
    let opening = link.pump();
    assert_eq!(link.event(&opening, 6).generation, 0);
    link.response(2, Message::Closed);
    assert_eq!(link.event(&opening, 2).generation, 0);
    link.quiet();
    link.open(3);
}

#[test]
fn deafen_purges_unsent_speech_and_reused_stream_ids_are_fatal() {
    let mut link = Link::new();
    link.open(1);
    let talk = link.talk(1, 1);
    let bind = Message::Bind {
        stream: id(3),
        account: [3; 32],
    };
    link.send(1, bind);
    link.pump();
    for _ in 0..2 {
        link.tick(&talk, Some(&[0.1; BLOCK]));
    }
    link.send(1, Message::Deafen(true));
    link.send(1, Message::Deafen(false));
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
