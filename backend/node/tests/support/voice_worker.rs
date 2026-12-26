//! The app's end of a sound worker. Its microphone and its speaker are lists
//! of packets, and everything else follows `backend/voice/engine/device.rs`.
use lalia_voice::wire::{
    DeviceOutput, Frame, Kind, Lane, Message, Microphone, Packet, Reader, Route,
};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::num::NonZeroU64 as Serial;
use std::time::Duration;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

/// From whom, how loud, from which place, the number of the packet and its
/// content.
pub type Played = ([u8; 32], u8, i8, u32, Vec<u8>);

#[derive(Clone, Default)]
pub struct Heard {
    /// In order.
    pub played: Vec<Played>,
    /// The request whose microphone is open.
    pub mic: Option<u64>,
    pub ended: bool,
    /// Whose shared app I can hear now, and how loud.
    pub app: Option<([u8; 32], u8)>,
    /// What it said last.
    pub word: Option<u32>,
    /// So many acts are over, and the node knows of a lost speaker.
    acted: u64,
}

#[derive(Debug)]
pub enum Act {
    /// Also while the microphone is closed, as a late packet would.
    Speak(u32, Vec<u8>),
    /// The microphone runs, or it broke off.
    Mic(Microphone),
    LoseSpeaker {
        chosen: bool,
    },
    /// It played for one more second.
    Second,
}

/// Dropping it closes both sockets, as a worker that dies does.
pub struct Worker {
    pub heard: watch::Receiver<Heard>,
    acts: mpsc::UnboundedSender<Act>,
    asked: u64,
}

struct Now<'a>(&'a UnixStream);

impl Read for Now<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.try_read(buf)
    }
}

async fn next(socket: &UnixStream, reader: &mut Reader) -> io::Result<Frame> {
    loop {
        match reader.read(Now(socket)) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => socket.readable().await?,
            result => return result,
        }
    }
}

struct Device {
    control: UnixStream,
    packets: UnixStream,
    route: Route,
    call: Option<Serial>,
    output: DeviceOutput,
    request: Option<Serial>,
    open: bool,
    /// The request came while there was no speaker.
    waits: bool,
    streams: BTreeMap<Serial, ([u8; 32], u8, i8)>,
    app: Option<App>,
    word: Option<u32>,
}

/// The sound of a shared app.
struct App {
    stream: Serial,
    /// Whose it is, and how loud.
    of: ([u8; 32], u8),
    /// What its first packet told.
    choice: Option<u32>,
}

impl Worker {
    pub fn start(sockets: [std::os::unix::net::UnixStream; 2], route: Route) -> Self {
        let [control, packets] = sockets.map(|s| {
            s.set_nonblocking(true).unwrap();
            UnixStream::from_std(s).unwrap()
        });
        let (tx, heard) = watch::channel(Heard::default());
        let (acts, mut asked) = mpsc::unbounded_channel();
        let mut device = Device {
            control,
            packets,
            route,
            call: None,
            output: DeviceOutput::default(),
            request: None,
            open: false,
            waits: false,
            streams: BTreeMap::new(),
            app: None,
            word: None,
        };
        tokio::spawn(async move {
            let mut acted = 0;
            let mut controls = Reader::new(Lane::ToRunner);
            let mut packets = Reader::new(Lane::Received);
            loop {
                tokio::select! {
                    // The real one reads its controls first as well.
                    biased;
                    frame = next(&device.control, &mut controls) => match frame {
                        Ok(frame) => {
                            acted += u64::from(matches!(frame.message, Message::Revalidate(_)));
                            device.control(frame).await;
                        }
                        Err(_) => break,
                    },
                    act = asked.recv() => match act {
                        Some(act) => {
                            acted += u64::from(!matches!(act, Act::LoseSpeaker { .. }));
                            device.act(act).await;
                        }
                        None => break,
                    },
                    frame = next(&device.packets, &mut packets) => match frame {
                        Ok(frame) => {
                            if let Some(played) = device.play(frame) {
                                tx.send_modify(|heard| heard.played.push(played));
                            }
                        }
                        Err(_) => break,
                    },
                }
                tx.send_if_modified(|heard| {
                    let before = (heard.mic, heard.acted, heard.app, heard.word);
                    let mic = device.request.filter(|_| device.open);
                    (heard.mic, heard.acted) = (mic.map(Serial::get), acted);
                    heard.app = device.app.as_ref().map(|app| app.of);
                    heard.word = device.word;
                    before != (heard.mic, heard.acted, heard.app, heard.word)
                });
            }
            tx.send_modify(|heard| {
                heard.mic = None;
                heard.ended = true;
            });
        });
        Self {
            heard,
            acts,
            asked: 0,
        }
    }

    /// And wait until it is done, so that what comes next finds it so.
    pub async fn act(&mut self, act: Act) {
        self.asked += 1;
        let what = format!("{act:?}");
        self.acts.send(act).ok();
        let done = |heard: &Heard| heard.ended || heard.acted == self.asked;
        let done = tokio::time::timeout(Duration::from_secs(60), self.heard.wait_for(done)).await;
        let done = done.is_ok_and(|heard| heard.is_ok());
        assert!(done, "the worker never did this: {what}");
    }
}

