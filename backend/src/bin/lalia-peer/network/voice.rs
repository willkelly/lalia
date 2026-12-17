//! The connection owns the voice allocator, even between calls. Never
//! move a pending subscription or an established channel to another Live.
use super::{runner::Launch, *};
use lalia::network_sync::voice::{
    Channel, Input as VoiceInput, Subscription,
    runner::{Runner, Wake},
    signal::{Exchange, Message, Signal},
};
use lalia_core::{
    roster::Roster,
    voice::{
        Call, Effect, EndReason, Event as Intent, Phase,
        pair::{Access as Permission, Frame, Pair, Scope},
        room::{Audience, Error, Evidence, Member, Record, Room, Update, Verifier},
    },
};
use serde_json::json;
use std::task::Poll;
use tokio::time::Instant;
#[path = "voice/calls.rs"]
mod calls;
#[path = "voice/quality.rs"]
mod quality;
pub(super) use calls::Calls;

pub(super) enum Lane {
    Closed,
    Waiting(oneshot::Sender<Subscription>),
    Opening(oneshot::Receiver<Channel>),
    Live(Box<Line>),
}

pub(super) struct Line {
    channel: Channel,
    announced: Option<Id>,
    leaving: Option<(Id, Record)>,
    exchanges: BTreeMap<Id, Inventory>,
}

#[derive(Default)]
struct Inventory {
    exchange: Exchange,
    sent: Option<Id>,
    publish: bool,
    refresh: bool,
    abandon: Option<Record>,
    resume: Option<Duration>,
    needs_controls: bool,
}

impl Inventory {
    fn pending(&self) -> bool {
        self.publish || self.refresh || self.abandon.is_some()
    }

    fn drain(
        &mut self,
        channel: &mut Channel,
        room: &Room,
        access: Permission<'_>,
        now: Duration,
        active: bool,
    ) {
        if channel.room_capacity()
            && let Some(record) = self.abandon.take()
        {
            channel.signal(room, access, now, Message::Abandon { record });
        }
        if self.refresh && channel.room_capacity() {
            self.refresh = false;
            channel.signal(room, access, now, Message::Refresh);
        }
        if !self.publish || !channel.room_capacity() {
            return;
        }
        self.publish = false;
        // Don't replace the outbound snapshot until the corresponding
        // digest can actually enter the ordered stream.
        if let Some(peer) = channel.peer(access, now)
            && let Ok((digest, message)) =
                self.exchange
                    .advertise(room, peer, active && self.sent.is_none())
            && channel.signal(room, access, now, message)
        {
            self.sent = Some(digest);
        }
    }
}

impl Line {
    fn acknowledge(&mut self, id: Id, withdrawal: Id, roster: &Roster) {
        if self.leaving.as_ref().is_some_and(|(root, record)| {
            *root == id && record.verified_id(roster) == Ok(withdrawal)
        }) {
            self.leaving = None;
        }
    }
}

impl Lane {
    fn line(&mut self) -> Option<&mut Line> {
        if let Self::Live(line) = self {
            Some(line)
        } else {
            None
        }
    }

    fn enable(&mut self, local: EndpointId, genesis: Id) {
        let Self::Waiting(start) = std::mem::replace(self, Self::Closed) else {
            unreachable!("only a parked subscription can open")
        };
        let (ready, rx) = oneshot::channel();
        if start
            .send(Subscription {
                local,
                genesis,
                ready,
            })
            .is_ok()
        {
            *self = Self::Opening(rx);
        }
    }
}

impl Session<'_> {
    fn can_wait_for_voice(&self) -> bool {
        // Direct calls don't require a local General feed. Room projection
        // checks audience eligibility separately for each signed root.
        self.direct.blocks_known()
            && self.read_only().is_none()
            && self.directory.account_pause(self.local).is_none()
    }

    pub(super) fn voice_eligible(&self) -> bool {
        self.can_wait_for_voice() && self.direct.ready()
    }

    pub(super) fn probe_voice(&self, connection: &Connection) -> bool {
        self.can_wait_for_voice()
            && (!matches!(self.runner, Launch::Disabled | Launch::Unavailable)
                || self.calls.serving_departures())
            && permitted(&self.directory, connection)
    }

    pub(super) fn check_voice(&mut self) {
        if !self.can_wait_for_voice() {
            self.runner.disable();
            self.retire_voice();
            self.calls.forget_rooms();
            return;
        }
        // A new installation may finish bootstrap on this very link.
        // Keep its one-shot subscription pending, without opening either
        // signaling or audio until the sealed baseline is available.
        if !self.direct.ready() {
            return;
        }
        if matches!(self.runner, Launch::Disabled | Launch::Unavailable) {
            self.serve_departures();
        }
        let serving = self.calls.serving_departures();
        for link in self.links.values_mut() {
            if matches!(link.voice, Lane::Closed) {
                continue;
            }
            if !permitted(&self.directory, &link.connection)
                || !serving && matches!(self.runner, Launch::Disabled | Launch::Unavailable)
            {
                link.voice = Lane::Closed;
                continue;
            }
            match &link.voice {
                Lane::Waiting(_) if serving || matches!(self.runner, Launch::Connected(_)) => {
                    link.voice.enable(self.local, self.directory.genesis());
                }
                Lane::Live(line) if !line.channel.is_open() => link.voice = Lane::Closed,
                _ => {}
            }
        }
        self.refresh_voice();
    }
}

fn permitted(directory: &Directory, connection: &Connection) -> bool {
    let remote = connection.remote_id();
    connection.alpn() == transport::ALPN
        && connection.close_reason().is_none()
        && connection.max_datagram_size().is_some()
        && directory.active(remote)
        && directory.account_pause(remote).is_none()
}

// No chat event or detached waiter per connection. A dropped or replaced
// link drops the receiver, cancelling the exchange even during startup.
async fn next_link(links: &mut BTreeMap<EndpointId, Live>, after: Option<EndpointId>) -> Trigger {
    let mut pending: Vec<_> = links
        .iter_mut()
        .filter(|(_, l)| matches!(l.voice, Lane::Opening(_) | Lane::Live(_)))
        .map(|(&endpoint, link)| {
            (
                endpoint,
                Box::pin(async move {
                    match &mut link.voice {
                        Lane::Opening(rx) => {
                            link.voice = match rx.await {
                                Ok(channel)
                                    if channel.source().endpoint == endpoint
                                        && channel.source().connection
                                            == link.connection.stable_id()
                                        && channel.is_open() =>
                                {
                                    Lane::Live(Box::new(Line {
                                        channel,
                                        announced: None,
                                        leaving: None,
                                        exchanges: BTreeMap::new(),
                                    }))
                                }
                                _ => Lane::Closed,
                            };
                            Trigger::Link(endpoint, None)
                        }
                        Lane::Live(line) => {
                            let pending = line.exchanges.values().any(Inventory::pending);
                            let input = line.channel.service(pending).await;
                            if input.is_none() {
                                link.voice = Lane::Closed;
                            }
                            Trigger::Link(endpoint, input)
                        }
                        _ => unreachable!(),
                    }
                }),
            )
        })
        .collect();
    if let Some(last) = after {
        let split = pending.partition_point(|(id, _)| *id <= last);
        pending.rotate_left(split);
    }
    std::future::poll_fn(|cx| {
        for (_, input) in &mut pending {
            if let Poll::Ready(trigger) = input.as_mut().poll(cx) {
                return Poll::Ready(trigger);
            }
        }
        Poll::Pending
    })
    .await
}

