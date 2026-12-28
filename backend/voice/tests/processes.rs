//! Three whole nodes in three processes talk to each other. Everything between
//! the microphone and the speaker is real except those two: the microphone
//! is a tone, and the speaker looks for the tones of the others.
#![cfg(feature = "opus")]
#[path = "../../test_common.rs"]
#[allow(dead_code)]
mod test_common;

use std::ffi::c_void;
use std::io::{BufRead, BufReader, Lines, Write};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::ptr::from_mut;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use lalia_node::SystemClock;
use lalia_node::sync::Node;
use lalia_node::sync::profile::{Member, Opening, Reach, Writer};
use lalia_node::voice::{self, Mic, Sound, View};
use lalia_proto::ids::NetworkId;
use lalia_proto::roster::{AudienceKind, Role};
use lalia_screen::NoScreen;
use test_common::*;
use tokio::sync::watch;

/// The engine of the app comes with this crate.
use lalia_voice::line::{End, Line};

const ROLE: &str = "LALIA_TEST_VOICE";
const DIRECTORY: &str = "LALIA_TEST_VOICE_DIRECTORY";
const SERVICE: u8 = 250;
const BLOCK: usize = 480;
/// Far enough apart for a window of 40 ms.
const TONES: [f32; 3] = [450., 700., 1000.];
/// The power from which on a tone is heard.
const LIMIT: f32 = 1e-3;

/// `LaliaDeviceState` in `device.h`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct State {
    generation: u64,
    loss: u64,
    recovery: u64,
    request: u64,
    live: bool,
    capture: bool,
    sending: bool,
}

const DUPLEX: u8 = 2;
const MIC_FAILED: u8 = 3;
const MIC_READY: u8 = 4;
const SPEAKER_LOST: u8 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Devices {
    Normal,
    Frozen,
    Absent,
    Restored,
    InputLost,
}

unsafe extern "C" {
    fn lalia_device_create(lines: *const [Line; 2]) -> *mut c_void;
    fn lalia_device_destroy(device: *mut c_void);
    fn lalia_device_clock(device: *mut c_void, micros: extern "C" fn() -> i64);
    fn lalia_device_pump(device: *mut c_void, state: *mut State) -> bool;
    fn lalia_device_event(device: *mut c_void, state: *const State, event: u8) -> bool;
    fn lalia_device_tick(
        device: *mut c_void,
        state: *const State,
        media: *const [[f32; 2]; BLOCK],
        output: *mut [[f32; 2]; BLOCK],
    ) -> bool;
    fn lalia_device_capture(
        device: *mut c_void,
        state: *const State,
        samples: *const [f32; BLOCK],
        sure: f32,
        first_us: i64,
    ) -> bool;
}

/// Which tones the speaker plays now, and what it noticed so far.
#[derive(Clone, Copy, Default, Debug)]
struct Heard {
    tones: [bool; TONES.len()],
    /// In how many windows somebody could have heard themselves, and in how
    /// many they did.
    judged: usize,
    own: usize,
    /// How often each tone went away.
    holes: [usize; TONES.len()],
}

/// How late the sound and the network ran at most, in ms. A busy machine
/// makes holes that no code of ours can avoid.
static SOUND_LATE: AtomicU64 = AtomicU64::new(0);
static NETWORK_LATE: AtomicU64 = AtomicU64::new(0);

fn late(most: &AtomicU64, due: Instant) {
    let late = Instant::now().saturating_duration_since(due).as_millis();
    most.fetch_max(u64::try_from(late).unwrap(), Ordering::Relaxed);
}

fn power(samples: &[f32], hz: f32) -> f32 {
    let step = std::f32::consts::TAU * hz / 48_000.;
    let (mut re, mut im) = (0., 0.);
    for (n, sample) in (0u16..).zip(samples) {
        let n = f32::from(n);
        // Without fading in and out, one tone would show up in the other.
        let fade = 1. - (std::f32::consts::TAU * n / samples.len() as f32).cos();
        re += fade * sample * (step * n).cos();
        im += fade * sample * (step * n).sin();
    }
    let n = samples.len() as f32;
    4. * (re * re + im * im) / (n * n)
}

