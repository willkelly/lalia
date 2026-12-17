//! Two independent Iroh subscriptions both allocate receive index one.
use super::*;
use lalia_voice::wire::{self, Lane, Message, Reader};
use runner::Runner;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

async fn read(
    runner: &mut Runner,
    socket: &mut UnixStream,
    lane: Lane,
    allowed: impl Fn(&Call, Source, Playout) -> bool,
) -> Message {
    let mut reader = Reader::new(lane);
    loop {
        tokio::select! {
            result = socket.read(reader.buffer()) => {
                if let Some(frame) = reader.advance(result.unwrap()).unwrap() {
                    return frame.message;
                }
            }
            result = runner.next(&allowed) => {
                let update = result.unwrap();
                assert!(update.encoded.is_none() && update.effects.is_empty());
            }
        }
    }
}

#[tokio::test]
async fn equal_indices_on_distinct_links_route_by_original_permit_until_flush() {
    let roster = roster().invite(&key(5), account(9)).unwrap();
    let (alice, bob, carol) = tokio::join!(endpoint(4), endpoint(7), endpoint(10));
    let (commands, mut control) = UnixStream::pair().unwrap();
    let (packets, mut media) = UnixStream::pair().unwrap();
    let mut runner = Runner::new(commands, packets);
    let call = [42; 32];
    runner
        .step(runner.call().generation(), Local::Join)
        .unwrap();
    let generation = runner.call().generation();
    runner
        .confirm(generation, roster.pin().genesis, call)
        .unwrap();
    let deny = |_: &Call, _: Source, _: Playout| false;
    assert!(matches!(
        read(&mut runner, &mut control, Lane::ToRunner, deny).await,
        Message::Open { .. }
    ));
    let ready = wire::Frame {
        generation: generation.number().try_into().unwrap(),
        message: Message::Ready {
            recovery: None,
            route: wire::Route::ListenOnly,
        },
    };
    control
        .write_all(ready.encode().unwrap().as_ref())
        .await
        .unwrap();
    while runner.next(deny).await.unwrap().ready.is_none() {}

    let blocked = BTreeSet::new();
    let seat = |ep: &Endpoint| Seat::current(&roster, *ep.id().as_bytes(), [3; 32]).unwrap();
    let mut links = Vec::new();
    let mut sessions = Vec::new();
    for other in [&bob, &carol] {
        let (out, inc) = connect(&alice, other, transport::ALPN).await;
        let mut left = Session::start(&alice, out.clone(), &roster);
        let mut right = Session::start(other, inc, &roster);
        tokio::join!(left.controls(), right.controls());
        let (mut a, mut b) = tokio::try_join!(&mut left.ready, &mut right.ready).unwrap();
        let mut caller = listen();
        let mic = unmute(&mut caller);
        let remote = Access {
            call: &caller,
            roster: &roster,
            blocked: &blocked,
            unrestricted: true,
        };
        let local = Access {
            call: runner.call(),
            ..remote
        };
        let mut ab = Pair::new(local, call, Scope::Direct, seat(&alice), seat(other)).unwrap();
        let mut ba = Pair::new(remote, call, Scope::Direct, seat(other), seat(&alice)).unwrap();
        bind(&mut a, &mut ab, local, &mut b, &mut ba, remote).await;
        runner.bind(&a, &ab, &roster, &blocked, true).unwrap();
        let Message::Bind { stream, account } =
            read(&mut runner, &mut control, Lane::ToRunner, deny).await
        else {
            panic!()
        };
        assert_eq!(account, seat(other).account());
        let binding = ba.binding().unwrap();
        let frame = Frame {
            sequence: 0,
            opus: &[0x78; 80],
        };
        assert!(b.send(&mut ba, remote, binding, mic, frame, NOW).1);
        let input = a.next().await.unwrap();
        let local = Access {
            call: runner.call(),
            ..remote
        };
        let received = a.apply(&mut ab, local, &input, NOW).1.unwrap();
        assert_eq!(received.frame, frame);
        links.push((a, ab, stream, account, received.permit));
        sessions.push((out, left, right, b));
    }
    assert_ne!(links[0].2, links[1].2);
    for &(_, _, _, _, permit) in &links {
        assert!(runner.receive(Received {
            permit,
            frame: Frame {
                sequence: 0,
                opus: &[0x78; 80]
            },
        }));
    }
    // Block Bob after enqueue. The old packet must be discarded before
    // its first byte, even though Carol used the very same sequence.
    let blocked = BTreeSet::from([links[0].3]);
    let allowed = |call: &Call, source, permit| {
        let access = Access {
            call,
            roster: &roster,
            blocked: &blocked,
            unrestricted: true,
        };
        links.iter().any(|(channel, pair, ..)| {
            channel.source() == source && channel.permits_render(pair, access, permit)
        })
    };
    let Message::Received { stream, packet, .. } =
        read(&mut runner, &mut media, Lane::Received, allowed).await
    else {
        panic!()
    };
    assert_eq!(stream, links[1].2);
    assert_eq!(packet.sequence(), 0);
    for (_, pair, stream, _, permit) in links {
        runner.flush(pair.binding().unwrap()).unwrap();
        assert!(!runner.receive(Received {
            permit,
            frame: Frame {
                sequence: 1,
                opus: &[0x78; 80]
            }
        }));
        let Message::Flush(id) = read(&mut runner, &mut control, Lane::ToRunner, deny).await else {
            panic!()
        };
        assert_eq!(id, stream);
    }
    for (out, left, right, _) in sessions {
        out.close(0u32.into(), b"done");
        tokio::try_join!(left.task, right.task).unwrap();
    }
}
