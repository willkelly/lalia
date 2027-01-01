//! One authenticated connection per server. Its reader and writer carry
//! whole states independently. No QUIC operation runs in the voice driver.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use bytes::Bytes;
use iroh::endpoint::{Connection, RecvStream};
use iroh::{Endpoint, EndpointAddr};
use lalia_forward::{control, header, picture};
use lalia_proto::live::forward::{ALPN, Carries, Media, Opener, Source, Tells};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio_util::task::AbortOnDropHandle;

use super::{Event, Input};

#[derive(Clone)]
pub(super) struct Receiving {
    pub source: Source,
    pub epoch: u64,
    pub opener: Arc<Mutex<Opener>>,
}

pub(super) struct Session {
    pub serial: u64,
    pub socket: Option<Connection>,
    pub declaration: watch::Sender<(u64, Tells)>,
    pub receiving: watch::Sender<Option<Receiving>>,
    _job: AbortOnDropHandle<()>,
}

impl Session {
    pub fn accepts(&self, media: Media) -> bool {
        self.receiving
            .borrow()
            .as_ref()
            .is_some_and(|r| r.source == media.source && r.epoch == media.epoch)
    }
    pub fn new(
        endpoint: Endpoint,
        addr: EndpointAddr,
        host: Option<String>,
        serial: u64,
        tx: mpsc::Sender<Input>,
    ) -> Self {
        let (declaration, wanted) = watch::channel((1, Tells::default()));
        let (receiving, keys) = watch::channel(None);
        let job = tokio::spawn(async move {
            let result = run(endpoint, addr, host, wanted, keys, serial, &tx).await;
            if let Err(error) = result {
                tracing::debug!(%error,"forwarding connection ended");
            }
            tx.send(Input(serial, Event::Down)).await.ok();
        });
        Self {
            serial,
            socket: None,
            declaration,
            receiving,
            _job: AbortOnDropHandle::new(job),
        }
    }

    pub fn tell(&self, tells: Tells) {
        self.declaration.send_if_modified(|(number, old)| {
            if *old == tells {
                return false;
            }
            *number += 1;
            *old = tells;
            true
        });
    }
}

struct Connected(Connection);
impl Drop for Connected {
    fn drop(&mut self) {
        self.0.close(0u32.into(), b"finished");
    }
}

async fn run(
    endpoint: Endpoint,
    mut addr: EndpointAddr,
    host: Option<String>,
    mut wanted: watch::Receiver<(u64, Tells)>,
    keys: watch::Receiver<Option<Receiving>>,
    serial: u64,
    tx: &mpsc::Sender<Input>,
) -> Result<()> {
    if let Some(host) = host {
        let mut found = false;
        for ip in tokio::net::lookup_host((host.as_str(), 443)).await? {
            addr = addr.with_ip_addr(ip);
            found = true;
        }
        ensure!(found, "no address for call server");
    }
    let connected = Connected(endpoint.connect(addr, ALPN).await?);
    let socket = &connected.0;
    let (mut send, mut recv) = socket.open_bi().await?;
    send.write_all(&Tells::default().encode(1)?).await?;
    let first = Carries::decode(&control(&mut recv).await?)?;
    ensure!(
        first.number == 1 && first.takes.is_empty() && first.gives.is_empty(),
        "unexpected first forwarder answer"
    );
    tx.send(Input(serial, Event::Up(socket.clone()))).await.ok();
    let write = async {
        loop {
            wanted.changed().await?;
            let raw = {
                let (n, tells) = &*wanted.borrow_and_update();
                tells.encode(*n)?
            };
            send.write_all(&raw).await?;
        }
    };
    let read = async {
        loop {
            let report = Carries::decode(&control(&mut recv).await?)?;
            if tx.send(Input(serial, Event::Report(report))).await.is_err() {
                return Ok(());
            }
        }
    };
    let pictures = async {
        let mut groups = JoinSet::new();
        let mut open = VecDeque::<AbortHandle>::new();
        loop {
            tokio::select! {
                Some(done)=groups.join_next()=>{
                    if let Err(error) = done && !error.is_cancelled() {
                        return Err(error.into());
                    }
                }
                recv=socket.accept_uni()=>{
                    let recv=recv?;
                    // Several groups can beat their keys here. Even if
                    // those keys never arrive, accept the next group.
                    open.retain(|task| !task.is_finished());
                    if open.len() == 4 && let Some(old) = open.pop_front() {
                        old.abort();
                    }
                    let keys=keys.clone();
                    let tx=tx.clone();
                    open.push_back(groups.spawn(async move {
                        // The decoder can drop an older or duplicate group at any time.
                        group(recv,keys,serial,tx).await.ok();
                    }));
                }
            }
        }
    };
    let sound = async {
        loop {
            let packet = socket.read_datagram().await?;
            if let Some((media, body)) = Media::split(&packet)
                && media.group == 0
            {
                if media.source.route.stream == 0 {
                    if packet.len() <= 190 {
                        tx.try_send(Input(serial, Event::Voice(media, body.to_vec())))
                            .ok();
                    }
                    continue;
                }
                if let Some(active) = keys.borrow().as_ref()
                    && let Some(raw) =
                        active
                            .opener
                            .lock()
                            .unwrap()
                            .open(media, 0, &mut body.to_vec())
                {
                    tx.try_send(Input(
                        serial,
                        Event::Sound(media, Bytes::copy_from_slice(raw)),
                    ))
                    .ok();
                }
            }
        }
    };
    tokio::select! {
        result=write=>result,
        result=read=>result,
        result=pictures=>result,
        result=sound=>result,
        _=socket.closed()=>Ok(()),
    }
}

async fn group(
    mut recv: RecvStream,
    mut keys: watch::Receiver<Option<Receiving>>,
    serial: u64,
    tx: mpsc::Sender<Input>,
) -> Result<()> {
    let media = header(&mut recv).await?;
    // An early stream waits in QUIC's bounded receive window until the
    // Link delivers its keys and the server confirms the pair.
    let active = keys
        .wait_for(|k| {
            k.as_ref()
                .is_some_and(|k| k.source != media.source || k.epoch >= media.epoch)
        })
        .await?
        .clone();
    let active = active.unwrap();
    ensure!(active.source == media.source && active.epoch == media.epoch);
    let mut first = tokio::select! {
        _ = keys.changed() => return Ok(()),
        first = picture(&mut recv) => first?,
    };
    let plain = active
        .opener
        .lock()
        .unwrap()
        .open(media, 0, &mut first[4..])
        .ok_or_else(|| anyhow::anyhow!("invalid first picture"))?;
    // Only an authenticated first picture may advance Watch's newest
    // group. Report it even when the direct copy won the decoder race.
    let (mut out, rest) = tokio::io::duplex(64 * 1024);
    let reader = Box::new(std::io::Cursor::new(Bytes::copy_from_slice(plain)).chain(rest));
    if tx
        .send(Input(serial, Event::Opened(media, reader)))
        .await
        .is_err()
    {
        return Ok(());
    }
    let copy = async {
        for position in 1.. {
            let mut packet = picture(&mut recv).await?;
            let plain = active
                .opener
                .lock()
                .unwrap()
                .open(media, position, &mut packet[4..])
                .ok_or_else(|| anyhow::anyhow!("invalid picture"))?;
            out.write_all(plain).await?;
        }
        Ok(())
    };
    tokio::select! {
        _=keys.changed()=>Ok(()),
        result=copy=>result,
    }
}
