//! What live sessions say in notes (`crate::note`). A reader skips fields,
//! places and questions that it does not know.
use minicbor::{Decode, Encode};

use crate::chat::MessageRef;
use crate::ids::{AudienceId, BlobHash, DeviceId};
use crate::link::FrameError;
use crate::note;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Mute,
    Leave,
    Unknown(u8),
}

impl What {
    fn code(self) -> u8 {
        match self {
            Self::Mute => 1,
            Self::Leave => 2,
            Self::Unknown(code) => code,
        }
    }
}

impl<C> Encode<C> for What {
    fn encode<W: minicbor::encode::Write>(
        &self,
        out: &mut minicbor::Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        out.u8(self.code())?.ok()
    }
}

impl<'b, C> Decode<'b, C> for What {
    fn decode(
        input: &mut minicbor::Decoder<'b>,
        _: &mut C,
    ) -> Result<Self, minicbor::decode::Error> {
        Ok(match input.u8()? {
            1 => Self::Mute,
            2 => Self::Leave,
            code => Self::Unknown(code),
        })
    }
}

/// A question about the join with this number. It cannot hit a later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Ask {
    #[n(0)]
    pub number: u64,
    #[n(1)]
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Offer {
    #[n(0)]
    pub stream: u64,
    #[n(1)]
    pub width: u32,
    #[n(2)]
    pub height: u32,
    /// Those who get pictures. Everybody in the place sees who watches.
    #[n(3)]
    pub viewers: Vec<DeviceId>,
    /// The number of the sound that comes with the pictures. Each choice of
    /// an app has another one.
    #[n(4)]
    pub sound: Option<u64>,
}

/// One join of one device. Whoever adds a field takes the next free number and
/// writes it down here, also while it is only on a branch:
///
/// - 0 to 2 and 4 to 6: below
/// - 3: never again, it was `deafened`
/// - 7: `film`, where `audience` stays empty
/// - 8: H.265
/// - 9: reserved (unknown in the compatibility trial)
/// - 10 to 12: call forwarder
/// - 13 to 15: forwarded voice
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Here {
    /// Names this join in packets and questions. Compare it for equality,
    /// except between devices of one person, where the higher one is later.
    #[n(0)]
    pub number: u64,
    /// None: in a kind of place that this version does not know, or in the
    /// room of a film. Versions without films then take it for the first.
    #[n(1)]
    pub audience: Option<AudienceId>,
    #[n(2)]
    pub mic: bool,
    #[n(4)]
    pub offer: Option<Offer>,
    #[n(5)]
    pub watching: Option<(DeviceId, u64)>,
    /// Nobody hears this device until its person does something about it.
    /// `mic` alone does not tell that from a key that is not pressed.
    #[n(6)]
    pub muted: bool,
    #[n(7)]
    pub film: Option<Box<Showing>>,
    #[n(10)]
    pub forward: Option<bool>,
    /// Only on the intended receiver's Links.
    #[n(11)]
    pub via: Option<Box<super::forward::Via>>,
    #[n(12)]
    pub over: Option<Box<super::forward::Epoch>>,
    #[n(13)]
    pub voices: Option<bool>,
    #[n(14)]
    pub speaking: Option<Box<super::forward::Speaking>>,
    #[n(15)]
    pub ready: Option<Box<super::forward::Epoch>>,
}

impl Here {
    pub fn place(&self) -> Option<Place> {
        match (self.audience, &self.film) {
            (Some(audience), None) => Some(audience.into()),
            (None, Some(film)) => Some(film.place()),
            (None, None) | (Some(_), Some(_)) => None,
        }
    }
}

/// One file of a message, or one in a shared folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FilmId {
    /// Or the entry that shares the folder.
    pub message: MessageRef,
    pub part: u32,
    /// The content of the file in the folder. Its path is not told: everybody
    /// looks into the list that they have (`doc/design/folders.md` 6.1).
    pub file: Option<BlobHash>,
}

/// Where people meet: the voice of a chat, or the room of a film in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub audience: AudienceId,
    pub film: Option<FilmId>,
}

impl From<AudienceId> for Place {
    fn from(audience: AudienceId) -> Self {
        Self {
            audience,
            film: None,
        }
    }
}

/// The room of a film, and what one device in it tells of the film.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Showing {
    #[n(0)]
    pub audience: AudienceId,
    #[n(1)]
    pub message: MessageRef,
    #[n(2)]
    pub part: u32,
    /// None: a later version shows something else here.
    #[n(3)]
    pub step: Option<Step>,
    #[n(4)]
    sign: Option<u8>,
    /// In percent.
    #[n(5)]
    loaded: Option<u8>,
    #[n(6)]
    pub file: Option<BlobHash>,
}

