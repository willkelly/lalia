use super::*;
use hegel::{TestCase, generators as gs};

mod queue;

fn id(n: u64) -> Serial {
    Serial::new(n).unwrap()
}

fn packet(n: u32) -> Packet {
    Packet::new(n, &[0x55; 80]).unwrap()
}

fn one(out: &mut Outbox<bool>, lane: Lane) -> Frame {
    let mut data = Vec::new();
    out.write(
        |allowed| *allowed,
        |actual, bytes| {
            assert_eq!(actual, lane);
            data.write(bytes)
        },
    )
    .unwrap();
    let mut input = data.as_slice();
    let frame = read(&mut Reader::new(lane), &mut input, MAX).unwrap();
    assert!(input.is_empty());
    frame
}

#[test]
fn streams_share_no_indices_credit_or_permissions_and_controls_go_first() {
    let mut out = Outbox::to_runner();
    let g = id(1);
    let a = out.bind(g, [1; 32], Kind::Voice).unwrap();
    let b = out.bind(g, [2; 32], Kind::Voice).unwrap();
    assert_ne!(a, b);
    for stream in [a, b] {
        assert!(!out.received(id(2), stream, 0, packet(1), true));
        for n in 0..8 {
            assert!(out.received(g, stream, 0, packet(n), stream == b || n != 1));
        }
        assert!(out.received(g, stream, 0, packet(8), true));
    }
    for (stream, account) in [(a, [1; 32]), (b, [2; 32])] {
        assert!(
            one(&mut out, Lane::ToRunner).message
                == Message::Bind {
                    stream,
                    account,
                    kind: Kind::Voice
                }
        );
    }
    for (stream, n) in [(a, 2), (b, 1), (a, 3), (b, 2)] {
        assert!(
            one(&mut out, Lane::Received).message
                == Message::Received {
                    stream,
                    arrival_us: 0,
                    packet: packet(n)
                }
        );
    }
    out.flush(g, a).unwrap();
    assert!(one(&mut out, Lane::ToRunner).message == Message::Flush(a));
    assert!(!out.received(g, a, 0, packet(9), true));
    for n in 3..9 {
        assert!(
            one(&mut out, Lane::Received).message
                == Message::Received {
                    stream: b,
                    arrival_us: 0,
                    packet: packet(n)
                }
        );
    }
    assert!(out.pending().is_none());
    out.purge();
    assert!(out.bind(id(2), [1; 32], Kind::Voice).unwrap() > b);
    assert!(out.bind(g, [3; 32], Kind::Voice).is_err());
}

#[test]
fn blocked_media_never_delays_mute_or_bypasses_a_new_permission_check() {
    let mut out = Outbox::to_peer();
    let g = id(3);
    let request = id(2);
    out.capture(g, request).unwrap();
    assert!(out.encoded(g, request, 0, packet(3), true));
    let result = out.write(|_| true, |_, _| Err(io::ErrorKind::WouldBlock.into()));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    out.write(|_| false, |_, _| panic!("revoked packet sent"))
        .unwrap();
    assert!(out.pending().is_none());
    assert!(out.encoded(g, request, 0, packet(4), true));
    out.control(Frame {
        generation: g,
        message: Message::Mic {
            request,
            state: Microphone::Failed,
        },
    })
    .unwrap();
    assert!(
        one(&mut out, Lane::ToPeer).message
            == Message::Mic {
                request,
                state: Microphone::Failed
            }
    );
    assert!(out.pending().is_none());
    assert!(out.capture(g, request).is_err());
    out.capture(g, id(3)).unwrap();
    assert!(!out.encoded(g, request, 0, packet(5), true));
    assert!(!out.encoded(id(2), id(3), 0, packet(5), true));
    assert!(out.encoded(g, id(3), 0, packet(6), true));
    for _ in 0..32 {
        out.control(Frame {
            generation: g,
            message: Message::OutputLost {
                loss: id(1),
                chosen: false,
                input: true,
            },
        })
        .unwrap();
    }
    out.write(
        |_| true,
        |lane, _| {
            assert_eq!(lane, Lane::ToPeer);
            Ok(1)
        },
    )
    .unwrap();
    assert!(
        out.control(Frame {
            generation: g,
            message: Message::Closed
        })
        .is_err()
    );
}

