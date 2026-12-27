//! A real voice driver and recording line, with an invented desktop.
#[path = "../../../test_common.rs"]
mod common;

use std::io::Write;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use common::{TestRosterBuilder, seed_aud, seed_dev, seed_member};
use lalia_proto::ids::NetworkId;
use lalia_proto::live::ShareSound;
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::trust;
use lalia_screen::{Captured, Decoded, Demand, PickedSource, Picture};
use lalia_voice::wire;

use super::*;

struct Desktop(mpsc::UnboundedSender<(PickedSource, mpsc::Sender<Captured>)>);

impl Screen for Desktop {
    fn share(&self, _: watch::Receiver<Demand>, _: mpsc::Sender<Captured>) {
        unreachable!()
    }

    fn share_with_sound(
        &self,
        _: watch::Receiver<Demand>,
        out: mpsc::Sender<Captured>,
    ) -> Option<PickedSound> {
        let (source, picker) = PickedSource::simulated();
        source.replace(Some("Safari")); // Before subscription.
        out.try_send(Captured::Opened {
            width: 640,
            height: 480,
        })
        .unwrap();
        self.0.send((source, out)).unwrap();
        Some(picker)
    }

    fn show(&self, _: mpsc::Receiver<Picture>, _: Arc<Feed>, _: mpsc::Sender<Decoded>) {
        unreachable!()
    }
}

#[derive(Default)]
struct Time(AtomicU64);

impl LinkClock for Time {
    fn now(&self) -> u64 {
        0
    }
    fn until(&self, _: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::pending())
    }
    fn jitter(&self) -> u8 {
        0
    }
    fn slept(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::Relaxed))
    }
}

fn share(view: &View) -> Option<&MyShare> {
    view.mine.as_ref()?.share.as_ref()
}

async fn see(view: &mut watch::Receiver<Arc<View>>, what: impl Fn(&MyShare) -> bool) -> MyShare {
    let frame = view
        .wait_for(|v| share(v).is_some_and(&what))
        .await
        .unwrap();
    share(&frame).unwrap().clone()
}

#[tokio::test]
async fn picked_choices_follow_the_selection_and_fail_only_their_own_number() {
    let network = NetworkId::from_bytes([7; 32]);
    let chat = seed_aud(1);
    let local = seed_dev(1);
    let roster = TestRosterBuilder::new(network, 250)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .audience(chat, AudienceKind::Channel, &[1])
        .sign();
    let mut trust = Trust::new(network, seed_dev(250), local);
    trust::step_mut(&mut trust, trust::Event::Roster(roster)).unwrap();
    let (_roster, trust) = watch::channel(Arc::new(trust));
    let (tx, mut desktop) = mpsc::unbounded_channel();
    let time = Arc::new(Time::default());
    let setup = Setup {
        local,
        clock: Arc::new(crate::SystemClock),
        deadlines: time.clone(),
        trust,
        choices: VoiceChoices::default(),
        screen: Arc::new(Desktop(tx)),
        first: 10,
    };
    let (tasks, voice) = NodeTasks::launch(move |tasks| async move {
        let voice = Voice::start(&tasks, setup);
        Ok((tasks, voice))
    })
    .await
    .unwrap();
    let mut view = voice.view();
    voice.send(Command::Join(chat.into()));
    voice.send(Command::Share);
    let (source, _pictures) = desktop.recv().await.unwrap();
    let first = see(&mut view, |s| s.picked.is_some()).await.picked.unwrap();
    assert_eq!(first.name, "Safari");
    let choose = |app: &App, on: bool| {
        voice.send(Command::ShareSound(
            on.then(|| app.clone()),
            Some(app.program.clone()),
        ));
    };
    let on = |s: &MyShare| s.sound.is_some();
    let off = |s: &MyShare| s.sound.is_none();
    choose(&first, true);
    let a = see(&mut view, on).await;
    assert_eq!(a.picked.as_ref(), Some(&first));
    let number = a.sound.unwrap().number;
    assert!(voice.take_recording(number).is_none());
    assert!(voice.take_picked_recording(number + 1).is_none());
    let old = voice.take_picked_recording(number).unwrap();
    assert!(voice.take_picked_recording(number).is_none());
    voice.refuse_recording(number);
    assert!(source.wanted().is_some());

    source.replace(Some("Mail"));
    source.replace(Some("Safari"));
    assert_eq!(old.1.read(&mut [[0.; 2]]), None);
    let changed = |s: &MyShare| {
        s.picked
            .as_ref()
            .is_some_and(|p| p.name == first.name && p != &first)
    };
    let b = see(&mut view, changed).await;
    assert!(off(&b));
    let latest = b.picked.unwrap();
    choose(&latest, true);
    let next = see(&mut view, on).await.sound.unwrap();
    assert!(next.number > number);
    let id = source.wanted().unwrap();
    drop(old);
    choose(&first, false);
    choose(&first, true);
    let forged = App {
        name: "Mail".into(),
        ..latest.clone()
    };
    choose(&forged, true);
    voice.send(Command::ShareSound(Some(latest.clone()), None));
    voice.send(Command::ShareSound(None, None));
    // A later click establishes that the driver has handled all of those.
    voice.send(Command::Volume(seed_member(1), 75));
    let seen = view
        .wait_for(|v| v.volumes.contains_key(&seed_member(1)))
        .await
        .unwrap();
    assert_eq!(seen.notice, None);
    assert_eq!(share(&seen).unwrap().sound.as_ref(), Some(&next));
    assert_eq!(source.wanted(), Some(id));
    drop(seen);

    // Native failure can precede take. A retry gets the same offer.
    source.fail(id);
    assert_eq!(see(&mut view, off).await.picked.as_ref(), Some(&latest));
    assert_eq!(view.borrow().notice, Some((1, Notice::ShareSoundFailed)));
    assert!(voice.take_picked_recording(next.number).is_none());
    choose(&latest, true);
    let retry = see(&mut view, on).await.sound.unwrap().number;
    let (line, pcm) = voice.take_picked_recording(retry).unwrap();
    drop(line);
    see(&mut view, off).await;
    assert_eq!(view.borrow().notice, Some((2, Notice::ShareSoundFailed)));
    assert_eq!(pcm.read(&mut [[0.; 2]]), None);

    choose(&latest, true);
    let live = see(&mut view, on).await.sound.unwrap().number;
    let active = voice.take_picked_recording(live).unwrap();
    choose(&latest, false);
    assert_eq!(active.1.read(&mut [[0.; 2]]), None);
    assert_eq!(see(&mut view, off).await.picked.as_ref(), Some(&latest));
    choose(&latest, true);
    let last = see(&mut view, on).await.sound.unwrap().number;
    assert!(last > live);
    drop(active);
    time.0.store(2, Ordering::Relaxed);
    assert!(voice.take_picked_recording(last).is_none());
    assert_eq!(source.wanted(), None);
    voice.send(Command::Leave);
    view.wait_for(|v| v.mine.is_none()).await.unwrap();
    assert_eq!(view.borrow().notice, Some((2, Notice::ShareSoundFailed)));
    voice.close();
    tasks.shutdown().await;
}