impl Showing {
    pub fn new(audience: AudienceId, film: FilmId, step: Step, sign: Option<Sign>) -> Self {
        let (sign, loaded) = match sign {
            None => (None, None),
            Some(Sign::Loads(percent)) => (Some(1), Some(percent.min(100) / 5 * 5)),
            Some(Sign::Paused) => (Some(2), None),
            Some(Sign::CannotPlay) => (Some(3), None),
        };
        Self {
            audience,
            message: film.message,
            part: film.part,
            step: Some(step),
            sign,
            loaded,
            file: film.file,
        }
    }

    pub fn place(&self) -> Place {
        Place {
            audience: self.audience,
            film: Some(FilmId {
                message: self.message,
                part: self.part,
                file: self.file,
            }),
        }
    }

    pub fn sign(&self) -> Option<Sign> {
        match self.sign? {
            1 => Some(Sign::Loads(self.loaded.unwrap_or(0).min(100))),
            2 => Some(Sign::Paused),
            3 => Some(Sign::CannotPlay),
            _ => None,
        }
    }
}

/// How somebody's own player is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sign {
    /// So many percent of the file are there. Told in steps of 5.
    Loads(u8),
    /// Only for themselves.
    Paused,
    CannotPlay,
}

/// The film was at `position_ms` when the clock showed `at_us`, and since then
/// it plays at this speed, or stands. The clock is that of whoever tells it,
/// and counts from their join. Before it for a step that is older.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Step {
    #[n(0)]
    pub count: u64,
    /// Who pressed, and in which join.
    #[n(1)]
    pub by: DeviceId,
    #[n(2)]
    pub join: u64,
    #[n(3)]
    pub playing: bool,
    #[n(4)]
    pub position_ms: u64,
    #[n(5)]
    pub at_us: i64,
    #[n(6)]
    pub speed_milli: Option<u32>,
}

impl Step {
    /// The highest one counts for all.
    pub fn order(&self) -> (u64, DeviceId, u64) {
        (self.count, self.by, self.join)
    }

    /// None: only a later version can follow it.
    pub fn speed(&self) -> Option<u32> {
        self.speed_milli.filter(|s| (250..=4000).contains(s))
    }
}

/// Where a device is, and which of its words that is. Two Links may bring
/// them in any order. An older app sends no number: the last to come counts.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Told {
    /// None: in no place that the receiver may know.
    #[n(0)]
    pub here: Option<Here>,
    /// Of two words from one run of the app, the higher one is newer.
    #[n(1)]
    #[cbor(default)]
    pub number: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    State(Told),
    Ask(Ask),
    /// From a later version.
    Unknown,
}

#[derive(Default, Encode, Decode)]
#[cbor(map)]
struct Body {
    #[n(0)]
    state: Option<Told>,
    #[n(1)]
    ask: Option<Ask>,
}

impl Message {
    /// With the prefix.
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        let mut body = Body::default();
        match self {
            Self::State(told) => body.state = Some(told.clone()),
            Self::Ask(ask) => body.ask = Some(*ask),
            Self::Unknown => return Err(FrameError::Malformed),
        }
        note::frame(body)
    }

    /// The body, without the prefix.
    pub fn decode(body: &[u8]) -> Result<Self, FrameError> {
        let mut input = minicbor::Decoder::new(body);
        let Body { state, ask } = input.decode()?;
        if input.position() != body.len() {
            return Err(FrameError::Malformed);
        }
        match (state, ask) {
            (Some(told), None) => Ok(Self::State(told)),
            (None, Some(ask)) => Ok(Self::Ask(ask)),
            (None, None) => Ok(Self::Unknown),
            (Some(_), Some(_)) => Err(FrameError::Malformed),
        }
    }
}

/// The first byte of a datagram says what the rest is. A reader drops a kind
/// that it does not know.
const VOICE: u8 = 0;
const TIME_ASK: u8 = 1;
const TIME_ANSWER: u8 = 2;
const SOUND: u8 = 3;
const PROGRESS: u8 = 4;

/// Sent over the listener's Link. The latest datagram supersedes all
/// earlier ones, independently of the reliable notes in either direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub listener: u64,
    pub epoch: super::forward::Epoch,
    pub counter: u64,
}

impl Progress {
    pub fn encode(self) -> Vec<u8> {
        let route = self.epoch.route;
        let mut raw = vec![PROGRESS, route.server];
        for n in [
            self.listener,
            route.join,
            route.number,
            self.epoch.number,
            self.counter,
        ] {
            raw.extend(n.to_be_bytes());
        }
        raw
    }

    pub fn decode(raw: &[u8]) -> Option<Self> {
        use super::forward::{Epoch, Route};
        let (&server, bytes) = raw.strip_prefix(&[PROGRESS])?.split_first()?;
        let (parts, tail) = bytes.as_chunks::<8>();
        let &[listener, join, route, epoch, counter] = parts else {
            return None;
        };
        (server < 2 && tail.is_empty()).then(|| Self {
            listener: u64::from_be_bytes(listener),
            epoch: Epoch {
                route: Route {
                    join: u64::from_be_bytes(join),
                    stream: 0,
                    server,
                    number: u64::from_be_bytes(route),
                },
                number: u64::from_be_bytes(epoch),
            },
            counter: u64::from_be_bytes(counter),
        })
    }
}