#[test]
fn only_the_started_packet_can_finish_after_expiry() {
    let mut out = Outbox::to_peer();
    let mut media = Vec::new();
    let (g, request) = (id(1), id(2));
    out.capture(g, request).unwrap();
    for (seq, first) in [(0, 10), (1, 20), (2, 30)] {
        assert!(out.encoded(g, request, first, packet(seq), first));
    }
    out.write(
        |&first| fresh(first, 300_009),
        |_, bytes| media.write(&bytes[..3]),
    )
    .unwrap();
    while out.pending().is_some() {
        out.write(
            |&first| fresh(first, 300_020),
            |_, bytes| media.write(bytes),
        )
        .unwrap();
    }
    let mut reader = Reader::new(Lane::Encoded);
    let mut input = media.as_slice();
    for (seq, first_us) in [(0, 10), (2, 30)] {
        let frame = read(&mut reader, &mut input, 7).unwrap();
        assert!(
            frame.message
                == Message::Encoded {
                    request,
                    first_us,
                    packet: packet(seq)
                }
        );
        assert_eq!(fresh(first_us, 300_020), seq == 2);
    }
    assert!(input.is_empty());
}

#[test]
fn partial_packet_counts_against_capacity_and_finishes_across_a_flush() {
    let g = id(1);
    let mut out = Outbox::to_runner();
    let a = out.bind(g, [1; 32], Kind::Voice).unwrap();
    let b = out.bind(g, [2; 32], Kind::Voice).unwrap();
    one(&mut out, Lane::ToRunner);
    one(&mut out, Lane::ToRunner);
    let mut media = Vec::new();
    assert!(out.received(g, a, 5, packet(1), true));
    out.write(|_| true, |_, bytes| media.write(&bytes[..7]))
        .unwrap();
    for n in 2..9 {
        assert!(out.received(g, a, 5, packet(n), true));
    }
    assert!(out.received(g, a, 5, packet(9), true));
    assert!(out.received(g, b, 8, packet(10), true));
    out.flush(g, a).unwrap();
    assert!(one(&mut out, Lane::ToRunner).message == Message::Flush(a));
    // Only the already-started frame can finish on that retired stream.
    while let Some(lane) = out.pending() {
        assert_eq!(lane, Lane::Received);
        out.write(
            |ok| *ok,
            |_, bytes| media.write(&bytes[..bytes.len().min(3)]),
        )
        .unwrap();
    }
    let mut reader = Reader::new(Lane::Received);
    let mut input = media.as_slice();
    for (stream, arrival_us, n) in [(a, 5, 1), (b, 8, 10)] {
        assert!(
            read(&mut reader, &mut input, 5).unwrap().message
                == Message::Received {
                    stream,
                    arrival_us,
                    packet: packet(n)
                }
        );
    }
    assert!(input.is_empty());
}