impl Device {
    async fn say(&self, message: Message) {
        let generation = self.call.expect("a call");
        let frame = Frame {
            generation,
            message,
        };
        let socket = match frame.lane() {
            Lane::Encoded => &self.packets,
            Lane::ToRunner | Lane::ToPeer | Lane::Received | Lane::Shared => &self.control,
        };
        let raw = frame.encode().unwrap();
        let mut raw = raw.as_ref();
        while !raw.is_empty() {
            socket.writable().await.unwrap();
            match socket.try_write(raw) {
                Ok(n) => raw = &raw[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                // The node left meanwhile.
                Err(_) => return,
            }
        }
    }

    async fn control(&mut self, frame: Frame) {
        if frame.message == Message::Open {
            assert!(self.call.replace(frame.generation).is_none(), "one join");
            assert!(self.output.ready(None));
            let (recovery, route) = (None, self.route);
            return self.say(Message::Ready { recovery, route }).await;
        }
        assert_eq!(self.call, Some(frame.generation));
        match frame.message {
            Message::Revalidate(token) => {
                if self.output.revalidate(token) && self.output.ready(Some(token)) {
                    let (recovery, route) = (Some(token), self.route);
                    self.say(Message::Ready { recovery, route }).await;
                    if std::mem::take(&mut self.waits) {
                        self.answer().await;
                    }
                }
            }
            Message::Prepare { request, .. } => {
                assert!(!self.open);
                assert!(self.request.is_none_or(|before| before < request));
                self.request = Some(request);
                self.waits = !self.output.live();
                if !self.waits {
                    self.answer().await;
                }
            }
            Message::Gate { request, open } => {
                if self.request == Some(request) {
                    self.open = open;
                    self.waits &= open;
                }
            }
            _ if !self.output.live() => {}
            Message::Bind {
                stream,
                account,
                kind: Kind::App,
            } => {
                assert!(self.app.is_none(), "one at a time");
                self.app = Some(App {
                    stream,
                    of: (account, 100),
                    choice: None,
                });
            }
            Message::Bind {
                stream,
                account,
                kind: Kind::Voice,
            } => {
                assert!(self.streams.values().all(|(a, ..)| *a != account));
                self.streams.insert(stream, (account, 100, 0));
            }
            Message::Flush(stream) if self.plays(stream) => {
                self.app = None;
            }
            Message::Flush(stream) => assert!(self.streams.remove(&stream).is_some()),
            Message::Volume { stream, percent } => match &mut self.app {
                Some(app) if app.stream == stream => app.of.1 = percent,
                _ => self.streams.get_mut(&stream).expect("bound").1 = percent,
            },
            Message::Place { stream, degrees } => {
                self.streams.get_mut(&stream).expect("bound").2 = degrees;
            }
            Message::Open
            | Message::Rate { .. }
            | Message::Close
            | Message::Ready { .. }
            | Message::Mic { .. }
            | Message::OutputLost { .. }
            | Message::Closed
            | Message::Second
            | Message::Received { .. }
            | Message::Encoded { .. }
            | Message::Shared(_)
            | Message::Plays(_) => panic!("not a message for a worker"),
        }
    }

    async fn answer(&self) {
        let request = self.request.expect("asked");
        let state = match self.route {
            Route::ListenOnly => Microphone::Missing,
            Route::Duplex => Microphone::Ready,
        };
        self.say(Message::Mic { request, state }).await;
    }

    async fn act(&mut self, act: Act) {
        match act {
            Act::Speak(sequence, opus) => {
                if let Some(request) = self.request {
                    let packet = Packet::new(sequence, &opus).unwrap();
                    self.say(Message::Encoded { request, packet }).await;
                }
            }
            Act::Mic(state) => {
                if let Some(request) = self.request {
                    self.open &= state == Microphone::Runs;
                    self.say(Message::Mic { request, state }).await;
                }
            }
            Act::Second => self.say(Message::Second).await,
            Act::LoseSpeaker { chosen } => {
                self.streams.clear();
                self.app = None;
                self.open = false;
                let loss = self.output.lost().unwrap();
                self.say(Message::OutputLost { loss, chosen }).await;
            }
        }
    }

    fn plays(&self, stream: Serial) -> bool {
        self.app.as_ref().is_some_and(|app| app.stream == stream)
    }

    fn play(&mut self, frame: Frame) -> Option<Played> {
        assert_eq!(self.call, Some(frame.generation));
        let Message::Received { stream, packet, .. } = frame.message else {
            panic!("not a packet")
        };
        if let Some(app) = &mut self.app
            && app.stream == stream
        {
            let word =
                |at: usize| u32::from_be_bytes(packet.opus()[at..at + 4].try_into().unwrap());
            assert_eq!(packet.opus().len(), lalia_voice::SHARED);
            let choice = *app.choice.get_or_insert(word(0));
            assert_eq!(choice, word(0), "of another choice");
            self.word = Some(word(4));
            return None;
        }
        // It may come after its stream was closed.
        let &(account, volume, place) = self.streams.get(&stream)?;
        let opus = packet.opus().to_vec();
        Some((account, volume, place, packet.sequence(), opus))
    }
}
