//! Discovery on one real writer. A restart can reuse both handle serials
//! and list generations, so never match observations across logs.
use super::{History, PRIVATE, Trace, id};
use lalia_node::sync::Observation;
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::link::{Frame, Handle};
use lalia_proto::sync::discovery::Recovery;
use lalia_proto::sync::pair::{Event, Reason};
use lalia_proto::sync::{Head, ListPage, Network};
use std::collections::{BTreeMap, BTreeSet};
use std::task::Poll;

type Generation = (u64, Handle);
type Offers = (BTreeSet<AudienceId>, bool, bool);

enum Fact {
    Presence(Handle, Head),
    Refresh(DeviceId, Option<Generation>, Result<(), Reason>),
    Page(Handle, Option<ListPage>),
    NoRequest(Handle),
    NoAnswer(Handle),
    Write(Handle, Network, Vec<u8>, Option<usize>),
    SentPage(Handle, ListPage),
    SentWant(Handle, AudienceId, u64),
    Input(Handle, ListPage),
    Received(
        Handle,
        Option<Generation>,
        Option<Offers>,
        Result<(), Reason>,
    ),
    Recovery(DeviceId, Recovery),
}

#[derive(Default)]
pub(super) struct Log(Vec<Fact>);

impl Log {
    pub(super) fn record(&mut self, local: DeviceId, fact: &Observation<'_>) {
        use Observation as O;
        self.0.push(match fact {
            O::Input(
                h,
                Network::Link(Frame::Presence {
                    version, body_hash, ..
                }),
            ) => Fact::Presence(
                *h,
                Head {
                    version: *version,
                    hash: *body_hash,
                },
            ),
            O::Refresh(peer, lists, result) => Fact::Refresh(*peer, lists.outgoing(*peer), *result),
            O::Page(h, page) => Fact::Page(*h, (*page).clone()),
            O::Request(h, None) => Fact::NoRequest(*h),
            O::Answer(h, None) => Fact::NoAnswer(*h),
            O::NetworkWrite(h, frame @ (Network::List(_) | Network::Want(..)), bytes, result) => {
                Fact::Write(
                    *h,
                    (*frame).clone(),
                    bytes.to_vec(),
                    match result {
                        Poll::Ready(Ok(n)) => Some(*n),
                        Poll::Pending | Poll::Ready(Err(_)) => None,
                    },
                )
            }
            O::SentPage(h, page) => Fact::SentPage(*h, (*page).clone()),
            O::PairInput((_, a), _, _, Event::Sent(h, g)) => Fact::SentWant(*h, *a, *g),
            O::Input(h, Network::List(page)) => Fact::Input(*h, page.clone()),
            O::ReceivePage(h, lists, result) => Fact::Received(
                *h,
                lists.incoming(h.peer),
                lists
                    .offers(h.peer)
                    .map(|(ids, last, partial)| (ids.clone(), last, partial)),
                *result,
            ),
            O::Recovery(result) => Fact::Recovery(local, *result),
            _ => return,
        });
    }

