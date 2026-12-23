//! A relay on loopback that can stop, fail, refuse and return. The locked
//! crates contain only the client half of iroh's relay, so this speaks just
//! enough of the protocol: the upgrade, the challenge, pings and datagrams.
//! It does not verify the signature.
use iroh::RelayUrl;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Closes every connection at once.
    Down,
    /// Answers probes, but the relay service itself is broken.
    Fails,
    /// Answers probes and denies this device after its authentication.
    Refuses,
    /// Accepts connections and never says anything.
    Silent,
    Works,
}

type Key = [u8; 32];
type Sender = mpsc::UnboundedSender<Vec<u8>>;

pub struct Relay {
    pub url: RelayUrl,
    mode: watch::Sender<Mode>,
    /// A check signs in beside the lasting connection of its device. As in
    /// iroh's relay, the newest open one receives.
    clients: Mutex<HashMap<Key, Vec<Sender>>>,
    forwarded: AtomicU64,
    quiet: AtomicBool,
}

mod tag {
    pub const CHALLENGE: u8 = 0;
    pub const CLIENT_AUTH: u8 = 1;
    pub const CONFIRM: u8 = 2;
    pub const DENY: u8 = 3;
    pub const SEND: u8 = 4;
    pub const SEND_BATCH: u8 = 5;
    pub const PING: u8 = 9;
    pub const PONG: u8 = 10;
}

impl Relay {
    pub async fn start(mode: Mode) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let relay = Arc::new(Self {
            url: url.parse().unwrap(),
            mode: watch::Sender::new(mode),
            clients: Mutex::default(),
            forwarded: AtomicU64::new(0),
            quiet: AtomicBool::new(false),
        });
        let accept = Arc::downgrade(&relay);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Some(relay) = accept.upgrade() else {
                    return;
                };
                tokio::spawn(async move {
                    let mut mode = relay.mode.subscribe();
                    let now = *mode.borrow_and_update();
                    // A client that hangs up is not an error here.
                    tokio::select! {
                        _ = relay.serve(stream, now) => {},
                        _ = mode.changed() => {},
                    }
                });
            }
        });
        relay
    }

    /// Cuts every connection, as a restart of the server would.
    pub fn set(&self, mode: Mode) {
        self.mode.send_replace(mode);
    }

    /// Keeps every connection and drops what the devices send each other.
    pub fn quiet(&self) {
        self.quiet.store(true, Ordering::Relaxed);
    }

    pub fn forwarded(&self) -> u64 {
        self.forwarded.load(Ordering::Relaxed)
    }

    async fn serve(&self, stream: TcpStream, mode: Mode) -> io::Result<()> {
        if mode == Mode::Down {
            return Ok(());
        }
        if mode == Mode::Silent {
            return std::future::pending().await;
        }
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if read.read_until(b'\n', &mut head).await? == 0 {
                return Ok(());
            }
        }
        let head = String::from_utf8(head).unwrap();
        if head.starts_with("GET /ping ") {
            return write
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await;
        }
        if mode == Mode::Fails {
            return write
                .write_all(b"HTTP/1.1 503 Down\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await;
        }
        let header = |name: &str| {
            head.lines()
                .filter_map(|line| line.split_once(": "))
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
                .unwrap()
        };
        let protocol = header("sec-websocket-protocol").split(',').next().unwrap();
        let accept = accept(header("sec-websocket-key"));
        let upgrade = format!(
            "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: upgrade\r\n\
             sec-websocket-accept: {accept}\r\nsec-websocket-protocol: {protocol}\r\n\r\n"
        );
        write.write_all(upgrade.as_bytes()).await?;

        let mut challenge = [0; 17];
        challenge[0] = tag::CHALLENGE;
        write.write_all(&frame(&challenge)).await?;
        let auth = message(&mut read).await?;
        assert_eq!(auth[0], tag::CLIENT_AUTH);
        let client: Key = auth[1..33].try_into().unwrap();
        if mode == Mode::Refuses {
            let mut deny = vec![tag::DENY, 14];
            deny.extend(b"not authorized");
            return write.write_all(&frame(&deny)).await;
        }
        write.write_all(&frame(&[tag::CONFIRM])).await?;

        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        self.clients
            .lock()
            .unwrap()
            .entry(client)
            .or_default()
            .push(tx.clone());
        let writer = async {
            while let Some(bytes) = rx.recv().await {
                write.write_all(&frame(&bytes)).await?;
            }
            Ok(())
        };
        tokio::select! {
            r = self.read(client, &mut read, &tx) => r,
            r = writer => r,
        }
    }

    async fn read(
        &self,
        client: Key,
        read: &mut BufReader<OwnedReadHalf>,
        own: &Sender,
    ) -> io::Result<()> {
        loop {
            let mut bytes = message(read).await?;
            match bytes[0] {
                tag::PING => {
                    bytes[0] = tag::PONG;
                    own.send(bytes).ok();
                }
                tag::SEND | tag::SEND_BATCH if !self.quiet.load(Ordering::Relaxed) => {
                    // Both directions share one layout: tag, device, content.
                    bytes[0] += 2;
                    let to: Key = bytes[1..33].try_into().unwrap();
                    bytes[1..33].copy_from_slice(&client);
                    let clients = self.clients.lock().unwrap();
                    let mut open = clients.get(&to).into_iter().flatten().rev();
                    if let Some(to) = open.find(|at| !at.is_closed()) {
                        self.forwarded.fetch_add(1, Ordering::Relaxed);
                        to.send(bytes).ok();
                    }
                }
                _ => {}
            }
        }
    }
}

/// RFC 6455: base64 of the SHA-1 of the key and a fixed string.
fn accept(key: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let hash = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, input.as_bytes());
    let mut out = String::new();
    for part in hash.as_ref().chunks(3) {
        let bits = (0..3).fold(0, |n, i| n << 8 | usize::from(*part.get(i).unwrap_or(&0)));
        for i in 0..4 {
            out.push(if i <= part.len() {
                ALPHABET[bits >> (18 - 6 * i) & 63].into()
            } else {
                '='
            });
        }
    }
    out
}

/// One binary WebSocket message from the server.
fn frame(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0x82];
    if bytes.len() < 126 {
        out.push(bytes.len() as u8);
    } else {
        out.push(126);
        out.extend(u16::try_from(bytes.len()).unwrap().to_be_bytes());
    }
    out.extend(bytes);
    out
}

/// The next binary WebSocket message from a client. Those are masked.
async fn message(read: &mut BufReader<OwnedReadHalf>) -> io::Result<Vec<u8>> {
    loop {
        let kind = read.read_u8().await? & 15;
        let len = match read.read_u8().await? & 127 {
            126 => read.read_u16().await?.into(),
            127 => read.read_u64().await?,
            len => len.into(),
        };
        let mut mask = [0; 4];
        read.read_exact(&mut mask).await?;
        let mut bytes = vec![0; usize::try_from(len).unwrap()];
        read.read_exact(&mut bytes).await?;
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
        match kind {
            2 => return Ok(bytes),
            8 => return Err(io::ErrorKind::ConnectionAborted.into()),
            _ => {}
        }
    }
}