/// Whether every tone but `own` stands through the whole window: from its
/// first 20 ms to its middle and last ones, each keeps its strength and turns
/// no more than the jitter buffer bends it, evenly. Where one starts, stops or
/// has a hole, it spreads into the bands of the others and looks like them.
fn stands(window: &[f32], own: usize) -> bool {
    // All tones have whole periods in 20 ms, so none disturbs another here.
    let part = |hz: f32, from: usize| {
        let step = std::f32::consts::TAU * hz / 48_000.;
        let (mut re, mut im) = (0., 0.);
        for (n, sample) in (0u16..).zip(window).skip(from).take(2 * BLOCK) {
            re += sample * (step * f32::from(n)).cos();
            im += sample * (step * f32::from(n)).sin();
        }
        [re / BLOCK as f32, im / BLOCK as f32]
    };
    (0..TONES.len()).filter(|tone| *tone != own).all(|tone| {
        let [first, middle, last] = [0, BLOCK, 2 * BLOCK].map(|from| part(TONES[tone], from));
        let long = |[re, im]: [f32; 2]| re.hypot(im);
        // A tenth of it, or so little that no edge of it reaches the limit:
        // the bent tones disturb each other by up to 0.02.
        let little = 0.03;
        let near = (0.1 * long(middle)).max(little);
        // The buffer plays up to 0.5% faster or slower; this is a bit more.
        let turn = std::f32::consts::TAU * TONES[tone] * 0.01 * 0.006;
        let apart = |a: [f32; 2], b: [f32; 2]| long([a[0] - b[0], a[1] - b[1]]);
        let bent = apart(first, middle).max(apart(middle, last));
        // Even: the middle lies between the other two on the same circle.
        let mean = [(first[0] + last[0]) / 2., (first[1] + last[1]) / 2.];
        [first, last]
            .iter()
            .all(|one| (long(*one) - long(middle)).abs() <= near)
            && apart(mean, middle) <= near
            && bent <= (turn * long(middle)).max(little)
    })
}

// One real system clock per process, with the origin of the node's clock.
static ORIGIN: OnceLock<(Instant, i64)> = OnceLock::new();

extern "C" fn micros() -> i64 {
    let (start, base) = ORIGIN.get().unwrap();
    base + i64::try_from(start.elapsed().as_micros()).unwrap()
}

