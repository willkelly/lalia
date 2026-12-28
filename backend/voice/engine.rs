//! Single-owner C boundary. The worker serializes controls, packet input
//! and 10 ms ticks. Only controls allocate or release state. All pointers
//! are caller-owned borrows except the opaque Box returned by create.
use crate::{
    BLOCK,
    codec::{Encoder, Error},
    jitter::Playout,
    mix::{Limiter, Mixer, Source, Stereo, Talker},
    rate::Rate,
};
use std::collections::BTreeMap;

mod device;

type Id = [u8; 32];

struct Stream {
    account: Id,
    playout: Playout,
    talker: Talker,
    /// When their last sound was played.
    voiced: Option<u64>,
}

type Pair = [f32; 2];

/// The sound of an app that somebody shares. It goes the way of a film.
struct App {
    playout: Playout<Pair>,
    gain: f32,
    wanted: f32,
}

impl App {
    fn new() -> Result<Self, Error> {
        Ok(Self {
            playout: Playout::stereo()?,
            gain: 1.,
            wanted: 1.,
        })
    }

    fn add(&mut self, at: u64, media: &mut Stereo) -> Result<(), Error> {
        let mut block = [[0.; 2]; BLOCK];
        self.playout.render(at, &mut block)?;
        let step = (self.wanted - self.gain) / BLOCK as f32;
        for (out, pair) in media.iter_mut().zip(block) {
            self.gain += step;
            out[0] += pair[0] * self.gain;
            out[1] += pair[1] * self.gain;
        }
        self.gain = self.wanted;
        Ok(())
    }
}

struct Voice {
    generation: u64,
    mixer: Mixer,
    streams: BTreeMap<u64, Stream>,
    /// I watch one at most.
    app: Option<(u64, App)>,
    last_stream: u64,
    request: u64,
    mic: Mic,
    next: Option<u64>,
    earliest: u64,
    failed: bool,
    /// The microphone hears the speaker, and echo control works on it.
    echoes: bool,
    /// What the microphone hears now is me.
    speaks: bool,
}

enum Mic {
    Idle,
    Prepared,
    Open(Encoder),
    // Hold the retired codec until the next control operation. Never
    // free codec memory or reuse prediction state on an audio tick.
    Closed { _retired: Encoder },
}

impl Voice {
    fn reset_playback(&mut self) {
        self.streams.clear();
        self.app = None;
        let positional = self.mixer.positional;
        self.mixer = Mixer::default();
        self.mixer.positional = positional;
        if let Some(next) = self.next.take() {
            self.earliest = next;
        }
        self.failed = false;
    }

    fn capture(
        &mut self,
        at: u64,
        request: u64,
        input: Option<&[f32; BLOCK]>,
        packet: &mut Packet,
    ) -> bool {
        if self.encode(at, request, input, packet) {
            return true;
        }
        // Retire the encoder now. The control path will free it.
        self.mic = match std::mem::replace(&mut self.mic, Mic::Idle) {
            Mic::Open(encoder) => Mic::Closed { _retired: encoder },
            closed @ Mic::Closed { .. } => closed,
            Mic::Idle | Mic::Prepared => Mic::Idle,
        };
        false
    }

    fn encode(
        &mut self,
        at: u64,
        request: u64,
        input: Option<&[f32; BLOCK]>,
        packet: &mut Packet,
    ) -> bool {
        let Mic::Open(encoder) = &mut self.mic else {
            return input.is_none() && request == 0;
        };
        // A freshly uncorked device can take several render periods to
        // produce its first block. Never bridge a gap once capture starts.
        if request == 0 && input.is_none() && !encoder.started() {
            return true;
        }
        let Some(samples) = input.filter(|_| request == self.request) else {
            return false;
        };
        let Ok(encoded) = encoder.capture(at, samples) else {
            return false;
        };
        if let Some(bytes) = encoded {
            // Sequence by the first block, including across mute.
            let Ok(seq) = u32::try_from((at - 480) / 960) else {
                return false;
            };
            if seq == u32::MAX {
                return false;
            }
            packet.sequence = seq;
            packet.size = u32::try_from(bytes.len()).unwrap();
            packet.data[..bytes.len()].copy_from_slice(bytes);
        }
        true
    }

    /// Advance only the speaker clock. A failure stays latched until the
    /// control path resets playback.
    fn playout(&mut self, at: u64, media: &Stereo) -> Option<Stereo> {
        if self.failed {
            return None;
        }
        self.failed = true;
        if at < self.earliest || self.next.is_some_and(|expected| expected != at) {
            return None;
        }
        let next = at.checked_add(480)?;
        self.next = Some(next);
        let mut media = *media;
        if let Some((_, app)) = &mut self.app {
            app.add(at, &mut media).ok()?;
        }
        let mut block = [0.; BLOCK];
        for stream in self.streams.values_mut() {
            let source = stream.playout.render(at, &mut block).ok()?;
            if source == Source::Real {
                stream.voiced = Some(next);
            }
            self.mixer.remote(&mut stream.talker, source, &block);
        }
        self.failed = false;
        Some(media)
    }
}