fn messages() -> Vec<Message> {
    let request = id(0x0123456789abcdef);
    let stream = id(0xfedcba9876543210);
    let token = Recovery {
        loss: id(23),
        request,
    };
    let mut messages = vec![
        Message::Open,
        Message::Bind {
            stream,
            account: [0xc3; 32],
            kind: Kind::Voice,
        },
        Message::Bind {
            stream,
            account: [0xc3; 32],
            kind: Kind::App,
        },
        Message::Shared(Packet::shared(u32::MAX - 1, &[0xa5; SHARED]).unwrap()),
        Message::Flush(stream),
        Message::Revalidate(token),
        Message::Close,
        Message::Closed,
        Message::Second,
    ];
    for value in [false, true] {
        messages.push(Message::Gate {
            request,
            open: value,
        });
        for input in [false, true] {
            messages.push(Message::OutputLost {
                loss: token.loss,
                chosen: value,
                input,
            });
        }
        messages.push(Message::Plays(value));
    }
    for way in [Way::Speak, Way::Hold, Way::Open] {
        messages.push(Message::Prepare {
            request,
            way,
            deadline_us: None,
        });
    }
    messages.push(Message::Prepare {
        request,
        way: Way::Hold,
        deadline_us: Some(1_234_567_890_123),
    });
    for state in [
        Microphone::Ready,
        Microphone::Runs,
        Microphone::Stale,
        Microphone::Missing,
        Microphone::Refused,
        Microphone::Failed,
    ] {
        messages.push(Message::Mic { request, state });
    }
    for (rate, loss) in [(Rate::High, 0), (Rate::Medium, 5), (Rate::Low, 100)] {
        messages.push(Message::Rate {
            request,
            rate,
            loss,
        });
    }
    for percent in [0, 100, 200] {
        messages.push(Message::Volume { stream, percent });
    }
    for degrees in [-90, 0, 90] {
        messages.push(Message::Place { stream, degrees });
    }
    for route in [Route::ListenOnly, Route::Duplex] {
        for recovery in [None, Some(token)] {
            messages.push(Message::Ready { recovery, route });
        }
    }
    for size in [40, 60, 80] {
        let packet = Packet::new(u32::MAX - 1, &[0xa5; 80][..size]).unwrap();
        messages.push(Message::Encoded {
            request,
            first_us: 1_234_567_890_123,
            packet,
        });
        messages.push(Message::Received {
            stream,
            arrival_us: u64::MAX,
            packet,
        });
    }
    messages
}

fn read(reader: &mut Reader, input: &mut &[u8], chunk: usize) -> io::Result<Frame> {
    loop {
        let n = reader.buffer().len().min(chunk);
        let count = input.read(&mut reader.buffer()[..n])?;
        if let Some(frame) = reader.advance(count)? {
            return Ok(frame);
        }
    }
}

#[test]
fn every_fragment_size_preserves_boundaries_and_rejects_wrong_lane_or_truncation() {
    for message in messages() {
        let frame = Frame {
            generation: id(u64::MAX),
            message,
        };
        let bytes = frame.encode().unwrap();
        let bytes = bytes.as_ref();
        let pair = [bytes, bytes].concat();
        for chunk in 1..=bytes.len() {
            let mut input = pair.as_slice();
            let mut reader = Reader::new(frame.lane());
            assert!(read(&mut reader, &mut input, chunk).unwrap() == frame);
            assert_eq!(input, bytes);
            assert!(read(&mut reader, &mut input, chunk).unwrap() == frame);
            assert!(input.is_empty());
            let mut partial = &bytes[..chunk - 1];
            assert!(read(&mut reader, &mut partial, chunk).is_err());
        }
        for lane in [
            Lane::ToRunner,
            Lane::ToPeer,
            Lane::Received,
            Lane::Encoded,
            Lane::Shared,
        ] {
            if lane != frame.lane() {
                assert!(read(&mut Reader::new(lane), &mut &bytes[..], MAX).is_err());
            }
        }
    }
}

#[test]
fn a_short_global_prepare_never_becomes_an_unlimited_hold() {
    let mut frame = Frame {
        generation: id(1),
        message: Message::Prepare {
            request: id(1),
            way: Way::Hold,
            deadline_us: Some(123),
        },
    };
    let mut bytes = frame.encode().unwrap().as_ref().to_vec();
    bytes[1] -= 8;
    assert!(Reader::new(Lane::ToRunner).read(bytes.as_slice()).is_err());
    frame.message = Message::Prepare {
        request: id(1),
        way: Way::Open,
        deadline_us: Some(123),
    };
    assert!(frame.encode().is_err());
}

