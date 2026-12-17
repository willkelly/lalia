use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Link {
    runner: Runner,
    control: UnixStream,
    media: UnixStream,
}

impl Link {
    fn new() -> Self {
        let (a, control) = UnixStream::pair().unwrap();
        let (b, media) = UnixStream::pair().unwrap();
        Self {
            runner: Runner::new(a, b),
            control,
            media,
        }
    }

    fn step(&mut self, event: Event) -> Vec<Effect> {
        self.runner
            .step(self.runner.call().generation(), event)
            .unwrap()
    }

    async fn sent(&mut self, generation: Serial, message: Message) {
        while self.runner.send.pending().is_some() {
            let update = self.runner.next(|_, _, _| false).await.unwrap();
            assert!(update.encoded.is_none() && update.effects.is_empty());
        }
        let expected = Frame {
            generation,
            message,
        }
        .encode()
        .unwrap();
        let mut actual = vec![0; expected.as_ref().len()];
        self.control.read_exact(&mut actual).await.unwrap();
        assert_eq!(actual, expected.as_ref());
    }

    async fn open(&mut self) -> Serial {
        assert_eq!(self.step(Event::Join), [Effect::RequestSeat]);
        let g = self.runner.call().generation();
        let id = Serial::new(g.number()).unwrap();
        let (genesis, call) = ([1; 32], [2; 32]);
        assert_eq!(
            self.runner.confirm(g, genesis, call).unwrap(),
            [Effect::OpenOutput]
        );
        self.sent(id, Message::Open { genesis, call }).await;
        id
    }

    async fn send(&mut self, generation: Serial, message: Message) {
        let frame = Frame {
            generation,
            message,
        };
        let socket = if frame.lane() == Lane::Encoded {
            &mut self.media
        } else {
            &mut self.control
        };
        socket
            .write_all(frame.encode().unwrap().as_ref())
            .await
            .unwrap();
    }

    async fn change(&mut self) -> Update {
        loop {
            let update = self.runner.next(|_, _, _| false).await.unwrap();
            if update.ready.is_some() || !update.effects.is_empty() || update.encoded.is_some() {
                return update;
            }
        }
    }

    async fn link_error(&mut self) -> io::ErrorKind {
        loop {
            match self.runner.next(|_, _, _| false).await {
                Ok(update) => assert!(
                    update.effects.is_empty() && update.ready.is_none() && update.encoded.is_none()
                ),
                Err(error) => return error.kind(),
            }
        }
    }

    async fn listen(&mut self) -> Serial {
        let id = self.open().await;
        assert_eq!(self.step(Event::Unmute), [Effect::RouteUnavailable]);
        let frame = Frame {
            generation: id,
            message: ready(None),
        }
        .encode()
        .unwrap();
        // Cancellation after the first prefix byte cannot lose the byte.
        self.control.write_all(&frame.as_ref()[..1]).await.unwrap();
        let _ = self.runner.next(|_, _, _| false).await.unwrap();
        self.control.write_all(&frame.as_ref()[1..]).await.unwrap();
        assert_eq!(self.change().await.ready, Some(Route::MonoEchoControlled));
        id
    }

    async fn prepare(&mut self, id: Serial) -> Request {
        let [Effect::PrepareMic(mic)] = self.step(Event::Unmute)[..] else {
            panic!()
        };
        self.sent(id, Message::Prepare(mic.serial())).await;
        mic
    }
}

fn ready(recovery: Option<wire::Recovery>) -> Message {
    Message::Ready {
        recovery,
        route: wire::Route::MonoEchoControlled,
    }
}

fn mic(request: Request, success: bool) -> Message {
    Message::Mic {
        request: request.serial(),
        success,
    }
}

fn gate(request: Request, open: bool) -> Message {
    Message::Gate {
        request: request.serial(),
        open,
    }
}