pub(super) enum Trigger {
    Link(EndpointId, Option<VoiceInput>),
    Device(Option<Wake>),
    Deadline,
    Sample,
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_voice::wire::{self, Message as Audio, Reader};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };

    fn attach(session: &mut Session<'_>) -> io::Result<(UnixStream, UnixStream)> {
        let (control, commands) = UnixStream::pair()?;
        let (media, packets) = UnixStream::pair()?;
        session.runner = Launch::Connected(Box::new(Runner::new(control, media)));
        session.check_voice();
        Ok((commands, packets))
    }

    async fn step(session: &mut Session<'_>) {
        let serving = session.calls.serving_departures();
        session.check_voice();
        let event = session
            .calls
            .wait(&mut session.links, &mut session.runner)
            .await;
        session.voice_event(event);
        assert!(
            matches!(session.runner, Launch::Connected(_))
                || serving && session.calls.serving_departures()
        );
    }

    async fn drive<T>(
        a: &mut Session<'_>,
        b: &mut Session<'_>,
        future: impl Future<Output = T>,
    ) -> T {
        tokio::pin!(future);
        loop {
            tokio::select! {
                result = &mut future => return result,
                () = step(a) => {}
                () = step(b) => {}
            }
        }
    }

    async fn read(socket: &mut UnixStream, lane: wire::Lane) -> Audio {
        read_generation(socket, lane, 1).await
    }

    async fn read_generation(socket: &mut UnixStream, lane: wire::Lane, generation: u64) -> Audio {
        let mut reader = Reader::new(lane);
        loop {
            let n = socket.read(reader.buffer()).await.unwrap();
            if let Some(frame) = reader.advance(n).unwrap() {
                assert_eq!(frame.generation.get(), generation);
                return frame.message;
            }
        }
    }

    async fn write(socket: &mut UnixStream, message: Audio) {
        let frame = wire::Frame {
            generation: 1.try_into().unwrap(),
            message,
        };
        socket
            .write_all(frame.encode().unwrap().as_ref())
            .await
            .unwrap();
    }

    fn view(session: &Session<'_>) -> Value {
        let mut snapshot = json!({});
        session.voice_view(&mut snapshot);
        snapshot
    }

    async fn unmute(
        a: &mut Session<'_>,
        b: &mut Session<'_>,
        control: &mut UnixStream,
    ) -> Result<std::num::NonZeroU64> {
        let interval = view(a)["voice_call"]["interval"].clone();
        a.voice_command(
            json!({"op":"voice","action":"unmute","generation":1,"interval":interval}),
        )?;
        let Audio::Prepare(request) = drive(a, b, read(control, wire::Lane::ToRunner)).await else {
            panic!("expected a new microphone request")
        };
        write(
            control,
            Audio::Mic {
                request,
                success: true,
            },
        )
        .await;
        assert!(
            drive(a, b, read(control, wire::Lane::ToRunner)).await
                == Audio::Gate {
                    request,
                    open: true
                }
        );
        Ok(request)
    }

    async fn audio(
        a: &mut Session<'_>,
        b: &mut Session<'_>,
        input: &mut UnixStream,
        output: &mut UnixStream,
        request: std::num::NonZeroU64,
        sequence: u32,
    ) -> std::num::NonZeroU64 {
        let expected = wire::Packet::new(sequence, &[0x78; 80]).unwrap();
        write(
            input,
            Audio::Encoded {
                request,
                packet: expected,
            },
        )
        .await;
        let Audio::Received { stream, packet, .. } =
            drive(a, b, read(output, wire::Lane::Received)).await
        else {
            panic!()
        };
        assert!(packet == expected);
        stream
    }

    // Opening a voice lane requires both peers to have sent their current
    // roster. Service chat requests during reconnection as well as startup.
    async fn advance(
        host: &mut Session<'_>,
        guest: &mut Session<'_>,
        sending: &mut Routes,
        receiving: &mut Routes,
        rx: &mut mpsc::Receiver<Event>,
    ) -> Result<()> {
        tokio::select! {
            () = step(host) => {}
            () = step(guest) => {}
            Some(event) = rx.recv() => {
                if event.source.endpoint == host.local {
                    guest.sync(event, receiving)?;
                } else {
                    host.sync(event, sending)?;
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn issuer_sends_expiry_on_the_original_link_and_accepts_a_crossing_confirmation()
    -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let (a, b, directory, _) = paused::profiles(tmp.path()).await?;
        let mut host = paused::session(&alice, directory.clone())?;
        let mut guest = paused::session(&bob, directory.clone())?;
        let (mut ac, _am) = attach(&mut host)?;
        let (mut bc, _bm) = attach(&mut guest)?;
        let (tx, mut rx) = mpsc::channel(32);
        let (mut sending, mut receiving) = tokio::try_join!(
            paused::connect(&mut host, &a, &b, tx.clone()),
            paused::connect(&mut guest, &b, &a, tx)
        )?;
        host.voice_command(
            json!({"op":"voice","action":"dial","generation":0,"target":GENERAL_CHAT}),
        )?;
        let controls = wire::Lane::ToRunner;
        assert!(matches!(
            drive(&mut host, &mut guest, read(&mut ac, controls)).await,
            Audio::Open { .. }
        ));
        let root = view(&host)["voice_call"]["root"].clone();
        while view(&guest)["voice_rooms"][0]["root"] != root {
            advance(&mut host, &mut guest, &mut sending, &mut receiving, &mut rx).await?;
        }
        guest.voice_command(json!({"op":"voice","action":"join","generation":0,"root":root}))?;
        let id = direct::account(&format!("@{}", root.as_str().unwrap())).unwrap();
        // Hold the guest's original proposal in flight while the issuer
        // expires its reservation on its independent monotonic clock.
        let line = guest.links.get_mut(&a.id()).unwrap().voice.line().unwrap();
        async fn next(host: &mut Session<'_>, channel: &mut Channel) -> VoiceInput {
            loop {
                tokio::select! {
                    () = step(host) => {}
                    input = channel.next() => break input.unwrap(),
                }
            }
        }
        let channel = &mut line.channel;
        let proposal = next(&mut host, channel).await;
        host.calls.advance_to_expiry(id);
        host.voice_event(Trigger::Deadline);
        let mut cancellation = next(&mut host, channel).await;
        let access = Permission {
            call: &Call::default(),
            roster: &directory.roster,
            blocked: &BTreeSet::new(),
            unrestricted: true,
        };
        let signal = channel.take_signal(&mut cancellation, access).unwrap();
        assert_eq!(signal.root, id);
        assert!(matches!(signal.message, Message::Abandon { .. }));
        guest.voice_event(Trigger::Link(a.id(), Some(proposal)));
        assert!(matches!(
            drive(&mut host, &mut guest, read(&mut bc, controls)).await,
            Audio::Open { .. }
        ));
        while view(&host)["voice_rooms"][0]["members"]
            .as_array()
            .unwrap()
            .len()
            == 1
        {
            tokio::select! {
                () = step(&mut host) => {}
                () = step(&mut guest) => {}
            }
        }
        assert_eq!(view(&guest)["voice_call"]["phase"], "listening");
        Ok(())
    }

    #[tokio::test]
    async fn general_withdraws_on_exit_runner_loss_suspension_and_offline_leave() -> Result<()> {
        enum End {
            Exit,
            Runner,
            Storage,
            Offline,
            OfflineRunner,
            LeaveThenExit,
        }
        for end in [
            End::Exit,
            End::Runner,
            End::Storage,
            End::Offline,
            End::OfflineRunner,
            End::LeaveThenExit,
        ] {
            let tmp = tempfile::tempdir()?;
            let alice = tmp.path().join("alice");
            let bob = tmp.path().join("bob");
            let (a, b, directory, _) = paused::profiles(tmp.path()).await?;
            let mut host = paused::session(&alice, directory.clone())?;
            let mut guest = paused::session(&bob, directory)?;
            let (mut ac, _am) = attach(&mut host)?;
            let (mut bc, _bm) = attach(&mut guest)?;
            let (tx, mut rx) = mpsc::channel(32);
            let (mut sending, mut receiving) = tokio::try_join!(
                paused::connect(&mut host, &a, &b, tx.clone()),
                paused::connect(&mut guest, &b, &a, tx.clone())
            )?;
            host.voice_command(
                json!({"op":"voice","action":"dial","generation":0,"target":GENERAL_CHAT}),
            )?;
            let controls = wire::Lane::ToRunner;
            let ready = Audio::Ready {
                recovery: None,
                route: wire::Route::Headphones,
            };
            assert!(matches!(
                drive(&mut host, &mut guest, read(&mut ac, controls)).await,
                Audio::Open { .. }
            ));
            write(
                &mut ac,
                Audio::Ready {
                    recovery: None,
                    route: wire::Route::ListenOnly,
                },
            )
            .await;
            let root = view(&host)["voice_call"]["root"].clone();
            while view(&guest)["voice_rooms"][0]["root"] != root {
                advance(&mut host, &mut guest, &mut sending, &mut receiving, &mut rx).await?;
            }
            guest
                .voice_command(json!({"op":"voice","action":"join","generation":0,"root":root}))?;
            assert!(matches!(
                drive(&mut host, &mut guest, read(&mut bc, controls)).await,
                Audio::Open { .. }
            ));
            write(&mut bc, ready).await;
            let Audio::Bind { stream, .. } =
                drive(&mut host, &mut guest, read(&mut ac, controls)).await
            else {
                panic!()
            };
            assert!(matches!(
                drive(&mut host, &mut guest, read(&mut bc, controls)).await,
                Audio::Bind { .. }
            ));
            let listening = view(&host)["voice_call"].clone();
            assert_eq!(listening["route"], "listen_only");
            assert_eq!(listening["output"], true);
            assert_eq!(
                host.voice_command(json!({"op":"voice", "action":"unmute",
                "generation":1, "interval":listening["interval"]}))
                    .unwrap_err(),
                "Microphone unavailable on this output."
            );
            let _mic = unmute(&mut guest, &mut host, &mut bc).await?;
            let leave = json!({"op":"voice","action":"leave","generation":1});
            let seats = |s: &Session<'_>| {
                view(s)["voice_rooms"][0]["members"]
                    .as_array()
                    .unwrap()
                    .len()
            };
            assert_eq!(seats(&host), 2);
            if matches!(end, End::Offline | End::OfflineRunner) {
                sending.set(vec![])?;
                receiving.set(vec![])?;
                host.links.clear();
                guest.links.clear();
                host.check_voice();
                guest.check_voice();
                if matches!(end, End::OfflineRunner) {
                    bc.shutdown().await?;
                    while matches!(guest.runner, Launch::Connected(_)) {
                        let event = guest.calls.wait(&mut guest.links, &mut guest.runner).await;
                        guest.voice_event(event);
                        guest.check_voice();
                    }
                    assert!(guest.calls.serving_departures());
                } else {
                    guest.voice_command(leave)?;
                }
                assert_eq!(seats(&host), 2);
                sending.set(vec![b.addr()])?;
                receiving.set(vec![a.addr()])?;
                let (left, right) = tokio::join!(sending.next(), receiving.next());
                for (session, event) in [(&mut host, left), (&mut guest, right)] {
                    let Some(network_routes::Event::Online { connection, .. }) = event else {
                        panic!()
                    };
                    tokio::spawn(session.open_link(
                        connection,
                        false,
                        oneshot::channel().0,
                        tx.clone(),
                    ));
                }
                if matches!(end, End::OfflineRunner) {
                    // The departed guest advertises just once. Drop the
                    // host's first fetch and expire both clocks. Only a
                    // fresh request can recover the missed withdrawal.
                    while guest.calls.advance_to_deadline(&guest.links).is_none() {
                        advance(&mut host, &mut guest, &mut sending, &mut receiving, &mut rx)
                            .await?;
                    }
                    assert!(!guest.voice_event(Trigger::Deadline));
                    let line = guest.links.get_mut(&a.id()).unwrap().voice.line().unwrap();
                    let access = Permission {
                        call: &Call::default(),
                        roster: &guest.directory.roster,
                        blocked: guest.direct.blocked(),
                        unrestricted: true,
                    };
                    let id = loop {
                        tokio::select! {
                            () = step(&mut host) => {}
                            input = line.channel.next() => {
                                if let Some(signal) = line.channel.take_signal(&mut input.unwrap(), access)
                                    && matches!(signal.message, Message::Fetch { .. })
                                {
                                    break signal.root;
                                }
                            }
                        }
                    };
                    host.calls.miss_page();
                    host.voice_event(Trigger::Deadline);
                    let line = host.links.get_mut(&b.id()).unwrap().voice.line().unwrap();
                    assert!(line.exchanges[&id].refresh);
                }
                while seats(&host) == 2 {
                    advance(&mut host, &mut guest, &mut sending, &mut receiving, &mut rx).await?;
                }
                if matches!(end, End::OfflineRunner) {
                    assert!(view(&guest).get("voice_call").is_none());
                    // The withdrawal was fetched after reconnect. The guest
                    // has no audio runner left to wake it for cleanup.
                    guest.calls.advance_to_deadline(&guest.links).unwrap();
                    assert!(!guest.voice_event(Trigger::Deadline));
                    assert!(guest.calls.advance_to_deadline(&guest.links).is_none());
                    assert!(guest.calls.serving_departures());
                    assert!(
                        guest
                            .voice_command(
                                json!({"op":"voice","action":"join","generation":0,"root":root})
                            )
                            .is_err()
                    );
                } else {
                    assert_eq!(view(&guest)["voice_call"]["phase"], "idle");
                }
            } else {
                let close = async {
                    match end {
                        End::Storage => guest.suspend(&mut receiving).await?,
                        End::Runner => {
                            bc.shutdown().await?;
                            while matches!(guest.runner, Launch::Connected(_)) {
                                let event =
                                    guest.calls.wait(&mut guest.links, &mut guest.runner).await;
                                guest.voice_event(event);
                                guest.check_voice();
                            }
                            assert!(guest.links[&a.id()].connection.close_reason().is_none());
                            assert_eq!(guest.shutdown_voice().await, 1);
                        }
                        End::Exit => assert_eq!(guest.shutdown_voice().await, 1),
                        End::LeaveThenExit => {
                            guest.voice_command(leave)?;
                            assert_eq!(guest.shutdown_voice().await, 1);
                        }
                        End::Offline | End::OfflineRunner => unreachable!(),
                    }
                    Ok::<_, Box<dyn std::error::Error>>(())
                };
                tokio::pin!(close);
                loop {
                    tokio::select! {
                        done = &mut close => { done?; break; }
                        () = step(&mut host) => {}
                    }
                }
            }
            assert_eq!(seats(&host), 1);
            assert_eq!(view(&host)["voice_call"]["root"], root);
            assert_eq!(view(&host)["voice_call"]["phase"], "listening");
            let flush = read(&mut ac, controls);
            tokio::pin!(flush);
            loop {
                tokio::select! {
                    message = &mut flush => { assert!(message == Audio::Flush(stream)); break; }
                    () = step(&mut host) => {}
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn general_keeps_both_seats_across_a_cut_and_flushes_a_revoked_peer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let (a, b, directory, _) = paused::profiles(tmp.path()).await?;
        let mut host = paused::session(&alice, directory.clone())?;
        let mut guest = paused::session(&bob, directory.clone())?;
        host.open_files();
        guest.open_files();
        let (mut ac, mut am) = attach(&mut host)?;
        let (mut bc, mut bm) = attach(&mut guest)?;
        let (tx, mut rx) = mpsc::channel(32);
        let (mut sending, mut receiving) = tokio::try_join!(
            paused::connect(&mut host, &a, &b, tx.clone()),
            paused::connect(&mut guest, &b, &a, tx.clone())
        )?;
        paused::watch_handshake(&mut host, &mut guest).await?;
        host.voice_command(
            json!({"op":"voice","action":"dial","generation":0,"target":GENERAL_CHAT}),
        )?;
        let controls = wire::Lane::ToRunner;
        assert!(matches!(
            drive(&mut host, &mut guest, read(&mut ac, controls)).await,
            Audio::Open { .. }
        ));
        let room = view(&host)["voice_call"]["root"].clone();
        while view(&guest)["voice_rooms"][0]["root"] != room {
            advance(&mut host, &mut guest, &mut sending, &mut receiving, &mut rx).await?;
        }
        assert_eq!(view(&guest)["voice_call"]["phase"], "idle");
        assert_eq!(view(&guest)["voice_rooms"][0]["target"], GENERAL_CHAT);
        assert_eq!(view(&guest)["voice_rooms"][0]["limit"], 16);
        let block = |blocked| json!({"op":"set_dm_block","account":view(&guest)["voice_rooms"][0]["members"][0]["account"],"blocked":blocked});
        let (hide, mut show) = (block(true), block(false));
        guest.set_dm_block(hide.clone())?;
        guest.check_voice();
        assert_eq!(view(&guest)["voice_rooms"], json!([]));
        assert!(
            guest
                .voice_command(json!({"op":"voice","action":"join","generation":0,"root":room}))
                .is_err()
        );
        show["review"] = guest.block_review().into();
        guest.set_dm_block(show.clone())?;
        guest.check_voice();
        assert_eq!(view(&guest)["voice_rooms"][0]["root"], room);
        guest.voice_command(json!({"op":"voice","action":"join","generation":0,"root":room}))?;
        assert!(matches!(
            drive(&mut host, &mut guest, read(&mut bc, controls)).await,
            Audio::Open { .. }
        ));
        let ready = Audio::Ready {
            recovery: None,
            route: wire::Route::Headphones,
        };
        write(&mut ac, ready).await;
        write(&mut bc, ready).await;
        let Audio::Bind { stream: old_a, .. } =
            drive(&mut host, &mut guest, read(&mut ac, controls)).await
        else {
            panic!()
        };
        let Audio::Bind { stream: old_b, .. } =
            drive(&mut host, &mut guest, read(&mut bc, controls)).await
        else {
            panic!()
        };
        let a_mic = unmute(&mut host, &mut guest, &mut ac).await?;
        let b_mic = unmute(&mut guest, &mut host, &mut bc).await?;
        assert_eq!(
            audio(&mut host, &mut guest, &mut am, &mut bm, a_mic, 1).await,
            old_b
        );
        assert_eq!(
            audio(&mut guest, &mut host, &mut bm, &mut am, b_mic, 1).await,
            old_a
        );

        // Exercise the ordinary chat dispatcher and Watch's independent
        // unidirectional stream on the same live voice connection.
        let offered = paused::offer_file(
            &mut host,
            &mut sending,
            &tmp.path().join("film.mp4"),
            &[42; 4096],
        )
        .await?;
        let card = &offered["files"][0];
        while guest.snapshot(None, None)?["files"][0]["id"] != card["id"] {
            advance(&mut host, &mut guest, &mut sending, &mut receiving, &mut rx).await?;
        }
        let media = format!(
            "general:{}:{}",
            card["id"].as_str().unwrap(),
            card["blob"]["id"].as_str().unwrap()
        );
        let start = json!({"action":{"op":"host","chat":GENERAL_CHAT,
            "media_id":media,"title":"Film","duration_ms":10_000}});
        assert_eq!(host.watch_command(Some(2), start), (Some(2), None));
        // As in the main loop, snapshotting the host publishes the offer.
        let party = host.snapshot(None, None)?["watch"]["session"].clone();
        guest.parties.next().await.apply(&mut guest);
        let preview = guest.snapshot(None, None)?;
        assert_eq!(preview["watch"]["status"], "preview");
        assert_eq!(preview["watch"]["session"], party);
        assert_eq!(view(&guest)["voice_rooms"][0]["members"][0]["ready"], true);

        let old = host.links[&b.id()].connection.clone();
        sending.set(vec![])?;
        receiving.set(vec![])?;
        host.links.clear();
        guest.links.clear();
        host.check_voice();
        guest.check_voice();
        assert!(drive(&mut host, &mut guest, read(&mut ac, controls)).await == Audio::Flush(old_a));
        assert!(drive(&mut host, &mut guest, read(&mut bc, controls)).await == Audio::Flush(old_b));
        for session in [&host, &guest] {
            let snapshot = view(session);
            assert_eq!(snapshot["voice_call"]["phase"], "talking");
            let members = snapshot["voice_rooms"][0]["members"].as_array().unwrap();
            assert_eq!(members.len(), 2);
            assert!(
                members
                    .iter()
                    .all(|m| m["bookkeeper"] == true && m["ready"] == false)
            );
        }
        sending.set(vec![b.addr()])?;
        receiving.set(vec![a.addr()])?;
        let (left, right) = tokio::join!(sending.next(), receiving.next());
        for (session, event) in [(&mut host, left), (&mut guest, right)] {
            let Some(network_routes::Event::Online { connection, .. }) = event else {
                panic!()
            };
            tokio::spawn(session.open_link(connection, false, oneshot::channel().0, tx.clone()));
        }
        assert_ne!(host.links[&b.id()].connection.stable_id(), old.stable_id());
        while !matches!(host.links[&b.id()].voice, Lane::Live(_))
            || !matches!(guest.links[&a.id()].voice, Lane::Live(_))
        {
            advance(&mut host, &mut guest, &mut sending, &mut receiving, &mut rx).await?;
        }
        let Audio::Bind { stream: new_a, .. } =
            drive(&mut host, &mut guest, read(&mut ac, controls)).await
        else {
            panic!()
        };
        let Audio::Bind { stream: new_b, .. } =
            drive(&mut host, &mut guest, read(&mut bc, controls)).await
        else {
            panic!()
        };
        assert!(new_a > old_a && new_b > old_b);
        assert_eq!(
            audio(&mut host, &mut guest, &mut am, &mut bm, a_mic, 2).await,
            new_b
        );
        assert_eq!(
            audio(&mut guest, &mut host, &mut bm, &mut am, b_mic, 2).await,
            new_a
        );
        while [&host, &guest]
            .iter()
            .any(|s| view(s)["voice_rooms"][0]["members"][1]["bookkeeper"] == true)
        {
            tokio::select! {
                () = step(&mut host) => {}
                () = step(&mut guest) => {}
            }
        }
        // Block a talking peer without closing the chat connection. The
        // peer doesn't know about the block and continues sending audio.
        guest.set_dm_block(hide)?;
        guest.check_voice();
        assert!(drive(&mut host, &mut guest, read(&mut bc, controls)).await == Audio::Flush(new_b));
        write(
            &mut am,
            Audio::Encoded {
                request: a_mic,
                packet: wire::Packet::new(3, &[0x78; 80]).unwrap(),
            },
        )
        .await;
        loop {
            tokio::select! {
                () = step(&mut host) => {}
                event = guest.calls.wait(&mut guest.links, &mut guest.runner) => {
                    let packet = matches!(&event, Trigger::Link(ep, Some(input)) if *ep == a.id() && input.is_datagram());
                    guest.voice_event(event);
                    if packet { break; }
                }
            }
        }
        show["review"] = guest.block_review().into();
        guest.set_dm_block(show)?;
        guest.check_voice();
        assert!(drive(&mut host, &mut guest, read(&mut ac, controls)).await == Audio::Flush(new_a));
        let Audio::Bind {
            stream: rebound_a, ..
        } = drive(&mut host, &mut guest, read(&mut ac, controls)).await
        else {
            panic!()
        };
        let Audio::Bind {
            stream: rebound_b, ..
        } = drive(&mut host, &mut guest, read(&mut bc, controls)).await
        else {
            panic!()
        };
        assert!(rebound_a > new_a && rebound_b > new_b);
        // The first Received frame on the runner socket must be the new
        // packet. No timing assumption about an empty socket is needed.
        assert_eq!(
            audio(&mut host, &mut guest, &mut am, &mut bm, a_mic, 4).await,
            rebound_b
        );
        let root =
            SigningKey::from_bytes(&fs::read(alice.join("network.root"))?.try_into().unwrap());
        let mut removed = (*directory).clone();
        removed.roster = directory
            .roster
            .remove(&root, directory.local_grant(b.id()).unwrap().account, &[])
            .unwrap();
        host.directory = Arc::new(removed);
        host.check_voice();
        assert!(
            drive(&mut host, &mut guest, read(&mut ac, controls)).await == Audio::Flush(rebound_a)
        );
        let snapshot = view(&host);
        assert_eq!(snapshot["voice_call"]["root"], room);
        assert_eq!(
            snapshot["voice_rooms"][0]["members"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(matches!(host.links[&b.id()].voice, Lane::Closed));
        Ok(())
    }

    async fn mesh(
        session: &mut Session<'_>,
        local: &iroh::Endpoint,
        peers: [&iroh::Endpoint; 2],
    ) -> Result<(Routes, mpsc::Receiver<Event>)> {
        let mut routes = Routes::start(
            local.clone(),
            peers.iter().map(|p| p.addr()).collect(),
            session.directory.genesis(),
            transport::CHAT_GENERATION,
        )?;
        let (tx, mut rx) = mpsc::channel(32);
        while session.links.len() < peers.len() {
            let Some(network_routes::Event::Online {
                connection,
                text_generation: None,
                ..
            }) = routes.next().await
            else {
                panic!("expected full mesh")
            };
            tokio::spawn(session.open_link(connection, false, oneshot::channel().0, tx.clone()));
        }
        while session
            .links
            .values()
            .any(|link| !matches!(link.voice, Lane::Live(_)))
        {
            tokio::select! {
                () = step(session) => {}
                Some(event) = rx.recv() => { session.sync(event, &mut routes)?; }
            }
        }
        Ok((routes, rx))
    }

    enum Transfer {
        Accept,
        Cancel,
        Expire,
        Refuse,
        Changed,
    }

    #[tokio::test]
    async fn move_refusal_ends_only_the_matching_attempt() -> Result<()> {
        transfer(Transfer::Refuse).await
    }

    #[tokio::test]
    async fn changed_roster_cancels_move_consent_before_acceptance() -> Result<()> {
        transfer(Transfer::Changed).await
    }

    #[tokio::test]
    async fn moving_a_live_direct_call_flushes_before_acceptance_and_starts_muted() -> Result<()> {
        transfer(Transfer::Accept).await
    }

    #[tokio::test]
    async fn cancelling_a_move_requires_explicit_muted_rejoin() -> Result<()> {
        transfer(Transfer::Cancel).await
    }

    #[tokio::test]
    async fn losing_the_successor_expires_the_direct_call() -> Result<()> {
        transfer(Transfer::Expire).await
    }

    async fn transfer(outcome: Transfer) -> Result<()> {
        use lalia_core::roster::{Device, DeviceRequest};
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let laptop = tmp.path().join("laptop");
        let (a, b, mut directory, _) = paused::profiles(tmp.path()).await?;
        configure_fixture(
            &laptop,
            &[
                "request".into(),
                "127.0.0.1:4513".into(),
                tmp.path().join("pin").into(),
            ],
        )?;
        let c = paused::endpoint(&laptop).await?;
        let account = directory.local_grant(a.id()).unwrap().account;
        let signing =
            SigningKey::from_bytes(&fs::read(laptop.join("network.device"))?.try_into().unwrap());
        let owner =
            SigningKey::from_bytes(&fs::read(alice.join("network.root"))?.try_into().unwrap());
        let pairing = DeviceRequest::new(
            directory.roster.pin(),
            account,
            &Device {
                incarnation: [77; 32],
                endpoint: &SigningKey::from_bytes(&existing_identity(&laptop)?.to_bytes()),
                signing_key: &signing,
            },
            lalia::hpke::Secret::from_bytes(
                fs::read(laptop.join("network.recipient"))?
                    .try_into()
                    .unwrap(),
            )
            .public(),
        )
        .map_err(invalid)?;
        Arc::make_mut(&mut directory).roster = directory
            .roster
            .pair_device(&owner, account, pairing)
            .map_err(invalid)?;
        fs::copy(
            alice.join("network.history-key"),
            laptop.join("network.history-key"),
        )?;
        let mut old = paused::session(&alice, directory.clone())?;
        let mut remote = paused::session(&bob, directory.clone())?;
        let mut new = paused::session(&laptop, directory.clone())?;
        let (mut ac, mut am) = attach(&mut old)?;
        let (mut bc, mut bm) = attach(&mut remote)?;
        let (mut cc, mut cm) = attach(&mut new)?;
        let _mesh = tokio::try_join!(
            mesh(&mut old, &a, [&b, &c]),
            mesh(&mut remote, &b, [&a, &c]),
            mesh(&mut new, &c, [&a, &b])
        )?;
        let controls = wire::Lane::ToRunner;
        let ready = Audio::Ready {
            recovery: None,
            route: wire::Route::Headphones,
        };
        let recipient = directory
            .roster
            .stable_account(&directory.local_grant(b.id()).unwrap().account)
            .unwrap();
        old.voice_command(json!({"op":"voice","action":"dial","generation":0,"target":format!("@{}",hex::encode(recipient))}))?;
        assert!(matches!(
            drive(&mut old, &mut remote, read(&mut ac, controls)).await,
            Audio::Open { .. }
        ));
        write(&mut ac, ready).await;
        while view(&remote)["voice_call"]["phase"] == "idle" {
            step(&mut remote).await;
        }
        remote.voice_command(json!({"op":"voice","action":"accept","generation":1}))?;
        assert!(matches!(
            drive(&mut old, &mut remote, read(&mut bc, controls)).await,
            Audio::Open { .. }
        ));
        write(&mut bc, ready).await;
        assert!(matches!(
            drive(&mut old, &mut remote, read(&mut ac, controls)).await,
            Audio::Bind { .. }
        ));
        let Audio::Bind { stream, .. } =
            drive(&mut old, &mut remote, read(&mut bc, controls)).await
        else {
            panic!()
        };
        let mic = unmute(&mut old, &mut remote, &mut ac).await?;
        assert_eq!(
            audio(&mut old, &mut remote, &mut am, &mut bm, mic, 7).await,
            stream
        );
        while view(&new)["voice_rooms"][0]["movable"].is_null() {
            tokio::select! {
                () = step(&mut old) => {}
                () = step(&mut new) => {}
            }
        }
        let snapshot = view(&new);
        assert_eq!(snapshot["voice_call"]["phase"], "idle");
        let root = &snapshot["voice_rooms"][0]["root"];
        let target = &snapshot["voice_rooms"][0]["movable"];
        let request = |target: &Value| json!({"op":"voice","action":"move_here","generation":0,"root":root,"target":target});
        assert!(
            new.voice_command(request(&json!(hex::encode([0; 32]))))
                .is_err()
        );
        new.voice_command(request(target))?;
        assert_eq!(view(&new)["voice_call"]["phase"], "connecting");
        let change = || -> Result<_> {
            let (_, change) = paused::founder::change(&alice, &directory.roster, false);
            let proof = serde_json::to_vec(&json!({"Change": change}))?;
            let next = directory.merge(&hex::encode(proof)).map_err(invalid)?;
            assert!(!next.roster.requires_update());
            assert_ne!(directory.roster.tip(), next.roster.tip());
            Ok(Arc::new(next))
        };
        if matches!(outcome, Transfer::Refuse) {
            old.directory = change()?;
            old.check_voice();
            while view(&new)["voice_call"]["phase"] == "connecting" {
                tokio::select! {
                    () = step(&mut old) => {}
                    () = step(&mut new) => {}
                }
            }
            assert_eq!(view(&new)["voice_call"]["ended"], "Refused");
            assert_eq!(view(&old)["voice_call"]["phase"], "talking");
            assert_eq!(
                audio(&mut old, &mut remote, &mut am, &mut bm, mic, 8).await,
                stream
            );
            return Ok(());
        }
        while view(&old)["voice_call"]["phase"] != "idle" {
            step(&mut old).await;
        }
        // Park the successor until both the local close and the remote
        // flush are observed. No acceptance can cross this barrier.
        assert!(drive(&mut old, &mut remote, read(&mut ac, controls)).await == Audio::Close);
        assert!(
            drive(&mut old, &mut remote, read(&mut bc, controls)).await == Audio::Flush(stream)
        );
        assert_eq!(
            view(&old)["voice_call"]["moved_to"],
            hex::encode(c.id().as_bytes())
        );
        assert_eq!(view(&remote)["voice_call"]["root"], *root);
        assert_eq!(view(&old)["voice_call"]["rejoin"], *root);
        assert_eq!(view(&old)["voice_rooms"][0]["root"], *root);
        assert_eq!(
            view(&old)["voice_rooms"][0]["target"],
            format!("@{}", hex::encode(recipient))
        );
        assert_eq!(view(&remote)["voice_call"]["dialing"], false);
        assert!(view(&remote)["voice_call"]["rejoin"].is_null());
        // The old microphone may have one last in-flight encode.
        write(
            &mut am,
            Audio::Encoded {
                request: mic,
                packet: wire::Packet::new(8, &[0x78; 80]).unwrap(),
            },
        )
        .await;
        step(&mut old).await;
        match outcome {
            Transfer::Refuse => unreachable!(),
            Transfer::Changed => {
                new.directory = change()?;
                new.check_voice();
                assert_eq!(view(&new)["voice_call"]["ended"], "AuthorityLost");
                while !view(&new)["voice_rooms"][0]["movable"].is_null() {
                    step(&mut new).await;
                }
                assert_eq!(view(&new)["voice_call"]["phase"], "idle");
                assert_eq!(view(&old)["voice_call"]["rejoin"], *root);
                return Ok(());
            }
            Transfer::Cancel => {
                new.voice_command(json!({"op":"voice","action":"leave","generation":1}))?;
                while !view(&new)["voice_rooms"][0]["movable"].is_null() {
                    step(&mut new).await;
                }
                assert_eq!(view(&new)["voice_call"]["phase"], "idle");
                old.voice_command(
                    json!({"op":"voice","action":"join","generation":2,"root":root}),
                )?;
                assert!(matches!(
                    drive(&mut old, &mut remote, read_generation(&mut ac, controls, 3)).await,
                    Audio::Open { .. }
                ));
                assert_eq!(view(&old)["voice_call"]["phase"], "listening");
                assert_eq!(view(&old)["voice_call"]["root"], *root);
                assert!(view(&old)["voice_call"]["rejoin"].is_null());
                return Ok(());
            }
            Transfer::Expire => {
                remote.calls.expire_direct();
                remote.voice_event(Trigger::Deadline);
                assert!(
                    drive(&mut old, &mut remote, read(&mut bc, controls)).await == Audio::Close
                );
                assert_eq!(view(&remote)["voice_call"]["ended"], "Expired");
                while view(&old)["voice_call"]["rejoin"].is_string() {
                    tokio::select! {
                        () = step(&mut old) => {}
                        () = step(&mut remote) => {}
                    }
                }
                assert!(
                    old.voice_command(
                        json!({"op":"voice","action":"join","generation":2,"root":root})
                    )
                    .is_err()
                );
                return Ok(());
            }
            Transfer::Accept => {}
        }
        assert!(matches!(
            drive(&mut new, &mut remote, read(&mut cc, controls)).await,
            Audio::Open { .. }
        ));
        write(&mut cc, ready).await;
        assert!(matches!(
            drive(&mut new, &mut remote, read(&mut cc, controls)).await,
            Audio::Bind { .. }
        ));
        let Audio::Bind { stream: fresh, .. } =
            drive(&mut new, &mut remote, read(&mut bc, controls)).await
        else {
            panic!()
        };
        assert!(fresh > stream);
        assert_eq!(view(&new)["voice_call"]["phase"], "listening");
        // The signed pair arrives ahead of the successor's announcement.
        // It closes the rejoin window without granting discovery.
        while view(&old)["voice_call"]["rejoin"].is_string() {
            step(&mut old).await;
        }
        assert!(view(&old)["voice_rooms"][0]["movable"].is_null());
        while view(&old)["voice_rooms"][0]["movable"].is_null() {
            tokio::select! {
                () = step(&mut old) => {}
                () = step(&mut new) => {}
            }
        }
        assert_ne!(view(&old)["voice_rooms"][0]["movable"], *target);
        let fresh_mic = unmute(&mut new, &mut remote, &mut cc).await?;
        assert_eq!(
            audio(&mut new, &mut remote, &mut cm, &mut bm, fresh_mic, 9).await,
            fresh
        );
        new.voice_command(json!({"op":"voice","action":"leave","generation":1}))?;
        assert!(drive(&mut new, &mut remote, read(&mut bc, controls)).await == Audio::Close);
        Ok(())
    }

    #[tokio::test]
    async fn live_driver_requires_consent_then_routes_audio_until_mute_and_leave() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let (a, b, directory, _) = paused::profiles(tmp.path()).await?;
        let mut left = paused::session(&alice, directory.clone())?;
        let mut right = paused::session(&bob, directory.clone())?;
        let (mut ac, mut am) = attach(&mut left)?;
        let (mut bc, mut bm) = attach(&mut right)?;
        let (tx, mut rx) = mpsc::channel(32);
        let (mut sending, mut receiving) = tokio::try_join!(
            paused::connect(&mut left, &a, &b, tx.clone()),
            paused::connect(&mut right, &b, &a, tx)
        )?;
        while !matches!(left.links[&b.id()].voice, Lane::Live(_))
            || !matches!(right.links[&a.id()].voice, Lane::Live(_))
        {
            advance(&mut left, &mut right, &mut sending, &mut receiving, &mut rx).await?;
        }
        let recipient = directory
            .roster
            .stable_account(&directory.local_grant(b.id()).unwrap().account)
            .unwrap();
        let dial = json!({"op":"voice","action":"dial","generation":0,"target":format!("@{}",hex::encode(recipient))});
        assert_eq!(
            left.command(&serde_json::to_vec(&dial)?, &mut sending).1,
            None
        );
        let controls = wire::Lane::ToRunner;
        assert!(matches!(
            drive(&mut left, &mut right, read(&mut ac, controls)).await,
            Audio::Open { .. }
        ));
        while view(&right)["voice_call"]["phase"] == "idle" {
            step(&mut right).await;
        }
        assert_eq!(view(&right)["voice_call"]["phase"], "ringing");
        let outgoing = view(&left);
        assert_eq!(outgoing["voice_call"]["dialing"], true);
        assert!(outgoing["voice_call"]["route"].is_null());
        assert_eq!(
            outgoing["voice_rooms"][0]["members"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(outgoing["voice_rooms"][0]["target"], dial["target"]);
        assert_eq!(outgoing["voice_rooms"][0]["limit"], 2);
        assert_eq!(
            view(&right)["voice_rooms"][0]["target"],
            format!(
                "@{}",
                hex::encode(directory.active_account(a.id()).unwrap())
            )
        );
        assert_eq!(view(&right)["voice_call"]["dialing"], false);
        assert_eq!(
            bc.try_read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let command = |action| json!({"op":"voice","action":action,"generation":1});
        let ready = |route| Audio::Ready {
            recovery: None,
            route,
        };
        write(&mut ac, ready(wire::Route::MonoEchoControlled)).await;
        while view(&left)["voice_call"]["output"] != true {
            step(&mut left).await;
        }
        let dialing = view(&left)["voice_call"].clone();
        assert_eq!(dialing["dialing"], true);
        assert!(
            left.voice_command(json!({"op":"voice","action":"unmute","generation":1,
            "interval":dialing["interval"]}))
                .is_err()
        );
        assert!(
            right
                .voice_command(json!({"op":"voice","action":"accept","generation":0}))
                .is_err()
        );
        right.voice_command(command("accept"))?;
        assert!(matches!(
            drive(&mut left, &mut right, read(&mut bc, controls)).await,
            Audio::Open { .. }
        ));
        write(&mut bc, ready(wire::Route::Headphones)).await;
        let Audio::Bind { account, .. } =
            drive(&mut left, &mut right, read(&mut ac, controls)).await
        else {
            panic!()
        };
        assert_eq!(account, recipient);
        let Audio::Bind { stream, .. } =
            drive(&mut left, &mut right, read(&mut bc, controls)).await
        else {
            panic!()
        };
        assert_eq!(view(&right)["voice_call"]["phase"], "listening");
        assert_eq!(view(&left)["voice_call"]["dialing"], false);
        assert_eq!(view(&left)["voice_call"]["route"], "mono_aec");
        let before = view(&right)["voice_call"].clone();
        assert_eq!(before["route"], "headphones");
        let stale =
            json!({"op":"voice","action":"unmute","generation":1,"interval":before["interval"]});
        assert!(right.voice_command(command("unmute")).is_err());
        let request = unmute(&mut left, &mut right, &mut ac).await?;
        assert_eq!(
            audio(&mut left, &mut right, &mut am, &mut bm, request, 7).await,
            stream
        );
        left.voice_command(command("mute"))?;
        assert!(
            drive(&mut left, &mut right, read(&mut ac, controls)).await
                == Audio::Gate {
                    request,
                    open: false
                }
        );
        write(
            &mut am,
            Audio::Encoded {
                request,
                packet: wire::Packet::new(8, &[0x78; 80]).unwrap(),
            },
        )
        .await;
        let current = unmute(&mut left, &mut right, &mut ac).await?;
        assert_ne!(current, request);
        // The new packet is a progress witness on both media sockets.
        assert_eq!(
            audio(&mut left, &mut right, &mut am, &mut bm, current, 9).await,
            stream
        );
        write(&mut bc, Audio::OutputLost(std::num::NonZeroU64::MIN)).await;
        let Audio::Revalidate(token) = drive(&mut left, &mut right, read(&mut bc, controls)).await
        else {
            panic!("expected output recovery")
        };
        let suspended = view(&right)["voice_call"].clone();
        assert_eq!(suspended["phase"], "suspended");
        assert_eq!(suspended["output"], false);
        assert!(suspended["route"].is_null() && suspended["interval"].is_null());
        write(
            &mut bc,
            Audio::Ready {
                recovery: Some(token),
                route: wire::Route::Headphones,
            },
        )
        .await;
        assert!(matches!(
            drive(&mut left, &mut right, read(&mut bc, controls)).await,
            Audio::Deafen(false)
        ));
        let resumed = view(&right)["voice_call"].clone();
        assert_eq!(resumed["phase"], "listening");
        assert_eq!(resumed["route"], "headphones");
        assert_ne!(resumed["interval"], before["interval"]);
        assert_eq!(resumed["generation"], before["generation"]);
        assert_eq!(
            right.voice_command(stale).unwrap_err(),
            "That audio output has changed."
        );
        assert!(matches!(
            drive(&mut left, &mut right, read(&mut bc, controls)).await,
            Audio::Bind { .. }
        ));
        unmute(&mut right, &mut left, &mut bc).await?;
        left.voice_command(command("leave"))?;
        assert!(drive(&mut left, &mut right, read(&mut bc, controls)).await == Audio::Close);
        assert_eq!(view(&right)["voice_call"]["phase"], "idle");
        Ok(())
    }

    #[tokio::test]
    async fn pending_launch_does_not_block_chat_and_pause_retires_only_voice() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        let (a, b, directory, pause) = paused::profiles(tmp.path()).await?;
        let mut left = paused::session(&alice, directory.clone())?;
        let mut right = paused::session(&bob, directory.clone())?;
        // A full device link can support direct voice without General.
        left.general = None;
        let (tx, mut rx) = mpsc::channel(32);
        let (mut sending, mut receiving) = tokio::try_join!(
            paused::connect(&mut left, &a, &b, tx.clone()),
            paused::connect(&mut right, &b, &a, tx)
        )?;
        let _a = attach(&mut left)?;
        right.check_voice();
        assert!(matches!(left.links[&b.id()].voice, Lane::Opening(_)));
        assert!(matches!(right.links[&a.id()].voice, Lane::Waiting(_)));
        left.apply(serde_json::json!({
            "op":"submit","chat":SAFE_CHAT,"id":"before","text":"before"
        }))?;
        loop {
            let event = rx.recv().await.ok_or("chat stopped during startup")?;
            if event.source.endpoint == a.id() {
                let received = matches!(event.action, Action::Receive(..));
                let changed = right.sync(event, &mut receiving)?;
                if received {
                    assert!(changed);
                    break;
                }
            } else {
                left.sync(event, &mut sending)?;
            }
        }
        let _b = attach(&mut right)?;
        while !matches!(left.links[&b.id()].voice, Lane::Live(_))
            || !matches!(right.links[&a.id()].voice, Lane::Live(_))
        {
            tokio::select! {
                _ = next_link(&mut left.links, None) => assert!(matches!(left.links[&b.id()].voice, Lane::Live(_))),
                _ = next_link(&mut right.links, None) => assert!(matches!(right.links[&a.id()].voice, Lane::Live(_))),
                Some(event) = rx.recv() => {
                    if event.source.endpoint == a.id() {
                        right.sync(event, &mut receiving)?;
                    } else {
                        left.sync(event, &mut sending)?;
                    }
                }
            }
        }
        right.directory = pause;
        right.check_voice();
        assert!(right.snapshot(None, None)?.get("voice_runner").is_none());
        assert!(matches!(right.links[&a.id()].voice, Lane::Closed));
        let Lane::Live(channel) = &mut left.links.get_mut(&b.id()).unwrap().voice else {
            unreachable!()
        };
        assert!(channel.channel.next().await.is_none());
        left.check_voice();
        assert!(matches!(left.links[&b.id()].voice, Lane::Closed));
        assert!(left.links[&b.id()].connection.close_reason().is_none());
        right.directory = directory;
        right.check_voice();
        assert!(matches!(right.links[&a.id()].voice, Lane::Closed));
        assert_eq!(right.snapshot(None, None)?["voice_runner"], "unavailable");
        Ok(())
    }
}