    pub(super) fn check(self, local: DeviceId, history: &History, t: &mut Trace) {
        let mut current = BTreeMap::new();
        let mut reports = Vec::new();
        let mut sent = BTreeMap::new();
        let mut writing = BTreeMap::new();
        let mut after_want = BTreeSet::new();
        let mut audiences = PRIVATE.map(|r| r.a());
        audiences.sort();

        for (i, fact) in self.0.iter().enumerate() {
            let before = &self.0[..i];
            let next = self.0.get(i + 1);
            match fact {
                Fact::Refresh(peer, outgoing, result) => {
                    assert_eq!(*result, Ok(()));
                    current.remove(peer);
                    if let Some((g, h)) = *outgoing {
                        assert_eq!(h.peer, *peer);
                        current.insert(*peer, (g, h));
                        if let Some(Fact::Presence(source, head)) = before.last()
                            && *source == h
                        {
                            reports.push(((g, h), *head));
                        }
                    }
                }
                Fact::Page(h, page) => {
                    let generation = current[&h.peer];
                    assert_eq!(generation.1, *h);
                    // Both DMs fit in one page. Even a completed write for
                    // an older generation cannot retire the current one.
                    assert_eq!(page.is_none(), sent.contains_key(&generation));
                    if let Some(page) = page {
                        assert_eq!(page.generation, generation.0);
                        assert_eq!(page.audiences, audiences);
                        assert!(page.previous.is_none() && page.last && !page.partial);
                        let Some(Fact::Write(writer, Network::List(frame), ..)) = next else {
                            panic!("no write for selected page on {h:?}");
                        };
                        assert_eq!((writer, frame), (h, page));
                    }
                }
                Fact::Write(h, frame, bytes, n) => {
                    assert_eq!(&frame.encode().unwrap(), bytes);
                    if let Network::List(page) = frame {
                        assert!(
                            matches!(before.last(), Some(Fact::Page(writer, Some(selected)))
                            if (writer, selected) == (h, page))
                        );
                    }
                    let Some(n) = *n else { continue };
                    assert!((1..=bytes.len()).contains(&n));
                    assert!(writing.insert(*h, (i, frame, n == bytes.len())).is_none());
                }
                Fact::SentPage(h, page) => {
                    let Some((_, Network::List(written), full)) = writing.remove(h) else {
                        panic!("page completed without a first byte on {h:?}");
                    };
                    assert_eq!(written, page);
                    assert!(sent.insert((page.generation, *h), page.head).is_none());
                    after_want.remove(h);
                    if full {
                        t.wiring("Lists", "Result", "page.Some");
                        t.wiring("Lists", "Input", "sent_page");
                    }
                }
                Fact::SentWant(h, a, g) => {
                    let (start, frame, full) = writing.remove(h).unwrap();
                    assert_eq!(frame, &Network::Want(*a, *g));
                    // This history sends only lists and Wants in the
                    // round robin. A list leaves Request first; a Want
                    // leaves Page first. Don't join the last Page probe
                    // of an idle scan to Request in the next scan.
                    let from_page = after_want.contains(h);
                    after_want.insert(*h);
                    let [earlier @ .., Fact::NoRequest(r), Fact::NoAnswer(b)] = &self.0[..start]
                    else {
                        panic!("missing probes before Want on {h:?}");
                    };
                    assert_eq!((r, b), (h, h));
                    if from_page {
                        assert!(
                            matches!(earlier.last(), Some(Fact::Page(writer, None)) if writer == h)
                        );
                    }
                    if full {
                        if from_page {
                            t.wiring("Lists", "Result", "page.None");
                        }
                        t.wiring("Lists", "Result", "request.None");
                        t.wiring("Lists", "Result", "answer.None");
                    }
                }
                Fact::Input(h, page) => {
                    let Some(Fact::Received(receiver, incoming, offers, result)) = next else {
                        panic!("undispatched list from {h:?}");
                    };
                    assert_eq!(receiver, h);
                    assert_eq!(*result, Ok(()));
                    // A roster change can overtake a started page. If our
                    // own current page proves agreement, it must land.
                    if let Some(generation) = current.get(&h.peer)
                        && generation.1 == *h
                        && sent.get(generation) == Some(&page.head)
                    {
                        assert_eq!(*incoming, Some((page.generation, *h)));
                    }
                    if *incoming == Some((page.generation, *h)) {
                        assert!(page.previous.is_none());
                        assert_eq!(page.audiences, audiences);
                        let ids = page.audiences.iter().copied().collect();
                        assert_eq!(offers.as_ref(), Some(&(ids, page.last, page.partial)));
                        t.wiring("Lists", "Input", "receive_page");
                    }
                }
                Fact::Recovery(owner, result) => {
                    // The history also asserts the public return from this
                    // Node::recovery call before shutting down the node.
                    assert_eq!(*owner, local);
                    let peer = history.peers.iter().find(|p| id(p.seed) == local).unwrap();
                    let trust = peer.node.trust().unwrap();
                    for remote in &history.peers {
                        assert!(!trust.roster().is_blind_peer(id(remote.seed)));
                    }
                    assert_eq!(*result, Recovery::NoHolder);
                    t.wiring("Lists", "Result", "recovery.NoHolder");
                }
                Fact::Presence(..)
                | Fact::Received(..)
                | Fact::NoRequest(_)
                | Fact::NoAnswer(_) => {}
            }
        }
        // Presence can arrive after our own list was already sent. Require
        // the report, the refreshed writer and its actual page to agree.
        for (generation, head) in reports {
            if let Some(written) = sent.get(&generation) {
                assert_eq!(*written, head);
                t.wiring("Lists", "Input", "refresh");
            }
        }
    }
}
