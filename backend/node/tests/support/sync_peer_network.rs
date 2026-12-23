//! Change the signed head while the high endpoint's first list is blocked.
//! The low endpoint is free to report the new head on the reverse stream.
//! A request needs an offer under the shared head, so there only a change
//! of contacts can make a newer presence due. That takes a third device.
use super::order::Star;
use super::*;
use lalia_node::sync::Observation;
use lalia_proto::sync::{Network, pair::Demand};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::AsyncWrite;
use tokio::sync::oneshot;

type Output = Box<dyn AsyncWrite + Unpin + Send>;

pub(super) struct Gate {
    local: DeviceId,
    when: fn(&Network) -> bool,
    position: Option<usize>,
    blocked: Option<oneshot::Sender<(Network, usize)>>,
    resume: oneshot::Receiver<()>,
}

type Blocked = oneshot::Receiver<(Network, usize)>;

// Stall the first matching frame that `local` writes, before its first
// byte or after a drawn prefix. Everything later on that Link waits too.
pub(super) fn gate(
    traffic: &Mutex<link::Traffic>,
    local: DeviceId,
    position: Option<usize>,
    when: fn(&Network) -> bool,
) -> (Blocked, oneshot::Sender<()>) {
    let (blocked, wait) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    traffic.lock().unwrap().network = Some(Gate {
        local,
        when,
        position,
        blocked: Some(blocked),
        resume,
    });
    (wait, release)
}

struct Writer {
    output: Output,
    gate: Gate,
    first: Option<(Network, usize)>,
}

pub(super) fn wrap(local: DeviceId, traffic: &Mutex<link::Traffic>, output: Output) -> Output {
    let mut traffic = traffic.lock().unwrap();
    match traffic.network.take_if(|g| g.local == local) {
        Some(gate) => Box::new(Writer {
            output,
            gate,
            first: None,
        }),
        None => output,
    }
}

impl AsyncWrite for Writer {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.as_mut().get_mut();
        let output = Pin::new(&mut this.output);
        if this.first.is_none() && this.gate.blocked.is_some() {
            let frame = Network::decode(bytes).unwrap();
            if (this.gate.when)(&frame) {
                let len = this
                    .gate
                    .position
                    .map_or(0, |pos| link::prefix_len(pos, bytes.len()));
                this.first = Some((frame, len));
                if len != 0 {
                    // This is the only short write in the fixture.
                    let result = output.poll_write(cx, &bytes[..len]);
                    assert!(matches!(result, Poll::Ready(Ok(n)) if n==len));
                    return result;
                }
            }
        }
        if let Some((frame, len)) = &this.first {
            // After a first byte the only legal next write is its suffix.
            if *len != 0 {
                assert_eq!(bytes, &frame.encode().unwrap()[*len..]);
            }
            if let Some(tx) = this.gate.blocked.take() {
                tx.send((frame.clone(), *len)).unwrap();
            }
            match Pin::new(&mut this.gate.resume).poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(result) => result.unwrap(),
            }
            this.first = None;
        }
        let result = output.poll_write(cx, bytes);
        assert!(matches!(result, Poll::Ready(Ok(n)) if n==bytes.len()));
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.output).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.output).poll_shutdown(cx)
    }
}

struct Due {
    presence: Network,
    list: Network,
    wants: BTreeMap<AudienceId, u64>,
}

fn due(node: &Node, handle: Handle) -> Due {
    node.inspect_sync(|keeper, trust, lists, pairs| {
        assert!(keeper.agreed(handle));
        let page = lists.page(handle).unwrap();
        assert_eq!(Some(page.head), lalia_proto::sync::Head::current(trust));
        assert_eq!(
            page.audiences.iter().copied().collect::<BTreeSet<_>>(),
            BTreeSet::from(PRIVATE.map(Room::a))
        );
        let wants = SHARED.map(|r| {
            let pair = &pairs[&(handle.peer, r.a())];
            let Demand::High {
                generation,
                pending: true,
                sent,
            } = pair.demand()
            else {
                panic!("missing demand {r:?}");
            };
            assert!(sent.is_empty());
            (r.a(), *generation)
        });
        Due {
            presence: Network::Link(keeper.presence().unwrap()),
            list: Network::List(page),
            wants: wants.into(),
        }
    })
}

