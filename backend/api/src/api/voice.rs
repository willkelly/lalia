//! Voice, beside the frames of a session: it changes with every key press
//! and must not wait for a read of the history. The tables are in 2.3 and
//! 2.5 of `doc/design/live-sessions.md`.
use std::future::pending;
use std::sync::Arc;

use flutter_rust_bridge::frb;
use lalia_node::sync::Node;
use lalia_node::sync::app::Directory;
use lalia_node::voice::{
    App, Command, End, FilmId, Hold, Mic, Notice, Outgoing, Person, Pictures, Place, Press, Shared,
    Sign, Sound, SoundOffer, Source, Tile, Unheard, View, Waits, Way,
};
use lalia_node::{
    AudienceId, DeviceId, FeatureLabel, FileKey, MemberId, chat_item_key, decode_chat_item_key,
    film_of, folder_film,
};
use lalia_screen::RawFeed;

use super::files::file_key;
use super::{FeatureDto, FileKeyDto, SessionRuntime, get_session, parse_hex32, runtime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceSoundDto {
    /// The sound worker has not begun, or it waits for its devices.
    Starting,
    Running,
    /// No microphone could be opened. The others can still be heard.
    ListenOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceMicDto {
    /// Closed.
    Off,
    /// Wanted, but nothing leaves this computer yet.
    Opening,
    /// Open, even when nobody is listening.
    On,
}

/// Whether a current listener's transport has taken sound from this mic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceOutgoingDto {
    Quiet,
    Sending,
    Alone,
    NoConnection,
    Stopped,
}

/// What opens my microphone, kept on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceWayDto {
    /// Open while I am in a call. Sends when I speak.
    Speak,
    /// Open while a press lasts.
    Hold,
    /// Open while I am in a call, and sends all the time.
    Always,
}

/// Why nobody can hear me, as long as it is so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceUnheardDto {
    NoMicrophone,
    Refused,
    /// For a reason that is not known.
    Failed,
}

/// A film in a chat, by its message and the number of its file there, or one in
/// a shared folder, by the share and its content. As in [`FileKeyDto`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilmIdDto {
    pub feature: FeatureDto,
    pub item: String,
    pub part: u32,
}

/// Where the film of a room is, for everybody in it. It was at `position_ms`
/// when [`film_clock_us`] showed `at_us`, and since then it plays or stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilmStepDto {
    /// 0 as long as nobody has pressed anything.
    pub count: u64,
    /// Who pressed, and in which join of theirs.
    pub by_hex: String,
    pub by_name: String,
    pub join: u64,
    /// It was I, on this device.
    pub mine: bool,
    pub playing: bool,
    pub position_ms: i64,
    pub at_us: i64,
    /// In thousandths of normal speed, from 250 to 4000.
    pub speed_milli: u32,
}

/// Why nobody can press here now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilmWaitsDto {
    /// Somebody tells a later step, and this device cannot place it yet.
    Clock,
    /// Somebody has a newer version of Lalia, which this one cannot follow.
    Newer,
}

/// What people say of their own player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilmSignDto {
    /// `VoicePersonDto::loaded` says how much is there.
    Loads,
    /// Only for themselves.
    Paused,
    CannotPlay,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyFilmDto {
    pub id: FilmIdDto,
    pub step: FilmStepDto,
    /// So far from where its teller has it can the step lie on this device,
    /// because nobody knows how the ways there and back differ.
    pub within_us: i64,
    pub waits: Option<FilmWaitsDto>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyVoiceDto {
    /// Of this join. The next one has another number.
    pub join: u64,
    pub chat_id_hex: String,
    /// The room of a film, not the voice of the chat.
    pub film: Option<MyFilmDto>,
    pub mic: VoiceMicDto,
    pub outgoing: VoiceOutgoingDto,
    /// Which opening of the microphone this is. What the sound worker says
    /// of an earlier one is out of date.
    pub opening: Option<u64>,
    pub unheard: Option<VoiceUnheardDto>,
    /// What the others are told: nobody hears me until I do something.
    pub muted: bool,
    pub sound: VoiceSoundDto,
    pub share: Option<MyShareDto>,
}

/// The screen that I share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyShareDto {
    /// The dialog of the desktop is open, and nobody knows of it.
    pub picking: bool,
    /// The names of those who get pictures, and the sound.
    pub viewers: Vec<String>,
    /// A relay limits the frame rate of this encoder.
    pub relay_limited: bool,
    /// Empty: no sound.
    pub sound: Option<MySoundDto>,
    /// A window awaiting a choice, or the current picker offer.
    pub window: Option<SharedWindowDto>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedWindowDto {
    /// The process that has it, if the desktop says so.
    pub process: Option<u32>,
    /// The owner of this selection, even after a choice of sound or silence.
    pub picked: Option<SoundAppDto>,
}

/// An app of this computer that plays something. It is the same one only if
/// both are the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundAppDto {
    pub name: String,
    /// The file name, or the opaque key of a picker selection.
    pub program: String,
}

