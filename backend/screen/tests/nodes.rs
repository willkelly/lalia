//! A screen from the program that captures it, through two nodes with a real
//! Link between them, to the picture that a texture of the other one shows.
#[path = "../../test_common.rs"]
mod test_common;

#[cfg(all(feature = "capture", target_os = "linux"))]
#[path = "support/desktop.rs"]
mod desktop;

use std::collections::BTreeSet;
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;

use lalia_node::SystemClock;
use lalia_node::sync::Node;
use lalia_node::sync::profile::{Member, Opening, Reach, Writer};
use lalia_node::voice::{Command, Stream, View};
use lalia_proto::ids::NetworkId;
use lalia_proto::live::{Pictures, Place, Tile};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_screen::{Drawn, Program, Shown};
use tempfile::TempDir;
use test_common::{TestRosterBuilder, seed_aud, seed_dev, seed_enc, seed_sk};
use tokio::runtime::Handle;
use tokio::sync::Notify;

const SERVICE: u8 = 250;

/// All are in the same channel. The first shares, and the others have a Link
/// only to that one.
struct Nodes {
    nodes: Vec<Arc<Node>>,
    place: Place,
    _dir: TempDir,
}

impl Nodes {
    async fn new(count: u8, args: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (network, place) = (NetworkId::from_bytes([7; 32]), seed_aud(1));
        let all: Vec<u8> = (1..=count).collect();
        let mut roster = TestRosterBuilder::new(network, SERVICE).version(1);
        for &i in &all {
            let role = if i == 1 { Role::Founder } else { Role::Member };
            roster = roster.member(i, role, true).device(i, i, true);
        }
        let roster = roster.audience(place, AudienceKind::Channel, &all).sign();
        // The system picks each port while it opens it, so no other program
        // can take it before.
        let open = async |seed: u8, peers: Vec<SocketAddrV4>| {
            let member = Member {
                network,
                service: seed_dev(SERVICE),
                signing: seed_sk(seed),
                encryption: seed_enc(seed),
            };
            let program = Program::new(
                Handle::current(),
                env!("CARGO_BIN_EXE_lalia-share").into(),
                args.iter().map(ToString::to_string).collect(),
            );
            let writer = Writer::acquire(&dir.path().join(format!("{seed}.sqlite3"))).unwrap();
            let reach = Reach::Local {
                port: Some(0),
                peers,
            };
            let (roster, clock) = (Some(roster.clone().into()), Arc::new(SystemClock));
            let open = member.open(
                writer,
                reach,
                roster,
                clock,
                Arc::new(program),
                Opening::Peer,
            );
            open.await.unwrap()
        };
        let mut nodes = vec![open(1, Vec::new()).await];
        let SocketAddr::V4(first) = nodes[0].endpoint().bound_sockets()[0] else {
            unreachable!("it opened an IPv4 port")
        };
        for &seed in &all[1..] {
            nodes.push(open(seed, vec![first]).await);
        }
        let all = Self {
            nodes,
            place: place.into(),
            _dir: dir,
        };
        for node in &all.nodes {
            node.voice().send(Command::Join(all.place));
        }
        all.sees(0, |view| {
            let people = view.places.get(&all.place);
            people.is_some_and(|people| people.len() == all.nodes.len() - 1)
        })
        .await;
        for of in 1..all.nodes.len() {
            all.sees(of, |view| view.places.contains_key(&all.place))
                .await;
        }
        all
    }

    async fn sees(&self, of: usize, what: impl Fn(&View) -> bool) -> Arc<View> {
        let mut view = self.nodes[of].voice().view();
        view.wait_for(|view| view.mine.is_some() && what(view))
            .await
            .unwrap()
            .clone()
    }

    fn click(&self, of: usize, command: Command) {
        self.nodes[of].voice().send(command);
    }

    /// The stream that the watcher is offered, and its size.
    fn offer(&self, view: &View) -> Option<(Stream, (u32, u32))> {
        let person = view.places.get(&self.place)?.first()?;
        let shared = person.shared.as_ref()?;
        Some((
            (person.device, shared.stream),
            (shared.width, shared.height),
        ))
    }

    async fn offered(&self) -> (Stream, (u32, u32)) {
        let view = self.sees(1, |view| self.offer(view).is_some()).await;
        self.offer(&view).unwrap()
    }

    fn tile(&self, view: &View) -> Option<Tile> {
        let person = view.places.get(&self.place)?.first()?;
        Some(person.shared.as_ref()?.tile)
    }

