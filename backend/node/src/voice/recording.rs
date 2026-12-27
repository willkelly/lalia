//! Our side of the recording of the app that I share. The other side runs in
//! the app, in a thread of its own (`backend/voice/shared.rs`). It ends when
//! this is dropped. Nothing here waits.
use std::collections::VecDeque;
use std::io;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lalia_proto::live::{AppSound, Event, ShareSound, slept_between};
use lalia_screen::{PickedPcm, PickedSound, SoundGate};
use lalia_voice::line::{End, pair};
use lalia_voice::wire::{Lane, Message, Packet, Reader};

use super::near::Near;
use super::worker::now;

/// The driver keeps a gate through the last send. The click side keeps
/// the same gate even after take, so Off needn't wait for a busy line.
#[derive(Clone, Default)]
pub(super) struct Recordings(Arc<Mutex<Offers>>);

#[derive(Default)]
struct Offers {
    current: Option<Offered>,
    /// In click order. An On still in the queue when Off was clicked
    /// must never open a new gate in the gap before the driver sees Off.
    stops: VecDeque<Option<String>>,
}

struct Offered {
    number: u64,
    line: Option<End>,
    picked: Option<Picked>,
}

struct Picked {
    key: String,
    gate: SoundGate,
    slept: Duration,
    pcm: Option<PickedPcm>,
}

impl Recordings {
    pub fn open(
        &self,
        sound: &ShareSound,
        picker: Option<&PickedSound>,
        slept: Duration,
    ) -> Option<Recording> {
        let mut offer = self.0.lock().unwrap();
        let picked = if let Some(picker) = picker {
            let key = sound.app.program.clone();
            let stops = |k: &Option<String>| k.as_ref().is_none_or(|k| k == &key);
            if offer.stops.iter().any(stops) {
                return None;
            }
            let (gate, pcm) = picker.enable(&key)?;
            Some(Picked {
                key,
                gate,
                slept,
                pcm: Some(pcm),
            })
        } else {
            None
        };
        let [end, far] = pair();
        let number = sound.number;
        let recording = Recording {
            number,
            plays: false,
            line: end.into(),
            reader: Reader::new(Lane::Shared),
            gate: picked.as_ref().map(|p| p.gate.clone()),
        };
        offer.current = Some(Offered {
            number,
            line: Some(far),
            picked,
        });
        Some(recording)
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().current = None;
    }

    pub fn stop(&self, key: Option<&str>) {
        let mut offer = self.0.lock().unwrap();
        offer.stops.push_back(key.map(str::to_owned));
        if let Some(picked) = offer.current.as_ref().and_then(|o| o.picked.as_ref())
            && key.is_none_or(|key| key == picked.key)
        {
            picked.gate.stop();
        }
    }

    pub fn stopped(&self) {
        self.0.lock().unwrap().stops.pop_front();
    }

    pub fn take(&self, number: u64) -> Option<End> {
        let mut offer = self.0.lock().unwrap();
        offer
            .current
            .as_mut()
            .filter(|o| o.number == number && o.picked.is_none())?
            .line
            .take()
    }

    pub fn take_picked(
        &self,
        number: u64,
        slept: impl FnOnce() -> Duration,
    ) -> Option<(End, PickedPcm)> {
        let mut offer = self.0.lock().unwrap();
        let offered = offer.current.as_mut().filter(|o| o.number == number)?;
        let picked = offered.picked.as_mut()?;
        if slept_between(picked.slept, slept()) {
            picked.gate.stop();
        }
        if !picked.gate.valid() {
            return None;
        }
        Some((offered.line.take()?, picked.pcm.take()?))
    }

    pub fn refuse(&self, number: u64) {
        let mut offer = self.0.lock().unwrap();
        // Dropping an untaken live reader fails that enable.
        offer
            .current
            .take_if(|o| o.number == number && o.line.is_some());
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "one at a time, and it is read at once"
)]
pub(super) enum Said {
    Sound(Packet),
    /// `plays` has changed.
    Plays,
}

pub(super) struct Recording {
    /// Of the choice.
    pub number: u64,
    /// The app has a stream now.
    pub plays: bool,
    line: Near,
    reader: Reader,
    gate: Option<SoundGate>,
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some(gate) = &self.gate {
            gate.stop();
        }
    }
}

impl Recording {
    /// A stopped line can still yield packets. Serialize the actual
    /// handoff to viewers with revocation, even after reading a packet.
    pub fn pass_on(&self, number: u64, stream: u64, packet: &Packet, send: impl FnOnce(Vec<u8>)) {
        let raw = AppSound {
            number,
            stream,
            sound: self.number,
            sequence: packet.sequence(),
            opus: packet.opus(),
        }
        .encode();
        if let Some(gate) = &self.gate {
            gate.send(|| send(raw));
        } else {
            send(raw);
        }
    }

    pub fn ended(&self) -> Option<Event> {
        let gate = self.gate.as_ref()?;
        if gate.valid() {
            return None;
        }
        Some(if gate.failed() {
            Event::ShareSoundFailed(self.number)
        } else {
            Event::ShareSound(None)
        })
    }

    /// Until there may be something for `next`.
    pub async fn ready(&self) {
        self.line.ready(false).await;
    }

    /// None if it would wait. After an error the recording is gone.
    pub fn next(&mut self) -> io::Result<Option<Said>> {
        let Some(frame) = now(self.reader.read(self.line.end()))? else {
            return Ok(None);
        };
        if Some(frame.generation) != NonZeroU64::new(self.number) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Message::Shared(packet) = frame.message {
            return Ok(Some(Said::Sound(packet)));
        }
        let Message::Plays(plays) = frame.message else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        self.plays = plays;
        Ok(Some(Said::Plays))
    }
}