/// `Worker::run` of the app with a clock in place of PulseAudio. It ends
/// when the node drops the lines.
fn play(
    lines: [End; 2],
    own: usize,
    heard: &watch::Sender<Heard>,
    devices: watch::Receiver<Devices>,
) {
    let mut held = None;
    let state = &mut State::default();
    let lines = lines.map(Line::from);
    // SAFETY: both lines live until after `destroy`, every pointer is
    // to a local of the right layout, and one thread makes all the calls.
    unsafe {
        let device = lalia_device_create(&lines);
        assert!(!device.is_null());
        lalia_device_clock(device, micros);
        let start = Instant::now();
        let (mut ticks, mut asked, mut phase) = (0u32, 0, 0f32);
        let mut window = Vec::new();
        while lalia_device_pump(device, state) {
            let now = &*state;
            let ports = *devices.borrow();
            if ports == Devices::Frozen {
                held.get_or_insert(now.request);
            }
            if let Some(request) = held {
                assert!(now.capture && now.request == request);
                if ports == Devices::InputLost {
                    assert!(lalia_device_event(device, now, MIC_FAILED));
                    held = None;
                    continue;
                }
            }
            if ports == Devices::Absent && now.live {
                assert!(lalia_device_event(device, now, SPEAKER_LOST));
                continue;
            }
            if ports != Devices::Absent
                && now.generation != 0
                && !now.live
                && (now.loss == 0 || now.recovery != 0)
            {
                assert!(lalia_device_event(device, now, DUPLEX));
                continue;
            }
            if now.request != asked && now.request != 0 {
                asked = now.request;
                assert!(lalia_device_event(device, now, MIC_READY));
                continue;
            }
            if now.capture {
                // The third person is away during these changes. Use their
                // frequency to distinguish new sound from buffered packets.
                let marker = ports == Devices::Frozen || (ports == Devices::Restored && now.live);
                let tone = if marker { TONES[2] } else { TONES[own] };
                let mut voice = [0.; BLOCK];
                for sample in &mut voice {
                    *sample = 0.3 * phase.sin();
                    phase = (phase + std::f32::consts::TAU * tone / 48_000.)
                        .rem_euclid(std::f32::consts::TAU);
                }
                assert!(lalia_device_capture(
                    device,
                    now,
                    &voice,
                    1.,
                    micros() - 10_000
                ));
            }
            let mut output = [[0.; 2]; BLOCK];
            let film = [[0.; 2]; BLOCK];
            if now.live && ports != Devices::Frozen {
                assert!(lalia_device_tick(device, now, &film, from_mut(&mut output)));
            }
            window.extend(output.iter().map(|[l, r]| l + r));
            if window.len() == 4 * BLOCK {
                let mut tones = TONES.map(|hz| power(&window, hz) > LIMIT);
                let judged = stands(&window, own);
                tones[own] &= judged;
                heard.send_if_modified(|heard| {
                    heard.judged += usize::from(judged);
                    heard.own += usize::from(tones[own]);
                    let before = std::mem::replace(&mut heard.tones, tones);
                    for i in 0..TONES.len() {
                        heard.holes[i] += usize::from(before[i] && !tones[i]);
                    }
                    before != tones
                });
                window.clear();
            }
            ticks += 1;
            let due = start + Duration::from_millis(10) * ticks;
            late(&SOUND_LATE, due);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        lalia_device_destroy(device);
        for line in lines {
            line.drop();
        }
    }
    heard.send_modify(|heard| heard.tones = [false; TONES.len()]);
}

async fn until<T: Clone + std::fmt::Debug>(
    what: &str,
    watch: &mut watch::Receiver<T>,
    right: impl Fn(&T) -> bool,
) {
    let found = tokio::time::timeout(Duration::from_secs(60), watch.wait_for(|v| right(v)));
    let ok = found.await.is_ok_and(|found| found.is_ok());
    assert!(ok, "never {what}: {:?}", watch.borrow().clone());
}

async fn open(dir: &Path, seed: u8, ports: Vec<u16>) -> Arc<Node> {
    let network = NetworkId::from_bytes([7; 32]);
    let roster = TestRosterBuilder::new(network, SERVICE)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        .member(3, Role::Member, true)
        .device(3, 3, true)
        .audience(seed_aud(1), AudienceKind::Channel, &[1, 2, 3])
        .sign();
    let member = Member {
        network,
        service: seed_dev(SERVICE),
        signing: seed_sk(seed),
        encryption: seed_enc(seed),
    };
    let mut peers = ports;
    let mine = peers.remove(usize::from(seed) - 1);
    let peers = peers.into_iter();
    let peers = peers.map(|port| SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let reach = Reach::Local {
        port: Some(mine),
        peers: peers.collect(),
    };
    let writer = Writer::acquire(&dir.join(format!("{seed}.sqlite3"))).unwrap();
    let (clock, screen) = (Arc::new(SystemClock), Arc::new(NoScreen));
    let open = member.open(
        writer,
        reach,
        Some(roster.into()),
        clock,
        screen,
        Opening::Peer,
    );
    open.await.unwrap()
}

/// Not a test of its own: the processes that the other test starts. Each
/// line on its standard input is one thing to do or to wait for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn person() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let role: Vec<&str> = role.split(' ').collect();
    let seed: u8 = role[0].parse().unwrap();
    let ports = role[1..].iter().map(|port| port.parse().unwrap());
    let dir = std::env::var_os(DIRECTORY).unwrap();
    let node = open(Path::new(&dir), seed, ports.collect()).await;
    let mut view = node.voice().view();
    let (_, mut heard) = watch::channel(Heard::default());
    let mut worker = None;
    let (change, devices) = watch::channel(Devices::Normal);
    let me = usize::from(seed) - 1;
    // What this person was last asked to wait for. What they hear at some
    // moment can be a hole.
    let mut should = [false; TONES.len()];
    let on = |v: &Arc<View>| v.mine.as_ref().is_some_and(|m| matches!(m.mic, Mic::On(_)));
    let people = |v: &Arc<View>| v.places.values().map(Vec::len).sum::<usize>();
    tokio::spawn(async {
        loop {
            let due = Instant::now() + Duration::from_millis(10);
            tokio::time::sleep_until(due.into()).await;
            late(&NETWORK_LATE, due);
        }
    });
    println!("\nok");
    let mut hold = voice::Hold {
        join: 0,
        binding: 1,
        source: voice::Source::Key,
        press: 0,
    };
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        let send = |command| node.voice().send(command);
        let (what, which) = line.split_once(' ').unwrap_or((&line, "0"));
        let which: usize = which.parse().unwrap();
        match what {
            "join" => {
                send(voice::Command::Way(voice::Way::Hold));
                send(voice::Command::Join(voice::Place {
                    audience: seed_aud(1),
                    film: None,
                }));
                until("in", &mut view, |v| v.mine.is_some()).await;
                let number = view.borrow().mine.as_ref().unwrap().number;
                let lines = node.voice().take_lines(number).unwrap();
                let (tx, rx) = watch::channel(Heard::default());
                heard = rx;
                ORIGIN.get_or_init(|| (Instant::now(), node.voice().micros()));
                let ports = devices.clone();
                worker = Some(std::thread::spawn(move || play(lines, me, &tx, ports)));
                let runs =
                    |v: &Arc<View>| v.mine.as_ref().is_some_and(|m| m.sound == Sound::Running);
                until("running", &mut view, runs).await;
            }
            "leave" => {
                send(voice::Command::Leave);
                until("out", &mut view, |v| v.mine.is_none()).await;
                worker.take().unwrap().join().unwrap();
                should = [false; TONES.len()];
            }
            "talk" => {
                change.send_replace(Devices::Normal);
                hold.join = view.borrow().mine.as_ref().unwrap().number;
                if !on(&view.borrow()) {
                    hold.press += 1;
                }
                send(voice::Command::Talk(hold, 0));
                until("on", &mut view, on).await;
            }
            "quiet" => {
                send(voice::Command::Hush(hold));
                until("off", &mut view, |v| !on(v)).await;
            }
            "freeze" => change.send(Devices::Frozen).unwrap(),
            "remove" => change.send(Devices::Absent).unwrap(),
            "restore" => change.send(Devices::Restored).unwrap(),
            "lose-input" => {
                change.send(Devices::InputLost).unwrap();
                until("input lost", &mut view, |v| {
                    v.mine.as_ref().is_some_and(|m| {
                        m.mic == Mic::Off && m.unheard == Some(voice::Unheard::Failed)
                    })
                })
                .await;
            }
            "with" => until("with them", &mut view, |v| people(v) == which).await,
            "hear" => {
                until("heard", &mut heard, |h| h.tones[which - 1]).await;
                should[which - 1] = true;
            }
            "silence" => {
                until("silent", &mut heard, |h| !h.tones[which - 1]).await;
                should[which - 1] = false;
            }
            // Two seconds of what they should hear, without a change.
            "same" => {
                let before = *heard.borrow_and_update();
                let change = heard.changed();
                let change = tokio::time::timeout(Duration::from_secs(2), change).await;
                let now = *heard.borrow();
                // From the join on, not only now.
                assert_eq!(now.own, 0, "somebody hears themselves: {now:?}");
                if change.is_ok() || before.tones != should {
                    let after = *heard.borrow();
                    until("back", &mut heard, |h| h.tones == should).await;
                    println!("\n{before:?} became {after:?}, should be {should:?}");
                    continue;
                }
                // Of the 50 windows of a quiet machine.
                let judged = now.judged - before.judged;
                assert!(judged >= 25, "only {judged} windows were judged: {now:?}");
            }
            "late" => {
                let most = |late: &AtomicU64| late.swap(0, Ordering::Relaxed);
                let (sound, network) = (most(&SOUND_LATE), most(&NETWORK_LATE));
                println!("\nsound {sound} ms, network {network} ms late");
                continue;
            }
            "end" => {
                node.shutdown().await.unwrap();
                if let Some(worker) = worker.take() {
                    worker.join().unwrap();
                }
            }
            other => panic!("{other}"),
        }
        println!("\nok");
    }
}

