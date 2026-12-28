use super::*;
use crate::codec::{Decoder, Input};
use crate::line::{End, pair};
use crate::wire::Reader;
use hegel::{TestCase, generators as gs};

/// Two streams play in an ear of their own and count their samples, so the test
/// sees which one is missing, doubled or out of order. With all apps there can
/// be many more. Those are silent here, and come and go as they like.
#[hegel::test(test_cases = 128)]
fn every_sample_of_each_stream_comes_once_and_in_order(tc: TestCase) {
    let mut sum = Sum::default();
    let mut said = [0u16; 2];
    let mut heard = [Vec::new(), Vec::new()];
    // When each one begins and ends.
    let mut life = vec![(0, 30), (tc.draw(gs::integers::<usize>().max_value(8)), 30)];
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(10)) {
        let from = tc.draw(gs::integers::<usize>().max_value(20));
        life.push((from, from + tc.draw(gs::integers::<usize>().max_value(20))));
    }
    // Whose sound the runner brings first.
    let turn = tc.draw(gs::integers::<usize>().max_value(life.len() - 1));
    // PipeWire can take up to 2048 at once.
    let add = tc.draw(gs::integers::<usize>().min_value(1).max_value(2048));
    let steps = tc.draw(gs::integers::<usize>().min_value(9).max_value(30));
    // The time that each has played, as one speaker takes it.
    let mut now = vec![0; life.len()];
    for step in 0..steps {
        for n in 0..life.len() {
            let ear = (n + turn) % life.len();
            let (from, to) = life[ear];
            if step < from || step > to {
                continue;
            }
            if step == to {
                sum.rest(u32::try_from(ear).unwrap());
                continue;
            }
            // Each may be up to 5 ms late.
            let lag = if step == 0 { 0 } else { add.min(BLOCK / 2) };
            let lag = tc.draw(gs::integers::<usize>().max_value(lag));
            let owed = now[ear] + add - lag;
            now[ear] = lag;
            let sound: Vec<_> = (0..owed)
                .map(|_| {
                    if ear > 1 {
                        return [0.; 2];
                    }
                    said[ear] += 1;
                    let mut pair = [0.; 2];
                    pair[ear] = f32::from(said[ear]) / 65_536.;
                    pair
                })
                .collect();
            sum.hear(u32::try_from(ear).unwrap(), &sound);
            while let Some(sound) = sum.next() {
                for pair in *sound {
                    for (heard, v) in heard.iter_mut().zip(pair) {
                        heard.push(v);
                    }
                }
            }
        }
    }
    for ear in 0..life.len() {
        sum.rest(u32::try_from(ear).unwrap());
    }
    let mut last = None;
    while let Some(sound) = sum.next() {
        for pair in *sound {
            for (heard, v) in heard.iter_mut().zip(pair) {
                heard.push(v);
            }
        }
        last = Some(sound);
    }
    assert!(last.unwrap().iter().all(|pair| *pair == [0.; 2]));
    assert!(sum.streams.is_empty());
    for (said, heard) in said.into_iter().zip(heard) {
        let sound = heard.iter().skip_while(|v| **v == 0.);
        let sound: Vec<_> = sound.map(|v| v * 65_536.).collect();
        let (sound, rest) = sound.split_at(usize::from(said));
        let all: Vec<_> = (1..=said).map(f32::from).collect();
        assert_eq!(sound, all);
        assert!(rest.iter().all(|v| *v == 0.));
    }
}

struct Owned(Line);

struct Shared {
    recording: Box<Recording>,
    _line: Owned,
    core: Option<End>,
    reader: Reader,
    /// In samples.
    now: u64,
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: Shared drops the recording before this field.
        unsafe { self.0.drop() };
    }
}

impl Shared {
    fn new() -> Self {
        let [core, runner] = pair();
        let line = Line::from(runner);
        Self {
            recording: lalia_recording_create(Some(&line), 7).unwrap(),
            _line: Owned(line),
            core: Some(core),
            reader: Reader::new(Lane::Shared),
            now: 48_000,
        }
    }

    fn play(&mut self, blocks: usize, level: f32) -> bool {
        (0..blocks).all(|_| {
            let sound: [Pair; BLOCK] = std::array::from_fn(|i| {
                let at = std::f32::consts::TAU * i as f32 / 96.;
                [level * at.sin(), level * (2. * at).sin()]
            });
            self.now += 480;
            lalia_recording_hear(
                Some(&mut self.recording),
                1,
                sound.as_ptr(),
                BLOCK,
                self.now * 1000 / 48,
            )
        })
    }

    fn read(&mut self) -> Vec<Message> {
        let mut all = Vec::new();
        loop {
            match self.reader.read(self.core.as_ref().unwrap()) {
                Ok(frame) => {
                    assert_eq!(frame.generation.get(), 7);
                    all.push(frame.message);
                }
                Err(e) => {
                    assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
                    return all;
                }
            }
        }
    }