#[tokio::test]
async fn stale_readiness_does_not_change_consent_or_consume_a_later_grant() {
    let mut link = Link::new();
    let id = link.listen().await;
    let request = link.prepare(id).await;
    for lane in [Lane::ToPeer, Lane::Encoded] {
        let update = link
            .runner
            .dispatch(Wake(Some(lane)), |_, _, _| false)
            .unwrap();
        assert!(update.ready.is_none() && update.encoded.is_none() && update.effects.is_empty());
        assert_eq!(link.runner.call().phase(), Phase::Preparing(request));
    }
    link.send(id, mic(request, true)).await;
    assert_eq!(link.change().await.effects, [Effect::OpenCapture(request)]);
    link.sent(id, gate(request, true)).await;
}

#[tokio::test]
async fn old_grants_and_in_flight_audio_cannot_cross_mute_or_rejoin() {
    let mut link = Link::new();
    let id = link.listen().await;
    let old = link.prepare(id).await;
    assert_eq!(link.step(Event::Mute), [Effect::CloseCapture]);
    link.sent(id, gate(old, false)).await;
    let current = link.prepare(id).await;
    link.send(id, mic(old, true)).await;
    link.send(id, mic(current, true)).await;
    assert_eq!(link.change().await.effects, [Effect::OpenCapture(current)]);
    link.sent(id, gate(current, true)).await;
    let mut controller = Controller::default();
    let path = lalia_voice::rate::Path {
        sent: 50,
        lost: 4,
        rtt: Duration::from_millis(30),
        minimum: Duration::from_millis(25),
    };
    controller.observe(&[path]);
    controller.observe(&[path]);
    link.runner.rate(old, &controller).unwrap();
    assert!(link.runner.send.pending().is_none());
    link.runner.rate(current, &controller).unwrap();
    link.sent(
        id,
        Message::Rate {
            request: current.serial(),
            rate: lalia_voice::rate::Rate::Medium,
            loss: 4,
        },
    )
    .await;
    let speech = |request: Request, seq| Message::Encoded {
        request: request.serial(),
        packet: Packet::new(seq, &[11; 80]).unwrap(),
    };
    link.send(id, speech(old, 0)).await;
    link.send(id, speech(current, 1)).await;
    let (request, packet) = link.change().await.encoded.unwrap();
    assert_eq!((request, packet.sequence()), (current, 1));
    link.send(id, mic(current, false)).await;
    assert_eq!(link.change().await.effects, [Effect::MicUnavailable]);
    link.sent(id, gate(current, false)).await;
    assert!(!link.runner.call().permits_capture(current));
    assert_eq!(
        link.step(Event::End(EndReason::Left)),
        [Effect::Close(EndReason::Left)]
    );
    link.sent(id, Message::Close).await;
    let next = link.open().await;
    assert!(next > id);
    link.send(id, Message::Closed).await;
    link.send(id, ready(None)).await;
    link.send(next, Message::Closed).await;
    assert_eq!(
        link.change().await.effects,
        [Effect::Close(EndReason::RunnerClosed)]
    );
    assert!(link.runner.send.pending().is_none());
    assert_eq!(link.runner.call().phase(), Phase::Idle);
    assert!(link.listen().await > next);
}

#[tokio::test]
async fn recovery_needs_the_latest_echo_and_never_restores_a_microphone() {
    let mut link = Link::new();
    let id = link.listen().await;
    let active = link.prepare(id).await;
    link.send(id, mic(active, true)).await;
    assert_eq!(link.change().await.effects, [Effect::OpenCapture(active)]);
    link.sent(id, gate(active, true)).await;
    let first = Serial::MIN;
    link.send(id, Message::OutputLost(first)).await;
    let [Effect::Suspend(request)] = link.change().await.effects[..] else {
        panic!()
    };
    let deadline = link.runner.deadline().unwrap();
    let token = wire::Recovery {
        loss: first,
        request: request.serial(),
    };
    link.sent(id, Message::Revalidate(token)).await;
    assert!(link.step(Event::Deafen(true)).is_empty());
    let last = wire::Recovery {
        loss: first.checked_add(2).unwrap(),
        ..token
    };
    link.send(id, Message::OutputLost(last.loss)).await;
    // A newer loss supersedes the echo even with the same suspension.
    while link.runner.send.pending().is_none() {
        let update = link.runner.next(|_, _, _| false).await.unwrap();
        assert!(update.effects.is_empty());
    }
    link.sent(id, Message::Revalidate(last)).await;
    assert_eq!(link.runner.deadline(), Some(deadline));
    link.send(id, ready(Some(token))).await;
    link.send(
        id,
        ready(Some(wire::Recovery {
            request: active.serial(),
            ..last
        })),
    )
    .await;
    link.send(id, ready(Some(last))).await;
    assert_eq!(link.change().await.effects, [Effect::SilenceVoice]);
    link.sent(id, Message::Deafen(true)).await;
    assert_eq!(link.step(Event::Deafen(false)), [Effect::ResumeListening]);
    link.sent(id, Message::Deafen(false)).await;
    link.send(id, Message::OutputLost(first)).await;
    link.send(id, ready(Some(last))).await;
    let new = link.prepare(id).await;
    link.send(id, mic(new, true)).await;
    assert_eq!(link.change().await.effects, [Effect::OpenCapture(new)]);
    assert!(!link.runner.call().permits_capture(active));
}