#[repr(C)]
struct Packet {
    sequence: u32,
    size: u32,
    data: [u8; 80],
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_latency() -> usize {
    Limiter::LATENCY
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_create(generation: u64) -> Box<Voice> {
    Box::new(Voice {
        generation,
        mixer: Mixer::default(),
        streams: BTreeMap::new(),
        app: None,
        last_stream: 0,
        request: 0,
        mic: Mic::Idle,
        next: None,
        earliest: 0,
        failed: false,
        echoes: false,
        speaks: true,
    })
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_destroy(_voice: Option<Box<Voice>>) {}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_route(voice: Option<&mut Voice>, generation: u64) -> bool {
    let Some(voice) = voice else { return false };
    if generation != voice.generation {
        return false;
    }
    voice.reset_playback();
    voice.mic = Mic::Idle;
    true
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_bind(
    voice: Option<&mut Voice>,
    generation: u64,
    id: u64,
    account: Option<&Id>,
) -> bool {
    let (Some(voice), Some(account)) = (voice, account) else {
        return false;
    };
    if generation != voice.generation
        || voice.failed
        || id <= voice.last_stream
        || voice.streams.len() >= crate::wire::MAX_STREAMS
        || voice.streams.values().any(|s| s.account == *account)
    {
        return false;
    }
    let Ok(playout) = Playout::new() else {
        return false;
    };
    voice.streams.insert(
        id,
        Stream {
            account: *account,
            playout,
            talker: Talker::default(),
            voiced: None,
        },
    );
    voice.last_stream = id;
    true
}

/// Instead of the one before.
fn bind_app(voice: &mut Voice, id: u64) -> bool {
    let app = App::new().ok().filter(|_| id > voice.last_stream);
    let bound = app.is_some();
    if let Some(app) = app {
        voice.app = Some((id, app));
        voice.last_stream = id;
    }
    bound
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_flush(voice: Option<&mut Voice>, generation: u64, id: u64) -> bool {
    let Some(voice) = voice else { return false };
    if generation == voice.generation && voice.app.take_if(|(of, _)| *of == id).is_some() {
        return true;
    }
    if generation != voice.generation || voice.streams.remove(&id).is_none() {
        return false;
    }
    voice
        .mixer
        .rebuild(voice.streams.values().map(|s| &s.talker));
    true
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_receive(
    voice: Option<&mut Voice>,
    generation: u64,
    id: u64,
    arrival: u64,
    packet: Option<&Packet>,
) -> bool {
    let (Some(voice), Some(packet)) = (voice, packet) else {
        return false;
    };
    if generation != voice.generation || voice.failed {
        return false;
    }
    let Some(stream) = voice.streams.get_mut(&id) else {
        return false;
    };
    let Ok(size) = usize::try_from(packet.size) else {
        return false;
    };
    let Some(bytes) = packet.data.get(..size) else {
        return false;
    };
    stream
        .playout
        .push(packet.sequence, arrival, bytes)
        .unwrap_or(false)
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_prepare(
    voice: Option<&mut Voice>,
    generation: u64,
    request: u64,
) -> bool {
    let Some(voice) = voice else { return false };
    if generation != voice.generation
        || voice.failed
        || request <= voice.request
        || matches!(voice.mic, Mic::Open(_))
    {
        return false;
    }
    voice.request = request;
    voice.mic = Mic::Prepared;
    true
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_gate(
    voice: Option<&mut Voice>,
    generation: u64,
    request: u64,
    open: bool,
) -> bool {
    let Some(voice) = voice else { return false };
    if generation != voice.generation || request != voice.request || request == 0 {
        return false;
    }
    if open && (!matches!(voice.mic, Mic::Prepared) || voice.failed) {
        return false;
    }
    // Closing a still-pending request also burns its serial. A delayed
    // grant cannot resurrect that encoder or its first half frame.
    voice.mic = Mic::Idle;
    if open {
        let Ok(encoder) = Encoder::new() else {
            return false;
        };
        voice.mic = Mic::Open(encoder);
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_rate(
    voice: Option<&mut Voice>,
    generation: u64,
    request: u64,
    kbps: u32,
    loss: u32,
) -> bool {
    let Some(voice) = voice else { return false };
    if generation != voice.generation || request != voice.request || voice.failed {
        return false;
    }
    let Mic::Open(encoder) = &mut voice.mic else {
        return false;
    };
    let rate = match kbps {
        16 => Rate::Low,
        24 => Rate::Medium,
        32 => Rate::High,
        _ => {
            voice.mic = Mic::Idle;
            return false;
        }
    };
    if encoder.configure(rate, loss).is_err() {
        voice.mic = Mic::Idle;
        return false;
    }
    true
}

#[repr(u8)]
enum Tick {
    Failed,
    Rendered,
    CaptureClosed,
}

#[unsafe(no_mangle)]
extern "C" fn lalia_voice_tick(
    voice: Option<&mut Voice>,
    generation: u64,
    at: u64,
    media: Option<&Stereo>,
    request: u64,
    capture: Option<&[f32; BLOCK]>,
    mut output: Option<&mut Stereo>,
    mut packet: Option<&mut Packet>,
) -> Tick {
    if let Some(output) = output.as_deref_mut() {
        output.fill([0.; 2]);
    }
    if let Some(packet) = packet.as_deref_mut() {
        *packet = Packet {
            sequence: 0,
            size: 0,
            data: [0; 80],
        };
    }
    let Some(voice) = voice else {
        return Tick::Failed;
    };
    if generation != voice.generation || voice.failed {
        return Tick::Failed;
    }
    let (Some(media), Some(output), Some(packet)) = (media, output, packet) else {
        voice.failed = true;
        return Tick::Failed;
    };
    let Some(media) = voice.playout(at, media) else {
        return Tick::Failed;
    };
    if voice.capture(at, request, capture, packet) {
        let mine = capture.filter(|_| voice.speaks);
        voice.mixer.render(&media, mine, voice.echoes, output);
        Tick::Rendered
    } else {
        voice.mixer.render(&media, None, voice.echoes, output);
        Tick::CaptureClosed
    }
}