    fn numbers(&mut self) -> Vec<u32> {
        self.read()
            .iter()
            .map(|message| {
                let Message::Shared(packet) = message else {
                    panic!("not a packet");
                };
                packet.sequence()
            })
            .collect()
    }
}

#[test]
fn a_long_uptime_does_not_use_up_the_recording_clock() {
    let mut high = Shared::new();
    high.now += (u64::from(u32::MAX) + 1) * 960;
    let mut low = Shared::new();
    for line in [&mut high, &mut low] {
        assert!(line.play(12, 0.3));
    }
    let first = high.numbers();
    assert!(!first.is_empty());
    assert_eq!(first, low.numbers());
    for line in [&mut high, &mut low] {
        line.now += 48_000 * 10;
        assert!(line.play(6, 0.3));
    }
    let resumed = high.numbers();
    assert_eq!(resumed, low.numbers());
    assert!((498..=506).contains(&(resumed[0] - first.last().unwrap())));
}

#[test]
fn silence_is_not_sent_and_the_numbers_go_on_with_the_clock() {
    let mut line = Shared::new();
    assert!(line.play(6, 0.));
    assert!(line.numbers().is_empty());
    // Only this much of it leaves before the first sound is there.
    let mut first = Vec::new();
    for _ in 0..5 {
        assert!(line.play(2, 0.3));
        first.extend(line.numbers());
    }
    assert!(first.windows(2).all(|n| n[1] == n[0] + 1), "{first:?}");
    let before = *first.last().unwrap();
    assert!(line.play(3, 0.));
    line.numbers();
    assert!(line.play(12, 0.));
    line.numbers();
    assert!(line.play(100, 0.));
    assert!(line.numbers().is_empty());
    assert!(line.play(4, 0.3));
    let again = line.numbers()[0];
    assert!((55..=62).contains(&(again - before)), "{before} {again}");

    // A pause without any sound at all, then the app goes on.
    assert!(lalia_recording_rest(
        Some(&mut line.recording),
        1,
        line.now * 1000 / 48
    ));
    let end = *line.numbers().last().unwrap();
    line.now += 480 * 1000;
    assert!(line.play(4, 0.3));
    let again = line.numbers()[0];
    assert!((498..=506).contains(&(again - end)), "{end} {again}");
}

#[test]
fn the_core_hears_both_channels_and_that_the_app_plays() {
    let mut line = Shared::new();
    assert!(lalia_recording_plays(Some(&mut line.recording), true));
    assert!(line.read() == [Message::Plays(true)]);
    let mut decoder = Decoder::stereo().unwrap();
    let mut out = [[0.; 2]; FRAME];
    for _ in 0..20 {
        assert!(line.play(2, 0.3));
        for message in line.read() {
            let Message::Shared(packet) = message else {
                panic!("not a packet");
            };
            decoder
                .decode(Input::Packet(packet.opus()), &mut out)
                .unwrap();
        }
    }
    let loud = |ear: usize, step: usize| {
        let (mut re, mut im) = (0., 0.);
        for (i, pair) in out.iter().enumerate() {
            let (sin, cos) = (std::f32::consts::TAU * (i * step) as f32 / 96.).sin_cos();
            re += pair[ear] * sin / 480.;
            im += pair[ear] * cos / 480.;
        }
        re.hypot(im)
    };
    for (ear, own) in [(0, 1), (1, 2)] {
        assert!((loud(ear, own) - 0.3).abs() < 0.03, "{}", loud(ear, own));
        assert!(loud(ear, 3 - own) < 0.02);
    }
}

#[test]
fn the_last_change_gets_through_when_the_line_has_room_again() {
    let mut line = Shared::new();
    // The app goes quiet with a full line. There is no next packet to
    // carry the change, only a wake when the core reads.
    let mut filled = 0;
    loop {
        match (&line.recording.line).write(&[0; 4096]) {
            Ok(n) if n > 0 => filled += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            _ => panic!("could not fill the recording line"),
        }
    }
    assert!(lalia_recording_plays(Some(&mut line.recording), false));
    let mut core = line.core.as_ref().unwrap();
    std::io::Read::read_exact(&mut core, &mut vec![0; filled]).unwrap();
    assert!(line.read().is_empty());
    assert!(lalia_recording_pump(Some(&mut line.recording)));
    assert!(line.read() == [Message::Plays(false)]);
    assert!(lalia_recording_pump(Some(&mut line.recording)));
    assert!(line.read().is_empty());
}

#[test]
fn a_core_that_is_slow_loses_old_sound_and_one_that_is_gone_ends_it() {
    let mut line = Shared::new();
    let start = line.now;
    assert!(line.play(4000, 0.3));
    let mut all = line.numbers();
    assert!(line.play(2, 0.3));
    all.extend(line.numbers());
    assert!(all.len() < 1900, "{}", all.len());
    // The newest is there: 40 ms wait for the next packet.
    let clock = u32::try_from((line.now - start) / 960).unwrap();
    assert!(clock - all.last().unwrap() <= 2);
    line.core = None;
    assert!(!line.play(4, 0.3));
}