async fn run(h: &mut History, position: Option<usize>, heads: u64, first: usize, t: &mut Trace) {
    let high = usize::from(id(2) > id(1));
    let low = 1 - high;
    let sender = h.peers[high].node.clone();
    let receiver = h.peers[low].node.clone();
    let (wait, release) = gate(&h.traffic, sender.device_id(), position, |f| {
        matches!(f, Network::List(_))
    });
    let frames = Arc::new(Mutex::new(Vec::new()));
    let capture = frames.clone();
    receiver.set_sync_observer(Some(Arc::new(move |fact| {
        if let Observation::Input(handle, frame) = fact {
            capture.try_lock().unwrap().push((handle, frame.clone()));
        }
    })));
    // Hold audience opens so that Wants remain due until read by L.
    let streams = CancellationToken::new();
    let cut = h.peers[0].route.connect(
        &h.peers[0].node,
        &h.peers[1].node,
        h.traffic.clone(),
        streams.clone(),
    );
    h.connected = Some(cut.clone());
    let (blocked, len) = tokio::select! {
        _ = cut.cancelled() => panic!("lost Link before list"),
        result = wait => result.unwrap(),
    };
    tokio::select! {
        _ = cut.cancelled() => panic!("lost Link before both Hellos"),
        _ = h.peers[low].agreed(sender.device_id(), h.head.version) => {}
    }
    let out = h.peers[high].handle(receiver.device_id()).unwrap();
    let incoming = h.peers[low].handle(sender.device_id()).unwrap();
    let mut prior = due(&sender, out);
    assert_eq!(prior.list, blocked);
    assert_eq!(position.is_some(), len != 0);
    if len != 0 {
        t.observed("N", "network", "unsent", "firstByte", "writing");
        t.observed("N", "network", "writing", "busy", "writing");
    }
    for _ in 0..heads {
        h.head = h.head.next();
        let signed = h.head.signed();
        sender.apply_roster(signed.clone()).await.unwrap();
        sender.inspect_sync(|k, _, lists, _| {
            assert!(!k.agreed(out));
            assert!(lists.page(out).is_none());
            assert_ne!(Network::Link(k.presence().unwrap()), prior.presence);
        });
        receiver.apply_roster(signed).await.unwrap();
        tokio::select! {
            _ = cut.cancelled() => panic!("lost Link on head change"),
            _ = h.peers[high].agreed(receiver.device_id(), h.head.version) => {}
        }
        let next = due(&sender, out);
        let (Network::List(old), Network::List(new)) = (&prior.list, &next.list) else {
            unreachable!()
        };
        assert!(new.generation > old.generation);
        assert!(prior.wants.iter().all(|(a, g)| next.wants[a] > *g));
        assert!(!receiver.inspect_sync(|k, _, _, _| k.agreed(incoming)));
        for p in &mut h.peers {
            p.see_head(&h.head);
        }
        prior = next;
        for event in ["newPresence", "newList", "newDemand"] {
            t.observed("N", "network", "busy", event, "busy");
        }
        if len != 0 {
            t.observed("N", "network", "writing", "scopeChange", "writing");
        }
    }
    release.send(()).unwrap();
    let mut progress = receiver.watch_progress();
    while !receiver.inspect_sync(|k, _, lists, pairs| {
        k.agreed(incoming)
            && lists.offers(sender.device_id()).is_some_and(|(_, last, partial)| last && !partial)
            && prior.wants.iter().all(|(&a, &g)| {
                matches!(pairs[&(sender.device_id(), a)].demand(), Demand::Low { wanted, .. } if *wanted == g)
            })
    }) {
        tokio::select! {
            _ = cut.cancelled() => panic!("lost Link before delivery"),
            changed = progress.changed() => changed.unwrap(),
        }
    }
    receiver.set_sync_observer(None);
    let received = std::mem::take(&mut *frames.lock().unwrap());
    let mut input = received.into_iter().map(|(h, f)| {
        assert_eq!(h, incoming);
        f
    });
    assert!(matches!(
        input.next(),
        Some(Network::Link(lalia_proto::link::Frame::Presence {
            version: 1,
            ..
        }))
    ));
    if len != 0 {
        assert_eq!(input.next(), Some(blocked));
        t.observed("N", "network", "writing", "complete", "sent");
    } else {
        assert!(!input.clone().any(|f| f == blocked));
        t.observed("N", "network", "unsent", "forbidden", "discarded");
    }
    assert_eq!(input.next(), Some(prior.presence));
    t.observed("N", "network", "busy", "writable", "ready");
    let mut listed = false;
    for frame in input {
        if frame == prior.list {
            assert!(!listed);
            listed = true;
            t.observed("N", "presence", "pending", "beforeList", "sent");
        } else {
            let Network::Want(a, g) = frame else {
                panic!("unexpected {frame:?}")
            };
            assert_eq!(prior.wants.remove(&a), Some(g));
        }
    }
    assert!(listed && prior.wants.is_empty());
    t.observed("N", "presence", "pending", "beforeWant", "sent");
    streams.cancel();
    h.drain(first).await;
    h.check(true);
    assert_eq!(h.peers[high].handle(receiver.device_id()), Some(out));
    assert_eq!(h.peers[low].handle(sender.device_id()), Some(incoming));
    for p in &h.peers {
        p.node.shutdown().await.unwrap();
    }
}