#[test]
fn fixed_vectors_and_corrupt_lengths_fields_and_discriminants() {
    let frame = Frame {
        generation: id(0x0102030405060708),
        message: Message::Gate {
            request: id(0x090a0b0c0d0e0f10),
            open: true,
        },
    };
    let gate = [
        0, 18, 3, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 1,
    ];
    assert_eq!(frame.encode().unwrap().as_ref(), gate);
    let fail =
        |lane, bytes: &[u8]| assert!(read(&mut Reader::new(lane), &mut &bytes[..], MAX).is_err());
    for size in [0u16, 8, 1279, u16::MAX] {
        let mut reader = Reader::new(Lane::ToRunner);
        reader.buffer().copy_from_slice(&size.to_be_bytes());
        assert!(reader.advance(2).is_err());
    }
    let mut extra = gate.to_vec();
    extra[1] += 1;
    extra.push(0);
    fail(Lane::ToRunner, &extra);
    for range in [3..11, 11..19] {
        let mut zero = gate;
        zero[range].fill(0);
        fail(Lane::ToRunner, &zero);
    }
    for message in messages() {
        let frame = Frame {
            generation: id(1),
            message,
        };
        let mut bytes = frame.encode().unwrap().as_ref().to_vec();
        let lane = frame.lane();
        match bytes[2] {
            2 => bytes[19] = 9,
            3 | 4 | 16 | 17 => *bytes.last_mut().unwrap() = 9,
            18 => {
                let chosen = bytes[19];
                bytes[19] = 9;
                fail(lane, &bytes);
                bytes[19] = chosen;
                bytes[20] = 9;
            }
            6 => {
                bytes[19] = 20;
                fail(lane, &bytes);
                bytes[19] = 32;
                bytes[20] = 101;
            }
            32 | 33 => {
                let offset = 27;
                bytes[offset..offset + 4].fill(255);
                fail(lane, &bytes);
                bytes[offset] = 0;
                bytes[1] -= 1;
                bytes.pop();
            }
            _ => bytes[2] = 255,
        }
        fail(lane, &bytes);
    }
    let mut ready = Frame {
        generation: id(1),
        message: Message::Ready {
            recovery: None,
            route: Route::ListenOnly,
        },
    }
    .encode()
    .unwrap()
    .as_ref()
    .to_vec();
    ready[18] = 1;
    fail(Lane::ToPeer, &ready);
    ready[18] = 0;
    ready[26] = 1;
    fail(Lane::ToPeer, &ready);
}

#[hegel::test(test_cases = 256)]
fn arbitrary_fragmented_input_never_consumes_the_following_frame(tc: TestCase) {
    let mut data = tc.draw(gs::binary().min_size(2).max_size(MAX + 16));
    // Most random length prefixes are impossible. Also drive the body
    // parser with plausible sizes and discriminants.
    if tc.draw(gs::booleans()) {
        let size = u16::try_from(data.len() - 2).unwrap();
        data[..2].copy_from_slice(&size.to_be_bytes());
        if data.len() >= HEADER {
            data[2] = tc.draw(gs::integers::<u8>().max_value(33));
        }
    }
    let end = 2 + usize::from(u16::from_be_bytes([data[0], data[1]]));
    for lane in [Lane::ToPeer, Lane::ToRunner, Lane::Encoded, Lane::Received] {
        let mut reader = Reader::new(lane);
        let mut used = 0;
        loop {
            let count = tc
                .draw(
                    gs::integers::<usize>()
                        .min_value(1)
                        .max_value(reader.buffer().len()),
                )
                .min(data.len() - used);
            reader.buffer()[..count].copy_from_slice(&data[used..used + count]);
            used += count;
            assert!(used <= end && used <= MAX);
            match reader.advance(count) {
                Ok(None) => assert!(count != 0 && used < end),
                Ok(Some(frame)) => {
                    assert_eq!(used, end);
                    assert_eq!(frame.lane(), lane);
                    assert_eq!(frame.encode().unwrap().as_ref(), &data[..end]);
                    break;
                }
                Err(_) => break,
            }
        }
    }
}