    #[cfg(all(feature = "capture", target_os = "linux"))]
    fn watches(&self, view: &View) -> bool {
        self.tile(view) != Some(Tile::Offered)
    }

    fn plays(&self, view: &View) -> bool {
        self.tile(view) == Some(Tile::Watching(Pictures::Playing))
    }

    /// Waits until the texture of this stream gets such a picture.
    async fn shows(&self, stream: Stream, what: impl Fn(&Shown) -> bool) -> Shown {
        self.sees(1, |view| self.plays(view)).await;
        let feed = self.nodes[1].voice().pictures(stream).unwrap();
        let new = Arc::new(Notify::new());
        let wake = new.clone();
        feed.listen(Some(Box::new(move || wake.notify_one())));
        loop {
            if let Some(shown) = feed.take()
                && what(&shown)
            {
                feed.listen(None);
                return shown;
            }
            new.notified().await;
        }
    }

    async fn end(self) {
        for node in &self.nodes {
            node.shutdown().await.unwrap();
        }
    }
}

/// Which of the invented pictures this is, if it is one.
fn number(drawn: &Drawn, shown: &Shown) -> Option<u32> {
    let side = drawn.height / 4;
    let row = (side + side / 2) as usize * drawn.width as usize;
    let row = &shown.rgba[row * 4..][..drawn.width as usize * 4];
    let left = row
        .as_chunks::<4>()
        .0
        .iter()
        .position(|pixel| pixel[0] > 195)?;
    // The box moves by four pixels, and a decoded edge is a little soft.
    let number = u32::try_from(left + 2).unwrap() / 4;
    let painted = drawn.paint(number);
    let far = shown.rgba.iter().zip(&painted);
    let far: u64 = far.map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    (far < 6 * painted.len() as u64).then_some(number)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moving_picture_goes_from_one_computer_to_another() {
    let two = Nodes::new(2, &["--drawn"]).await;
    two.click(0, Command::Share);
    let (stream, size) = two.offered().await;
    assert_eq!(size, (640, 360));
    two.click(1, Command::Watch(stream));
    let drawn = Drawn {
        width: 640,
        height: 360,
        per_second: 30,
    };
    let first = two
        .shows(stream, |shown| number(&drawn, shown).is_some())
        .await;
    let first = number(&drawn, &first);
    // It moves on, so this is no picture that was only repeated.
    two.shows(stream, |shown| {
        let now = number(&drawn, shown);
        now.is_some() && now != first
    })
    .await;
    two.sees(0, |view| {
        let share = view.mine.as_ref().and_then(|mine| mine.share.as_ref());
        share.is_some_and(|share| !share.picking && share.viewers == [seed_dev(2)])
    })
    .await;
    two.click(0, Command::StopShare);
    two.sees(1, |view| {
        view.places[&two.place]
            .iter()
            .all(|person| person.shared.is_none())
    })
    .await;
    assert!(two.nodes[1].voice().pictures(stream).is_none());
    two.end().await;
}

/// Three watch at most. The others read that it is full, and one of them gets
/// the first free place without another click.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_stream_goes_on_with_the_next_one_who_waits() {
    let all = Nodes::new(5, &["--drawn"]).await;
    all.click(0, Command::Share);
    let (stream, _) = all.offered().await;
    let viewers = async |wanted: &[u8]| {
        let wanted: BTreeSet<_> = wanted.iter().map(|&i| seed_dev(i)).collect();
        all.sees(0, |view| {
            let share = view.mine.as_ref().and_then(|mine| mine.share.as_ref());
            share.is_some_and(|share| {
                share.viewers.iter().copied().collect::<BTreeSet<_>>() == wanted
            })
        })
        .await;
    };
    // One after the other, so it is known who comes too late.
    let watch = async |of: usize| {
        // The offer does not reach all of them at once.
        all.sees(of, |view| all.offer(view).is_some()).await;
        all.click(of, Command::Watch(stream));
    };
    for (of, now) in [(4, &[5][..]), (1, &[2, 5]), (2, &[2, 3, 5])] {
        watch(of).await;
        viewers(now).await;
        all.sees(of, |view| all.plays(view)).await;
    }
    watch(3).await;
    all.sees(3, |view| all.tile(view) == Some(Tile::Full)).await;
    for of in [1, 2, 4] {
        all.sees(of, |view| all.plays(view)).await;
    }
    all.click(4, Command::StopWatching);
    viewers(&[2, 3, 4]).await;
    all.sees(3, |view| all.plays(view)).await;
    all.end().await;
}