struct Person {
    child: Child,
    tell: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Drop for Person {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

impl Person {
    fn start(dir: &Path, seed: u8, ports: [u16; 3]) -> Self {
        let [a, b, c] = ports;
        let role = format!("{seed} {a} {b} {c}");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["person", "--exact", "--nocapture"])
            .env(ROLE, role)
            .env(DIRECTORY, dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut person = Self {
            tell: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
        };
        person.done("start");
        person
    }

    fn done(&mut self, what: &str) {
        let answer = self.answer(what);
        assert_eq!(answer, "ok", "{what}");
    }

    /// The harness prints lines of its own into the same pipe.
    fn answer(&mut self, what: &str) -> String {
        let ours = |line: &String| line == "ok" || line.contains("became") || line.contains("late");
        let mut lines = self.lines.by_ref().map(Result::unwrap);
        let answer = lines.find(ours);
        answer.unwrap_or_else(|| panic!("the process ended at {what}"))
    }

    fn ask(&mut self, what: &str) -> String {
        writeln!(self.tell, "{what}").unwrap();
        self.answer(what)
    }

    fn does(&mut self, what: &str) -> Duration {
        let start = Instant::now();
        writeln!(self.tell, "{what}").unwrap();
        self.done(what);
        start.elapsed()
    }
}

/// Everybody hears exactly the tones that they should, for two seconds. While
/// the machine itself ran late, a hole proves nothing, and it is listened to
/// again. That it always runs late is a failure of its own.
fn same(people: &mut [&mut Person]) {
    /// Everybody has at least this much sound waiting.
    const LATE_MS: u32 = 20;
    for _ in 0..10 {
        for person in people.iter_mut() {
            person.ask("late");
        }
        let answers: Vec<_> = people.iter_mut().map(|p| p.ask("same")).collect();
        let late: Vec<_> = people.iter_mut().map(|p| p.ask("late")).collect();
        if answers.iter().all(|answer| answer == "ok") {
            return;
        }
        let times = late.iter().flat_map(|line| line.split(' '));
        let most = times.filter_map(|word| word.parse::<u32>().ok()).max();
        assert!(most.unwrap() >= LATE_MS, "{answers:#?} {late:#?}");
        eprintln!("not judged: {answers:?} {late:?}");
    }
    panic!("NOT CHECKED: this machine ran late ten times");
}

/// Holes and jumps of the others are never taken for one's own voice, and a
/// weak voice of one's own is found beside others that stand.
#[test]
fn an_edge_is_no_voice_of_ones_own() {
    let mut seed = 7u32;
    let mut draw = |below: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) % below
    };
    let (mut edges, mut jumps) = (0, 0);
    for run in 0..3000 {
        let own = run % TONES.len();
        let mut window = [0f32; 4 * BLOCK];
        let mut whole = true;
        for hz in TONES.into_iter().filter(|hz| *hz != TONES[own]) {
            let strength = [0., 0.4, 0.75][draw(3) as usize];
            let mut phase = draw(628) as f32 / 100.;
            let (from, to) = (draw(1920) as usize, draw(1920) as usize);
            // Nothing, a hole, a jump, a start or an end.
            let kind = draw(5);
            whole &= kind == 0;
            let jump = draw(314) as f32 / 100.;
            jumps += usize::from(kind == 2);
            // As fast or slow as the jitter buffer plays.
            let speed = 1. + (draw(101) as f32 - 50.) / 10_000.;
            for (n, sample) in window.iter_mut().enumerate() {
                if kind == 2 && n == from {
                    phase += jump;
                }
                let gone = match kind {
                    1 => (from..to).contains(&n),
                    3 => n < from,
                    4 => n >= from,
                    _ => false,
                };
                phase += speed * std::f32::consts::TAU * hz / 48_000.;
                *sample += if gone { 0. } else { strength * phase.sin() };
            }
        }
        let steady = stands(&window, own);
        let heard = power(&window, TONES[own]) > LIMIT;
        edges += usize::from(heard);
        assert!(!(heard && steady), "run {run}: an edge counts as a voice");
        assert!(steady || !whole, "run {run}: steady tones are not judged");
        if steady {
            for (n, sample) in (0u16..).zip(&mut window) {
                let turn = std::f32::consts::TAU * TONES[own] / 48_000. * f32::from(n);
                *sample += 0.04 * turn.sin();
            }
            assert!(stands(&window, own) && power(&window, TONES[own]) > LIMIT);
        }
    }
    assert!(edges > 20 && jumps > 20, "{edges} edges, {jumps} jumps");
}