/// The app that is heard with my screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MySoundDto {
    /// Of this choice.
    pub number: u64,
    pub app: SoundAppDto,
    /// It has something to play now.
    pub plays: bool,
}

/// What a tile says about a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStateDto {
    /// I do not watch it.
    Offered,
    /// I watch, and no picture came yet.
    Starting,
    Playing,
    /// None came for a second.
    Stalled,
    /// They come, but this computer cannot show them.
    Undecodable,
    /// As many watch as one connection can carry.
    Full,
    /// There is no direct connection.
    NoPath,
}

/// The screen that somebody shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamDto {
    pub stream: u64,
    pub width: u32,
    pub height: u32,
    pub state: StreamStateDto,
    /// How loud I hear the app that comes with it, 0 to 200. Empty: it has no
    /// sound.
    pub sound: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePersonDto {
    pub device_hex: String,
    /// Empty for a device that belongs to nobody.
    pub member_id_hex: String,
    pub name: String,
    /// Their microphone is open.
    pub mic: bool,
    /// Nobody hears them until they do something about it.
    pub muted: bool,
    /// Their sound comes over a relay, not directly.
    pub relayed: bool,
    /// How loud I hear them, 0 to 200, 100 as sent.
    pub volume: u8,
    /// Where I hear them, in degrees: -90 is left, 90 right. Only of use for
    /// the people in my place of voice.
    pub place: i8,
    /// I chose that place.
    pub own_place: bool,
    /// Only for people in my own place.
    pub stream: Option<StreamDto>,
    pub sign: Option<FilmSignDto>,
    /// In percent, with [`FilmSignDto::Loads`].
    pub loaded: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePlaceDto {
    pub chat_id_hex: String,
    /// The room of a film, not the voice of the chat.
    pub film: Option<FilmIdDto>,
    /// The others, without me. Mine is in [`MyVoiceDto`].
    pub people: Vec<VoicePersonDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceNoticeKindDto {
    /// They muted me. I may talk again.
    MutedBy,
    RemovedBy,
    /// I joined on another device of mine.
    MovedTo,
    /// I may not be in this place, or no longer.
    NoAccess,
    MicFailed,
    /// The sound worker stopped, so I am out.
    SoundFailed,
    /// The window that I shared was closed, or I stopped it at the desktop.
    ShareEnded,
    /// My share did not begin, or broke. The sound goes on.
    ShareFailed,
    /// The app is no longer heard with my screen. The share goes on.
    ShareSoundFailed,
    /// The stream that I watched is gone.
    WatchEnded,
    ConnectionLost,
    /// The message with the film of my room is gone, so I am out.
    FilmDeleted,
    /// The folder with it is no longer shared.
    FilmUnshared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceNoticeDto {
    /// Show a notice once: each has a higher number than the one before.
    pub number: u64,
    pub kind: VoiceNoticeKindDto,
    /// The name of the other person, if there is one.
    pub name: Option<String>,
    /// Why a share failed.
    pub reason: Option<String>,
}

/// The whole state of voice. A frame replaces the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceFrameDto {
    pub number: u64,
    /// With `muted`, how my next join starts.
    pub way: VoiceWayDto,
    /// I closed my microphone myself.
    pub muted: bool,
    /// None: I am in no place.
    pub mine: Option<MyVoiceDto>,
    /// Only places with somebody else in them.
    pub places: Vec<VoicePlaceDto>,
    pub notice: Option<VoiceNoticeDto>,
}

#[frb(ignore)]
fn stream(shared: &Shared) -> StreamDto {
    use StreamStateDto as State;
    StreamDto {
        stream: shared.stream,
        width: shared.width,
        height: shared.height,
        sound: shared.sound,
        state: match shared.tile {
            Tile::Offered => State::Offered,
            Tile::Full => State::Full,
            Tile::NoPath => State::NoPath,
            Tile::Watching(Pictures::Waiting) => State::Starting,
            Tile::Watching(Pictures::Playing) => State::Playing,
            Tile::Watching(Pictures::Stalled) => State::Stalled,
            Tile::Watching(Pictures::Undecodable) => State::Undecodable,
        },
    }
}

#[frb(ignore)]
fn person(names: &Directory, view: &View, p: &Person) -> VoicePersonDto {
    let member = names.devices().find(|(d, _, _)| *d == p.device);
    let member = member.map(|(_, member, _)| member);
    let volume = member.and_then(|m| view.volumes.get(&m));
    VoicePersonDto {
        device_hex: hex::encode(p.device.as_bytes()),
        member_id_hex: member.map_or_else(String::new, |m| hex::encode(m.as_bytes())),
        name: names.device_name(p.device),
        mic: p.mic,
        muted: p.muted,
        relayed: p.relayed,
        volume: volume.copied().unwrap_or(100),
        place: p.place,
        own_place: p.own_place,
        stream: p.shared.as_ref().map(stream),
        sign: p.sign.map(|sign| match sign {
            Sign::Loads(_) => FilmSignDto::Loads,
            Sign::Paused => FilmSignDto::Paused,
            Sign::CannotPlay => FilmSignDto::CannotPlay,
        }),
        loaded: match p.sign {
            Some(Sign::Loads(percent)) => percent,
            _ => 0,
        },
    }
}

/// Where the bytes of a film come from.
#[frb(ignore)]
fn film_file(chat: AudienceId, film: FilmId) -> FileKey {
    let item = chat_item_key(film.message);
    match film.file {
        Some(hash) => folder_film(chat, &item, hash),
        None => FileKey {
            chat,
            feature: FeatureLabel::Chat,
            item,
            part: film.part,
        },
    }
}

#[frb(ignore)]
fn film_id(chat: AudienceId, film: FilmId) -> FilmIdDto {
    let key = film_file(chat, film);
    FilmIdDto {
        feature: match film.file {
            Some(_) => FeatureDto::Folders,
            None => FeatureDto::Chat,
        },
        item: hex::encode(key.item),
        part: key.part,
    }
}

#[frb(ignore)]
fn notice(names: &Directory, view: &View) -> Option<VoiceNoticeDto> {
    use VoiceNoticeKindDto as Kind;
    let (number, what) = view.notice?;
    let named = |d: DeviceId| Some(names.device_name(d));
    let (kind, name) = match what {
        Notice::MutedBy(d) => (Kind::MutedBy, named(d)),
        Notice::RemovedBy(d) => (Kind::RemovedBy, named(d)),
        Notice::MovedTo(_) => (Kind::MovedTo, None),
        Notice::NoAccess => (Kind::NoAccess, None),
        Notice::MicFailed => (Kind::MicFailed, None),
        Notice::SoundFailed => (Kind::SoundFailed, None),
        Notice::ShareEnded => (Kind::ShareEnded, None),
        Notice::ShareFailed => (Kind::ShareFailed, None),
        Notice::ShareSoundFailed => (Kind::ShareSoundFailed, None),
        Notice::WatchEnded(d) => (Kind::WatchEnded, named(d)),
        Notice::ConnectionLost => (Kind::ConnectionLost, None),
        Notice::FilmDeleted => (Kind::FilmDeleted, None),
        Notice::FilmUnshared => (Kind::FilmUnshared, None),
    };
    Some(VoiceNoticeDto {
        number,
        kind,
        name,
        reason: view.reason.clone(),
    })
}

#[frb(ignore)]
fn frame(names: &Directory, me: DeviceId, view: &View) -> VoiceFrameDto {
    let mine = view.mine.as_ref().map(|m| MyVoiceDto {
        join: m.number,
        chat_id_hex: hex::encode(m.place.audience.as_bytes()),
        film: m.place.film.zip(m.film.as_ref()).map(|(id, film)| {
            let step = &film.step;
            MyFilmDto {
                id: film_id(m.place.audience, id),
                step: FilmStepDto {
                    count: step.count,
                    by_hex: hex::encode(step.by.as_bytes()),
                    by_name: names.device_name(step.by),
                    join: step.join,
                    mine: step.by == me,
                    playing: step.playing,
                    position_ms: i64::try_from(step.position_ms).unwrap_or(i64::MAX),
                    at_us: step.at_us,
                    // One without a speed that I know is never my step.
                    speed_milli: step.speed().unwrap_or(1000),
                },
                within_us: film.within_us,
                waits: film.waits.map(|why| match why {
                    Waits::Clock => FilmWaitsDto::Clock,
                    Waits::Newer => FilmWaitsDto::Newer,
                }),
            }
        }),
        mic: match m.mic {
            Mic::Off => VoiceMicDto::Off,
            Mic::Opening(_) => VoiceMicDto::Opening,
            Mic::On(_) => VoiceMicDto::On,
        },
        outgoing: match m.outgoing {
            Outgoing::Quiet => VoiceOutgoingDto::Quiet,
            Outgoing::Sending => VoiceOutgoingDto::Sending,
            Outgoing::Alone => VoiceOutgoingDto::Alone,
            Outgoing::NoConnection => VoiceOutgoingDto::NoConnection,
            Outgoing::Stopped => VoiceOutgoingDto::Stopped,
        },
        opening: match m.mic {
            Mic::Off => None,
            Mic::Opening(number) | Mic::On(number) => Some(number),
        },
        unheard: m.unheard.map(|why| match why {
            Unheard::NoMicrophone => VoiceUnheardDto::NoMicrophone,
            Unheard::Refused => VoiceUnheardDto::Refused,
            Unheard::Failed => VoiceUnheardDto::Failed,
        }),
        muted: m.muted,
        sound: match m.sound {
            Sound::Starting => VoiceSoundDto::Starting,
            Sound::Running => VoiceSoundDto::Running,
            Sound::ListenOnly => VoiceSoundDto::ListenOnly,
        },
        share: m.share.as_ref().map(|share| MyShareDto {
            picking: share.picking,
            relay_limited: share.relay_limited,
            viewers: (share.viewers.iter())
                .map(|&d| names.device_name(d))
                .collect(),
            sound: share.sound.as_ref().map(|sound| MySoundDto {
                number: sound.number,
                app: sound_app(&sound.app),
                plays: sound.plays,
            }),
            window: match (&share.picked, share.offer) {
                (Some(app), _) => Some(SharedWindowDto {
                    process: None,
                    picked: Some(sound_app(app)),
                }),
                (None, SoundOffer::Window(process)) => Some(SharedWindowDto {
                    process,
                    picked: None,
                }),
                (None, SoundOffer::No | SoundOffer::Chosen) => None,
            },
        }),
    });
    let places = view.places.iter().map(|(place, people)| VoicePlaceDto {
        chat_id_hex: hex::encode(place.audience.as_bytes()),
        film: place.film.map(|film| film_id(place.audience, film)),
        people: people.iter().map(|p| person(names, view, p)).collect(),
    });
    VoiceFrameDto {
        number: view.number,
        way: match view.way {
            Way::Speak => VoiceWayDto::Speak,
            Way::Hold => VoiceWayDto::Hold,
            Way::Open => VoiceWayDto::Always,
        },
        muted: view.muted,
        mine,
        places: places.collect(),
        notice: notice(names, view),
    }
}

fn sound_app(app: &App) -> SoundAppDto {
    SoundAppDto {
        name: app.name.clone(),
        program: app.program.clone(),
    }
}

/// Wait until voice differs from the frame `last_number`, 0 for none, and
/// answer with the newest one. Empty once the session has closed or, after a
/// fault, its node has ended. The microphone is closed then.
pub async fn next_voice(session_id: u64, last_number: u64) -> Option<VoiceFrameDto> {
    let rt = get_session(session_id).ok()?;
    let mut closed = rt.closed_tx.subscribe();
    let mut view = rt.node.voice().view();
    let changed = async {
        let view = view.wait_for(|v| v.number != last_number).await;
        view.ok().map(|v| v.clone())
    };
    let view = tokio::select! {
        biased;
        _ = closed.wait_for(|closed| *closed) => return None,
        view = changed => view?,
    };
    let directory = rt.node.directory().ok()?;
    Some(frame(&directory, rt.node.device_id(), &view))
}

// What follows only takes a short lock, so the app calls it directly: on the
// bridge's threads a "key up" could overtake the "key down" before it.

#[frb(ignore)]
fn node(session_id: u64) -> Result<Arc<Node>, String> {
    let node = get_session(session_id)?.node.clone();
    if let Some(ended) = node.ended() {
        return Err(ended.to_string());
    }
    Ok(node)
}

#[frb(ignore)]
fn send(session_id: u64, command: Command) -> Result<(), String> {
    node(session_id)?
        .voice()
        .try_send(command)
        .then_some(())
        .ok_or_else(|| "voice has ended".to_owned())
}

/// Join as the way says, and leave any other place. The next frame
/// says what came of it. In the same place already: nothing happens.
#[frb(sync)]
pub fn do_join_voice(session_id: u64, chat_id_hex: String) -> Result<(), String> {
    let audience = AudienceId::from_bytes(parse_hex32("chat_id", &chat_id_hex)?);
    let film = None;
    send(session_id, Command::Join(Place { audience, film }))
}

/// As [`do_join_voice`], but into the room of a film.
#[frb(sync)]
pub fn do_join_film(session_id: u64, chat_id_hex: String, film: FilmIdDto) -> Result<(), String> {
    let key = FileKeyDto {
        chat_id_hex,
        feature: film.feature,
        item: film.item,
        part: film.part,
    };
    let (rt, key) = file_key(session_id, key)?;
    let (item, file) = match film_of(&key) {
        Some((share, hash)) => (share, Some(hash)),
        None if key.feature == FeatureLabel::Chat => (&key.item[..], None),
        None => return Err("not a film".into()),
    };
    let film = FilmId {
        message: decode_chat_item_key(item).ok_or("not a film")?,
        part: key.part,
        file,
    };
    let (audience, film) = (key.chat, Some(film));
    send(session_id, Command::Join(Place { audience, film }))?;
    runtime().spawn(async move {
        if let Err(error) = rt.node.tell_film(&key).await {
            tracing::error!(?error, "tell the others of a film");
        }
    });
    Ok(())
}

/// Move the film for everybody in the room of this join: from `at_us` on it
/// plays, or stands, from that position. Nothing while [`MyFilmDto::waits`].
#[frb(sync)]
pub fn do_press_film(
    session_id: u64,
    join: u64,
    playing: bool,
    position_ms: i64,
    at_us: i64,
    speed_milli: u32,
) -> Result<(), String> {
    let press = Press {
        playing,
        position_ms: u64::try_from(position_ms).map_err(|e| e.to_string())?,
        at_us,
        speed_milli,
    };
    send(session_id, Command::Press(join, press))
}

/// What the others see beside my name in the room of this join.
#[frb(sync)]
pub fn do_sign_film(
    session_id: u64,
    join: u64,
    sign: Option<FilmSignDto>,
    loaded: u8,
) -> Result<(), String> {
    let sign = sign.map(|sign| match sign {
        FilmSignDto::Loads => Sign::Loads(loaded),
        FilmSignDto::Paused => Sign::Paused,
        FilmSignDto::CannotPlay => Sign::CannotPlay,
    });
    send(session_id, Command::Sign(join, sign))
}

/// Until the session closes: whoever is in the room of a film leaves it when
/// the message with the film goes, or its shared folder, whatever the player does just then.
pub(super) async fn leave_deleted_films(rt: Arc<SessionRuntime>) {
    let mut closed = rt.closed_tx.subscribe();
    let mut view = rt.node.voice().view();
    let room = |view: &Arc<View>| {
        let mine = view.mine.as_ref()?;
        Some((mine.number, mine.place.audience, mine.place.film?))
    };
    loop {
        let now = room(&view.borrow_and_update());
        let left = tokio::select! {
            _ = closed.wait_for(|closed| *closed) => return,
            left = view.wait_for(|view| room(view) != now) => left,
            () = leave_when_deleted(&rt, now) => return,
        };
        if left.is_err() {
            return;
        }
    }
}

/// Ends only if the node does. Until then the room of `now` counts.
async fn leave_when_deleted(rt: &SessionRuntime, now: Option<(u64, AudienceId, FilmId)>) {
    let Some((join, chat, film)) = now else {
        return pending().await;
    };
    let key = film_file(chat, film);
    let mut changed = rt.node.watch_state();
    // What is known of shared folders.
    let mut files = rt.node.watch_files();
    loop {
        match rt.node.is_film_over(&key).await {
            Ok(false) => {}
            Ok(true) => {
                rt.node.voice().send(Command::FilmDeleted(join));
                return pending().await;
            }
            Err(error) => {
                tracing::warn!(%error, "nobody can tell whether a film is still in its chat");
                return;
            }
        }
        let changed = tokio::select! {
            changed = changed.changed() => changed,
            changed = files.changed() => changed,
        };
        if changed.is_err() {
            return;
        }
    }
}

/// The clock of the steps, in microseconds. The player has the same one.
#[frb(sync)]
pub fn film_clock_us(session_id: u64) -> Result<i64, String> {
    Ok(get_session(session_id)?.node.voice().micros())
}

#[frb(sync)]
pub fn do_leave_voice(session_id: u64) -> Result<(), String> {
    send(session_id, Command::Leave)
}

#[frb(ignore)]
fn hold(join: u64, binding: u64, source: u8, press: u64) -> Result<Hold, String> {
    let source = match source {
        0 => Source::Button,
        1 => Source::Key,
        2 => Source::Global,
        _ => return Err("unknown Hold source".to_owned()),
    };
    Ok(Hold {
        join,
        binding,
        source,
        press,
    })
}

/// Number presses across sources before dispatch, increasing within each
/// binding generation. Source 0: button, 1: local key, 2: desktop shortcut.
/// For 2, stamp `down_us` at desktop event entry on [`film_clock_us`]'s
/// clock (Linux CLOCK_MONOTONIC). The other sources ignore it.
#[frb(sync)]
pub fn do_talk(
    session_id: u64,
    join: u64,
    binding: u64,
    source: u8,
    press: u64,
    down_us: i64,
) -> Result<(), String> {
    let owner = hold(join, binding, source, press)?;
    send(session_id, Command::Talk(owner, down_us))
}

/// Release or cancel exactly the press named in [`do_talk`], even if its
/// opening has not arrived yet or its time has already run out.
#[frb(sync)]
pub fn do_hush(
    session_id: u64,
    join: u64,
    binding: u64,
    source: u8,
    press: u64,
) -> Result<(), String> {
    let owner = hold(join, binding, source, press)?;
    send(session_id, Command::Hush(owner))
}

/// Close my microphone in this join, or open it again, in the other two ways.
#[frb(sync)]
pub fn do_mute_mic(session_id: u64, join: u64, muted: bool) -> Result<(), String> {
    send(session_id, Command::Mute(join, muted))
}

/// This ends a press. It never opens a microphone that is muted.
#[frb(sync)]
pub fn do_choose_way(session_id: u64, way: VoiceWayDto) -> Result<(), String> {
    send(
        session_id,
        Command::Way(match way {
            VoiceWayDto::Speak => Way::Speak,
            VoiceWayDto::Hold => Way::Hold,
            VoiceWayDto::Always => Way::Open,
        }),
    )
}

/// 0 to 200, for all devices of a person.
#[frb(sync)]
pub fn do_set_voice_volume(
    session_id: u64,
    member_id_hex: String,
    percent: u8,
) -> Result<(), String> {
    let member = MemberId::from_bytes(parse_hex32("member_id", &member_id_hex)?);
    send(session_id, Command::Volume(member, percent))
}

/// Hear a person from -90 (left) to 90 degrees (right), or null for where
/// there is room. Saved like a volume.
#[frb(sync)]
pub fn do_place_person(
    session_id: u64,
    member_id_hex: String,
    degrees: Option<i8>,
) -> Result<(), String> {
    let member = MemberId::from_bytes(parse_hex32("member_id", &member_id_hex)?);
    send(session_id, Command::Place(member, degrees))
}

/// Forget every place that I chose, also of people who are not here.
#[frb(sync)]
pub fn do_reset_places(session_id: u64) -> Result<(), String> {
    send(session_id, Command::ResetPlaces)
}

pub(crate) fn take_voice(session_id: u64, join: u64) -> Option<[End; 2]> {
    node(session_id).ok()?.voice().take_lines(join)
}

/// Nobody here makes the sound of this join, so it fails. Nothing happens if
/// its worker already has it.
#[frb(sync)]
pub fn refuse_voice(session_id: u64, join: u64) {
    drop(take_voice(session_id, join));
}

/// Opens the dialog of the desktop, in which the person picks a screen.
#[frb(sync)]
pub fn do_share_screen(session_id: u64) -> Result<(), String> {
    send(session_id, Command::Share)
}

/// Also closes the dialog.
#[frb(sync)]
pub fn do_stop_share(session_id: u64) -> Result<(), String> {
    send(session_id, Command::StopShare)
}

/// Let the viewers of my screen hear this app as well, instead of any other.
/// Empty: no sound. For a picker offer pass its key even for no sound.
#[frb(sync)]
pub fn do_share_sound(
    session_id: u64,
    app: Option<SoundAppDto>,
    picked: Option<String>,
) -> Result<(), String> {
    let app = app.map(|SoundAppDto { name, program }| App { name, program });
    send(session_id, Command::ShareSound(app, picked))
}

pub(crate) fn take_app_sound(session_id: u64, number: u64) -> Option<End> {
    node(session_id).ok()?.voice().take_recording(number)
}

#[cfg(any(test, all(target_os = "macos", feature = "mac-films")))]
pub(crate) fn take_picked_sound(
    session_id: u64,
    number: u64,
) -> Option<(End, lalia_screen::PickedPcm)> {
    node(session_id).ok()?.voice().take_picked_recording(number)
}

/// Nobody here records the app of [`MySoundDto`] with this number, so its
/// sound ends. Nothing happens if somebody already does.
#[frb(sync)]
pub fn refuse_app_sound(session_id: u64, number: u64) {
    if let Ok(node) = node(session_id) {
        node.voice().refuse_recording(number);
    }
}

/// How loud I hear the app that this device shares, 0 to 200. Until the app
/// ends, for all devices of that person.
#[frb(sync)]
pub fn do_set_app_volume(session_id: u64, device_hex: String, percent: u8) -> Result<(), String> {
    let device = DeviceId::from_bytes(parse_hex32("device", &device_hex)?);
    send(session_id, Command::AppVolume(device, percent))
}

/// Watch a stream of a [`VoicePersonDto`], instead of any other.
#[frb(sync)]
pub fn do_watch(session_id: u64, device_hex: String, stream: u64) -> Result<(), String> {
    let device = DeviceId::from_bytes(parse_hex32("device", &device_hex)?);
    send(session_id, Command::Watch((device, stream)))
}

#[frb(sync)]
pub fn do_stop_watching(session_id: u64) -> Result<(), String> {
    send(session_id, Command::StopWatching)
}

/// The address of a `LaliaFeed` with the pictures of the stream that I
/// watch. It belongs to the runner, which must release it. Empty: I do not
/// watch that stream.
#[frb(sync)]
pub fn stream_feed(
    session_id: u64,
    device_hex: String,
    stream: u64,
) -> Result<Option<i64>, String> {
    let device = DeviceId::from_bytes(parse_hex32("device", &device_hex)?);
    let feed = node(session_id)?.voice().pictures((device, stream));
    Ok(feed.map(|feed| RawFeed::give(feed).expose_provenance().cast_signed() as i64))
}
