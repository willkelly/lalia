use super::*;
use std::collections::VecDeque;

#[test]
fn capacity_includes_a_started_frame_and_all_routes_can_join_after_reunion() {
    let mut out = Outbox::to_runner();
    let g = id(1);
    for n in 0..64u8 {
        out.bind(g, [n; 32], Kind::Voice).unwrap();
        one(&mut out, Lane::ToRunner);
    }
    assert!(out.bind(g, [64; 32], Kind::Voice).is_err());
    out.flush(g, id(1)).unwrap();
    one(&mut out, Lane::ToRunner);
    let stream = out.bind(g, [64; 32], Kind::Voice).unwrap();
    assert!(stream > id(64));
    one(&mut out, Lane::ToRunner);
    assert!(out.received(g, stream, 0, packet(0), true));
    out.write(|_| true, |_, _| Ok(1)).unwrap();
    for n in 1..=20 {
        assert!(out.received(g, stream, 0, packet(n), true));
    }
    out.write(|_| true, |_, bytes| Ok(bytes.len())).unwrap();
    for n in 14..=20 {
        assert!(
            one(&mut out, Lane::Received).message
                == Message::Received {
                    stream,
                    arrival_us: 0,
                    packet: packet(n)
                }
        );
    }
    assert_eq!(out.pending(), None);
    // Leaving a full call sends one Close, not 64 individual flushes.
    // A fresh join must be able to admit a full reunion again.
    assert!(out.received(g, stream, 0, packet(21), true));
    out.control(Frame {
        generation: g,
        message: Message::Close,
    })
    .unwrap();
    assert!(one(&mut out, Lane::ToRunner).message == Message::Close);
    assert_eq!(out.pending(), None);
    for n in 0..64u8 {
        assert!(out.bind(id(2), [n; 32], Kind::Voice).unwrap() > stream);
        one(&mut out, Lane::ToRunner);
    }
    assert!(!out.received(g, stream, 0, packet(22), true));
}

// Oracle: one chronological log of unsent packets plus a circular seating
// order. Once any byte is written the two independent readers, not the
// log, own the remainder of that frame.
#[derive(Default)]
struct Model {
    seats: Vec<Serial>,
    waiting: Vec<(Serial, u32)>,
    revoked_through: u32,
    controls: VecDeque<Message>,
    partial: Option<Serial>,
    control: LaneReader,
    media: LaneReader,
}

#[derive(Default)]
struct LaneReader {
    bytes: Vec<u8>,
    expected: Option<Message>,
}

impl LaneReader {
    fn accept(&mut self, lane: Lane, message: Message, bytes: &[u8], budget: usize) -> bool {
        if self.bytes.is_empty() {
            self.expected = Some(message);
        }
        let size = budget.min(bytes.len());
        self.bytes.extend_from_slice(&bytes[..size]);
        if size < bytes.len() {
            return false;
        }
        let mut data = self.bytes.as_slice();
        let frame = read(&mut Reader::new(lane), &mut data, 7).unwrap();
        assert!(
            data.is_empty()
                && frame.generation == id(1)
                && Some(frame.message) == self.expected.take()
        );
        self.bytes.clear();
        true
    }
}

impl Model {
    fn receive(&mut self, stream: Serial, seq: u32) {
        self.waiting.push((stream, seq));
        let limit = if self.partial == Some(stream) { 7 } else { 8 };
        let mut positions = self
            .waiting
            .iter()
            .enumerate()
            .filter(|(_, item)| item.0 == stream);
        let (first, _) = positions.next().unwrap();
        if positions.count() >= limit {
            self.waiting.remove(first);
        }
    }

