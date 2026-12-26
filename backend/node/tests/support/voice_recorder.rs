//! The app's end of a recording. The shared app plays one word over and over,
//! as a real one does with its sound, so what a cut loses comes again.
use lalia_voice::wire::{Frame, Message, Packet};
use std::io::ErrorKind;
use std::num::NonZeroU64;
use std::time::Duration;
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

/// Dropping it closes the socket, as a recording that breaks does.
pub struct Recorder {
    pub number: u64,
    /// None: the app has no stream.
    pub word: watch::Sender<Option<u32>>,
    /// The node closed its end.
    pub ended: watch::Sender<bool>,
}

async fn write(socket: &UnixStream, frame: Frame) -> bool {
    let raw = frame.encode().unwrap();
    let mut raw = raw.as_ref();
    while !raw.is_empty() {
        match socket.try_write(raw) {
            Ok(n) => raw = &raw[n..],
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if socket.writable().await.is_err() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}

impl Recorder {
    pub fn start(number: u64, socket: std::os::unix::net::UnixStream) -> Self {
        socket.set_nonblocking(true).unwrap();
        let socket = UnixStream::from_std(socket).unwrap();
        let (word, mut words) = watch::channel(None::<u32>);
        let ended = watch::Sender::new(false);
        let over = ended.clone();
        tokio::spawn(async move {
            let generation = NonZeroU64::new(number).unwrap();
            let mut ticks = interval(Duration::from_millis(10));
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let (mut plays, mut sequence) = (false, 0);
            loop {
                tokio::select! {
                    changed = words.changed() => if changed.is_err() {
                        return;
                    },
                    _ = ticks.tick() => {}
                }
                let now = *words.borrow_and_update();
                let mut messages = Vec::new();
                if plays != now.is_some() {
                    plays = !plays;
                    messages.push(Message::Plays(plays));
                }
                if let Some(word) = now {
                    // Every packet tells of which choice it is.
                    let choice = u32::try_from(number & 0xffff_ffff).unwrap();
                    let said = [choice.to_be_bytes(), word.to_be_bytes()].concat();
                    let packet = Packet::shared(sequence, &said.repeat(40)).unwrap();
                    messages.push(Message::Shared(packet));
                    sequence += 1;
                }
                for message in messages {
                    let frame = Frame {
                        generation,
                        message,
                    };
                    if !write(&socket, frame).await {
                        over.send_replace(true);
                        return;
                    }
                }
                // Also while the app is silent the end must be noticed.
                let end = socket.try_read(&mut [0]);
                if !end.is_err_and(|e| e.kind() == ErrorKind::WouldBlock) {
                    over.send_replace(true);
                    return;
                }
            }
        });
        Self {
            number,
            word,
            ended,
        }
    }
}