#[test]
fn processes_hear_each_other() {
    let dir = tempfile::tempdir().unwrap();
    // All are held at once, so they differ.
    let sockets = [0; 3].map(|_| UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
    let ports = (sockets.each_ref()).map(|s| s.local_addr().unwrap().port());
    drop(sockets);
    let start = |seed| Person::start(dir.path(), seed, ports);
    let (mut a, mut b, mut c) = (start(1), start(2), start(3));

    a.does("join");
    a.does("with 0");
    b.does("join");
    a.does("with 1");
    b.does("with 1");
    // Who has not joined sees both and is told nothing else.
    c.does("with 2");
    same(&mut [&mut a, &mut b]);

    a.does("talk");
    eprintln!("first sound after {:?}", b.does("hear 1"));
    same(&mut [&mut a, &mut b]);
    // Both at once.
    b.does("talk");
    a.does("hear 2");
    same(&mut [&mut a, &mut b]);

    // A third comes into the middle, hears both, and both hear them.
    c.does("join");
    for person in [&mut a, &mut b, &mut c] {
        person.does("with 2");
    }
    c.does("hear 1");
    c.does("hear 2");
    c.does("talk");
    a.does("hear 3");
    b.does("hear 3");
    same(&mut [&mut a, &mut b, &mut c]);
    c.does("leave");
    a.does("silence 3");
    b.does("silence 3");

    a.does("quiet");
    b.does("silence 1");
    same(&mut [&mut a, &mut b]);

    // Who leaves is not heard, and hears nobody. A new join starts silent.
    b.does("leave");
    a.does("with 0");
    a.does("silence 2");
    b.does("join");
    a.does("with 1");
    b.does("with 1");
    same(&mut [&mut a, &mut b]);
    a.does("talk");
    b.does("hear 1");
    same(&mut [&mut a, &mut b]);

    // Each distinct tone must reach the other process on this same press,
    // even with no speaker ticks and during output revalidation.
    for (change, next, old) in [("freeze", 3, 1), ("remove", 1, 3), ("restore", 3, 1)] {
        a.does(change);
        b.does(&format!("hear {next}"));
        b.does(&format!("silence {old}"));
    }
    a.does("lose-input");
    b.does("silence 3");
    a.does("quiet");
    same(&mut [&mut a, &mut b]);
    a.does("talk");
    b.does("hear 1");

    // A process that dies in the middle of a word, and comes back.
    drop(a);
    b.does("with 0");
    b.does("silence 1");
    same(&mut [&mut b]);
    let mut a = start(1);
    a.does("join");
    a.does("with 1");
    a.does("talk");
    b.does("hear 1");
    same(&mut [&mut a, &mut b]);
    for person in [&mut a, &mut b, &mut c] {
        person.does("end");
    }
}