#[test]
fn latest_head_while_list_blocked() {
    evidence::histories("peer-network", 100, |tc, t| {
        let position = tc.draw(gs::booleans()).then(|| {
            tc.draw(gs::integers::<usize>().max_value(lalia_proto::link::MAX_SENT_FRAME_BYTES))
        });
        let heads = tc.draw(gs::integers::<u64>().min_value(1).max_value(4));
        let first = usize::from(tc.draw(gs::booleans()));
        let room = CHANNELS[usize::from(tc.draw(gs::booleans()))];
        eprintln!("peer-network position={position:?} heads={heads} first={first} room={room:?}");
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let mut h = History::new(dir.path(), [3600000; 2], false).await;
            h.post(first, room, &mut Totals::default()).await;
            run(&mut h, position, heads, first, t).await;
        });
    });
}

async fn request(star: &mut Star, r: Room, position: Option<usize>, changes: u8, t: &mut Trace) {
    let hub = star.peers[0].node.clone();
    let peer = star.peers[1].node.clone();
    assert!(hub.trust().unwrap().body(r.a()).is_none());
    peer.create_dm(r.body()).await.unwrap();
    let (wait, release) = gate(&star.links[1].0, id(1), position, |frame| {
        matches!(frame, Network::List(..))
    });
    let frames = Arc::new(Mutex::new(Vec::new()));
    let capture = frames.clone();
    peer.set_sync_observer(Some(Arc::new(move |fact| {
        if let Observation::Input(handle, frame) = fact
            && handle.peer == id(1)
        {
            capture.try_lock().unwrap().push(frame.clone());
        }
    })));
    star.connect(1).await;
    let (list, len) = wait.await.unwrap();
    assert_eq!(position.is_some(), len != 0);
    let handle = star.peers[0].handle(id(2)).unwrap();
    let due = || {
        hub.inspect_sync(|keeper, trust, lists, _| {
            let presence = Network::Link(keeper.presence().unwrap());
            (presence, lists.request(keeper, trust, handle))
        })
    };
    let mut progress = hub.watch_progress();
    while due().1.is_none() {
        progress.changed().await.unwrap();
    }
    let (mut presence, wanted) = due();
    assert!(matches!(&wanted, Some(Network::Request(a, _)) if *a == r.a()));
    for _ in 0..changes {
        if star.links[2].1.is_some() {
            star.disconnect(2).await;
        } else {
            star.connect(2).await;
        }
        let next = due();
        assert_ne!(next.0, presence);
        assert_eq!(next.1, wanted);
        presence = next.0;
    }
    let early = frames.lock().unwrap().clone();
    assert!(!early.contains(&presence));
    assert!(!early.iter().any(|f| matches!(f, Network::Request(..))));
    release.send(()).unwrap();
    while hub.trust().unwrap().witness(r.a()).is_none() {
        progress.changed().await.unwrap();
    }
    peer.set_sync_observer(None);
    let frames = std::mem::take(&mut *frames.lock().unwrap());
    let mut late = frames[early.len()..].iter();
    if len != 0 {
        assert_eq!(late.next(), Some(&list));
    }
    assert_eq!(late.next(), Some(&presence));
    let requests: Vec<_> = late.filter(|f| matches!(f, Network::Request(..))).collect();
    assert_eq!(requests, wanted.iter().collect::<Vec<_>>());
    t.observed("N", "presence", "pending", "beforeRequest", "sent");
}

#[test]
fn new_contact_while_request_due() {
    evidence::histories("peer-request", 100, |tc, t| {
        let position = tc.draw(gs::booleans()).then(|| {
            tc.draw(gs::integers::<usize>().max_value(lalia_proto::link::MAX_SENT_FRAME_BYTES))
        });
        let changes = tc.draw(gs::integers::<u8>().min_value(1).max_value(4));
        let linked = tc.draw(gs::booleans());
        let room = PRIVATE[usize::from(tc.draw(gs::booleans()))];
        eprintln!(
            "peer-request position={position:?} changes={changes} linked={linked} room={room:?}"
        );
        let dir = tempfile::tempdir().unwrap();
        worker::run(async {
            let head = Head::new().with(3, Approved(1, 1));
            let mut star = Star::new(dir.path(), head, &[1, 2, 3], room).await;
            if linked {
                star.connect(2).await;
            }
            request(&mut star, room, position, changes, t).await;
            star.shutdown().await;
        });
    });
}