#[test]
fn a_second_loss_while_reopening_invalidates_both_halves_of_the_token() {
    let mut device = DeviceOutput::default();
    let mut peer = PeerOutput::default();
    assert!(device.ready(None) && peer.ready(None));
    assert!(!device.ready(None) && !peer.ready(None));
    let first = peer.lost(device.lost().unwrap(), id(44)).unwrap();
    assert!(device.revalidate(first));
    let current = peer.lost(device.lost().unwrap(), id(44)).unwrap();
    assert!(!device.ready(Some(first)));
    assert!(!device.revalidate(first));
    assert!(device.revalidate(current));
    for stale in [
        None,
        Some(first),
        Some(Recovery {
            request: id(43),
            ..current
        }),
    ] {
        assert!(!device.ready(stale));
        assert!(!peer.ready(stale));
        assert!(!device.live() && !peer.live());
    }
    assert!(device.ready(Some(current)) && peer.ready(Some(current)));
    assert!(!device.ready(Some(current)) && !peer.ready(Some(current)));
}

#[hegel::test(test_cases = 128)]
fn repeated_output_loss_fences_in_flight_revalidation_and_device_completions(tc: TestCase) {
    let mut device = DeviceOutput::default();
    let mut peer = PeerOutput::default();
    // Two flaps before the first recovery round trip, then arbitrary
    // delivery delays, duplicate controls and stale device completions.
    let mut losses = 0;
    let mut seen = 0;
    let mut requested = 0;
    let mut finished = None;
    let mut resumed = None;
    let mut tokens = vec![None];
    let actions = tc.draw(
        gs::vecs(gs::integers::<u8>().max_value(6))
            .min_size(80)
            .max_size(80),
    );
    for action in [0, 1, 0, 2, 3, 1, 0, 0, 6].into_iter().chain(actions) {
        match action {
            0 => {
                losses += 1;
                assert_eq!(device.lost(), Some(id(losses)));
                finished = None;
            }
            1 | 6 if seen < losses => {
                seen = if action == 6 { losses } else { seen + 1 };
                resumed = None;
                let request = id(tc.draw(gs::integers::<u64>().min_value(1)));
                let token = peer.lost(id(seen), request).unwrap();
                assert_eq!((token.loss, token.request), (id(seen), request));
                assert!(peer.lost(id(seen), request).is_none());
                if seen > 1 {
                    assert!(peer.lost(id(seen - 1), request).is_none());
                }
                // A completion before the device even receives this
                // revalidation must never produce a ready notification.
                assert!(!device.ready(Some(token)));
                let wrong = Recovery {
                    loss: token.loss,
                    request: id(if request.get() == 1 { 2 } else { 1 }),
                };
                assert!(!peer.ready(Some(wrong)));
                tokens.resize(usize::try_from(seen).unwrap(), None);
                tokens.push(Some(token));
            }
            2 if requested < seen => {
                requested += 1;
                if let Some(token) = tokens[usize::try_from(requested).unwrap()] {
                    assert_eq!(device.revalidate(token), requested == losses);
                    assert!(!device.revalidate(token));
                }
            }
            3 | 4 => {
                let n = if action == 3 {
                    requested
                } else {
                    requested.saturating_sub(1)
                };
                let token = tokens[usize::try_from(n).unwrap()];
                let accept = n == losses && finished.is_none();
                assert_eq!(device.ready(token), accept);
                if accept {
                    finished = Some(n);
                }
            }
            5 => {
                let accept = resumed.is_none() && finished == Some(seen);
                if accept {
                    assert!(peer.ready(tokens[usize::try_from(seen).unwrap()]));
                    resumed = Some(seen);
                }
                let stale = seen.saturating_sub(1);
                if stale < seen || resumed.is_some() {
                    assert!(!peer.ready(tokens[usize::try_from(stale).unwrap()]));
                }
            }
            _ => {}
        }
        assert_eq!(device.live(), finished.is_some());
        assert_eq!(peer.live(), resumed.is_some());
    }
}