/// 20 ms of somebody's voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Voice<'a> {
    /// Of the join that it belongs to.
    pub number: u64,
    /// Counts steps of 20 ms since that join, also while nobody speaks.
    pub sequence: u32,
    pub opus: &'a [u8],
}

impl<'a> Voice<'a> {
    pub fn encode(&self) -> Vec<u8> {
        let mut raw = vec![VOICE];
        raw.extend(self.number.to_be_bytes());
        raw.extend(self.sequence.to_be_bytes());
        raw.extend(self.opus);
        raw
    }

    pub fn decode(raw: &'a [u8]) -> Option<Self> {
        let raw = raw.strip_prefix(&[VOICE])?;
        let (number, raw) = raw.split_first_chunk()?;
        let (sequence, opus) = raw.split_first_chunk()?;
        Some(Self {
            number: u64::from_be_bytes(*number),
            sequence: u32::from_be_bytes(*sequence),
            opus,
        })
    }
}

/// 20 ms of the app that somebody shares, for those who get the pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppSound<'a> {
    /// Of the join.
    pub number: u64,
    /// Of the offer.
    pub stream: u64,
    /// Which sound of that offer, as it tells.
    pub sound: u64,
    /// Counts steps of 20 ms, also while the app plays nothing.
    pub sequence: u32,
    pub opus: &'a [u8],
}

impl<'a> AppSound<'a> {
    pub fn encode(&self) -> Vec<u8> {
        let mut raw = vec![SOUND];
        raw.extend(self.number.to_be_bytes());
        raw.extend(self.stream.to_be_bytes());
        raw.extend(self.sound.to_be_bytes());
        raw.extend(self.sequence.to_be_bytes());
        raw.extend(self.opus);
        raw
    }

    pub fn decode(raw: &'a [u8]) -> Option<Self> {
        let raw = raw.strip_prefix(&[SOUND])?;
        let (number, raw) = raw.split_first_chunk()?;
        let (stream, raw) = raw.split_first_chunk()?;
        let (sound, raw) = raw.split_first_chunk()?;
        let (sequence, opus) = raw.split_first_chunk()?;
        Some(Self {
            number: u64::from_be_bytes(*number),
            stream: u64::from_be_bytes(*stream),
            sound: u64::from_be_bytes(*sound),
            sequence: u32::from_be_bytes(*sequence),
            opus,
        })
    }
}

fn numbers<const N: usize>(kind: u8, raw: &[u8]) -> Option<[[u8; 8]; N]> {
    let (numbers, rest) = raw.strip_prefix(&[kind])?.as_chunks();
    let numbers = <[_; N]>::try_from(numbers).ok()?;
    rest.is_empty().then_some(numbers)
}

/// What does your clock show? Each clock counts microseconds from the join of
/// that number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeAsk {
    pub asker: u64,
    pub asked: u64,
    /// The asker's clock, when this was sent.
    pub t0_us: i64,
}

impl TimeAsk {
    pub fn encode(&self) -> Vec<u8> {
        let mut raw = vec![TIME_ASK];
        raw.extend(self.asker.to_be_bytes());
        raw.extend(self.asked.to_be_bytes());
        raw.extend(self.t0_us.to_be_bytes());
        raw
    }

    pub fn decode(raw: &[u8]) -> Option<Self> {
        let [asker, asked, t0] = numbers(TIME_ASK, raw)?;
        Some(Self {
            asker: u64::from_be_bytes(asker),
            asked: u64::from_be_bytes(asked),
            t0_us: i64::from_be_bytes(t0),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeAnswer {
    pub asker: u64,
    pub asked: u64,
    pub t0_us: i64,
    /// The clock of whoever was asked.
    pub t1_us: i64,
}

impl TimeAnswer {
    pub fn encode(&self) -> Vec<u8> {
        let mut raw = vec![TIME_ANSWER];
        raw.extend(self.asker.to_be_bytes());
        raw.extend(self.asked.to_be_bytes());
        raw.extend(self.t0_us.to_be_bytes());
        raw.extend(self.t1_us.to_be_bytes());
        raw
    }

    pub fn decode(raw: &[u8]) -> Option<Self> {
        let [asker, asked, t0, t1] = numbers(TIME_ANSWER, raw)?;
        Some(Self {
            asker: u64::from_be_bytes(asker),
            asked: u64::from_be_bytes(asked),
            t0_us: i64::from_be_bytes(t0),
            t1_us: i64::from_be_bytes(t1),
        })
    }
}