#[test]
fn off_cancels_an_on_still_in_the_click_queue() {
    let (source, picker) = PickedSource::simulated();
    source.replace(Some("Safari"));
    let sound = ShareSound {
        number: 42,
        app: picked_app(&picker).unwrap(),
    };
    let offers = Recordings::default();
    let open = || offers.open(&sound, Some(&picker), Duration::ZERO);
    offers.stop(Some("previous"));
    offers.stop(Some(&sound.app.program));
    assert!(open().is_none());
    offers.stopped();
    assert!(open().is_none());
    assert_eq!(source.wanted(), None);
    offers.stopped();
    offers.stop(Some("previous"));
    let recording = open().unwrap();
    assert!(source.wanted().is_some());
    offers.stop(None);
    assert_eq!(source.wanted(), None);
    assert!(matches!(recording.ended(), Some(Event::ShareSound(None))));
    assert!(offers.take_picked(42, || Duration::ZERO).is_none());
}

#[test]
fn a_packet_waiting_in_the_line_cannot_cross_a_repick() {
    let (source, picker) = PickedSource::simulated();
    source.replace(Some("Safari"));
    let sound = ShareSound {
        number: 42,
        app: picked_app(&picker).unwrap(),
    };
    let offers = Recordings::default();
    let mut recording = offers.open(&sound, Some(&picker), Duration::ZERO).unwrap();
    let (line, _pcm) = offers.take_picked(42, || Duration::ZERO).unwrap();
    let frame = wire::Frame {
        generation: 42u64.try_into().unwrap(),
        message: wire::Message::Shared(wire::Packet::shared(7, &[1; lalia_voice::SHARED]).unwrap()),
    };
    for _ in 0..2 {
        (&line).write_all(frame.encode().unwrap().as_ref()).unwrap();
    }
    let mut sent = Vec::new();
    for repick in [false, true] {
        if repick {
            source.replace(Some("Safari"));
            line.end();
        }
        let Some(recording::Said::Sound(packet)) = recording.next().unwrap() else {
            panic!("the packet must remain readable after stop");
        };
        recording.pass_on(10, 11, &packet, |raw| sent.push(raw));
        assert_eq!(sent.len(), 1);
        let received = AppSound::decode(&sent[0]).unwrap();
        let binding = (received.number, received.stream, received.sound);
        assert_eq!(binding, (10, 11, 42));
    }
}