    fn next_packet(&mut self) -> Option<(Serial, usize, u32)> {
        for _ in 0..self.seats.len() {
            let stream = self.seats[0];
            self.waiting
                .retain(|&(s, n)| s != stream || n > self.revoked_through);
            if let Some((index, &(_, n))) = self
                .waiting
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.0 == stream)
            {
                return Some((stream, index, n));
            }
            self.seats.rotate_left(1);
        }
        None
    }

    fn attempt(&mut self, out: &mut Outbox<u32>, budget: usize) {
        let control = self.controls.front().copied();
        let packet_start = if control.is_none() && self.partial.is_none() {
            self.next_packet()
        } else {
            None
        };
        let cutoff = self.revoked_through;
        let mut called = false;
        let expect_write = control.is_some() || packet_start.is_some() || self.partial.is_some();
        let result = out.write(
            |&n| n > cutoff,
            |lane, bytes| {
                called = true;
                assert_eq!(
                    lane,
                    if control.is_some() {
                        Lane::ToRunner
                    } else {
                        Lane::Received
                    }
                );
                if budget == 0 {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                if let Some(message) = control {
                    if self.control.accept(lane, message, bytes, budget) {
                        self.controls.pop_front();
                    }
                } else {
                    let expected = if let Some((stream, index, n)) = packet_start {
                        self.waiting.remove(index);
                        self.seats.rotate_left(1);
                        self.partial = Some(stream);
                        Message::Received {
                            stream,
                            arrival_us: 0,
                            packet: packet(n),
                        }
                    } else {
                        self.media.expected.unwrap()
                    };
                    if self.media.accept(lane, expected, bytes, budget) {
                        self.partial = None;
                    }
                }
                Ok(budget.min(bytes.len()))
            },
        );
        assert_eq!(called, expect_write);
        if budget == 0 && called {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        } else {
            result.unwrap();
        }
    }
}

#[hegel::test(test_cases = 128)]
fn fragmented_writes_follow_live_seats_and_permissions_under_churn(tc: TestCase) {
    let mut out = Outbox::to_runner();
    let mut model = Model::default();
    let mut seq = 0;
    let g = id(1);
    for step in 0..96 {
        let action = if step < 2 {
            0
        } else {
            tc.draw(gs::integers::<u8>().max_value(11))
        };
        let slot = tc.draw(gs::integers::<usize>().max_value(model.seats.len().saturating_sub(1)));
        let chosen = model.seats.get(slot).copied();
        if model.controls.len() == 32 {
            model.attempt(&mut out, MAX);
            continue;
        }
        match (action, chosen) {
            (0, _) if model.seats.len() < 5 => {
                let account = [step; 32];
                let stream = out.bind(g, account, Kind::Voice).unwrap();
                model.seats.push(stream);
                model.controls.push_back(Message::Bind {
                    stream,
                    account,
                    kind: Kind::Voice,
                });
            }
            (1, Some(stream)) => {
                out.flush(g, stream).unwrap();
                model.controls.push_back(Message::Flush(stream));
                model.seats.remove(slot);
                model.waiting.retain(|&(s, _)| s != stream);
            }
            (2, _) => {
                out.purge();
                model.seats.clear();
                model.waiting.clear();
            }
            (3, _) => model.revoked_through = seq,
            (4..=6, Some(stream)) => {
                for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(12)) {
                    seq += 1;
                    assert!(out.received(g, stream, 0, packet(seq), seq));
                    model.receive(stream, seq);
                }
            }
            (7, _) => {
                let (request, way) = (id(u64::from(step) + 1), Way::Hold);
                let message = Message::Prepare {
                    request,
                    way,
                    deadline_us: None,
                };
                out.control(Frame {
                    generation: g,
                    message,
                })
                .unwrap();
                model.controls.push_back(message);
            }
            _ => {
                let budget = match action {
                    8 => 0,
                    9 => tc.draw(gs::integers::<usize>().min_value(1).max_value(90)),
                    _ => MAX,
                };
                model.attempt(&mut out, budget);
            }
        }
    }
    // With full writes there can be at most 32 controls and 5×8 packets,
    // plus an already-started frame from a retired stream.
    for _ in 0..73 {
        if out.pending().is_none() {
            break;
        }
        model.attempt(&mut out, MAX);
    }
    assert_eq!(out.pending(), None);
    assert!(model.controls.is_empty() && model.waiting.is_empty());
    assert!(model.control.bytes.is_empty() && model.media.bytes.is_empty());
}