#[tokio::test]
async fn loss_before_initial_ready_cannot_buy_a_second_join_deadline() {
    let mut link = Link::new();
    let id = link.open().await;
    let original = link.runner.deadline();
    link.send(id, Message::OutputLost(Serial::MIN)).await;
    assert_eq!(link.link_error().await, io::ErrorKind::InvalidData);
    assert_eq!(link.runner.deadline(), original);
}

#[tokio::test]
async fn a_future_encode_is_invalid_even_while_talking() {
    let mut link = Link::new();
    let id = link.listen().await;
    let request = link.prepare(id).await;
    link.send(id, mic(request, true)).await;
    assert_eq!(link.change().await.effects, [Effect::OpenCapture(request)]);
    link.sent(id, gate(request, true)).await;
    link.send(
        id.checked_add(1).unwrap(),
        Message::Encoded {
            request: request.serial(),
            packet: Packet::new(0, &[11; 80]).unwrap(),
        },
    )
    .await;
    assert_eq!(link.link_error().await, io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn losing_either_lane_while_preparing_or_talking_ends_the_link() {
    for talking in [false, true] {
        for control in [false, true] {
            let mut link = Link::new();
            let id = link.listen().await;
            let request = link.prepare(id).await;
            if talking {
                link.send(id, mic(request, true)).await;
                assert_eq!(link.change().await.effects, [Effect::OpenCapture(request)]);
                link.sent(id, gate(request, true)).await;
            }
            let socket = if control {
                &mut link.control
            } else {
                &mut link.media
            };
            socket.shutdown().await.unwrap();
            assert_eq!(link.link_error().await, io::ErrorKind::UnexpectedEof);
            assert_eq!(
                link.step(Event::End(EndReason::RunnerClosed)),
                [Effect::Close(EndReason::RunnerClosed)]
            );
            assert!(!link.runner.call().permits_capture(request));
        }
    }
}

#[tokio::test]
async fn overdue_open_grant_and_recovery_lose_to_the_original_deadline() {
    for phase in 0..3 {
        let mut link = Link::new();
        let (id, answer, expected) = match phase {
            0 => (
                link.open().await,
                ready(None),
                Effect::Close(EndReason::Expired),
            ),
            1 => {
                let id = link.listen().await;
                (
                    id,
                    mic(link.prepare(id).await, true),
                    Effect::MicUnavailable,
                )
            }
            _ => {
                let id = link.listen().await;
                link.send(id, Message::OutputLost(Serial::MIN)).await;
                let [Effect::Suspend(request)] = link.change().await.effects[..] else {
                    panic!()
                };
                let token = wire::Recovery {
                    loss: Serial::MIN,
                    request: request.serial(),
                };
                link.sent(id, Message::Revalidate(token)).await;
                (id, ready(Some(token)), Effect::Close(EndReason::Expired))
            }
        };
        link.send(id, answer).await;
        link.runner.epoch = Instant::now() - link.runner.deadline().unwrap();
        assert_eq!(link.change().await.effects, [expected]);
        assert_eq!(
            link.runner.call().phase(),
            if phase == 1 {
                Phase::Listening
            } else {
                Phase::Idle
            }
        );
    }
}
