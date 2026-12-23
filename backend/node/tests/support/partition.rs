//! Two in-memory ports. QUIC owns all connection state. Neither endpoint
//! learns that the test stopped delivering packets or started again.
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use iroh::endpoint::transports::{
    CustomEndpoint, CustomSender, CustomTransport, RecvInfo, Transmit,
};
use iroh::{EndpointAddr, EndpointId, TransportAddr};
use iroh_base::CustomAddr;
use n0_watcher::Watchable;
use tokio::sync::mpsc;

#[derive(Debug, Default, Clone)]
pub struct Partition(Arc<AtomicBool>);

impl Partition {
    pub fn set(&self, blocked: bool) {
        self.0.store(blocked, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub struct Port {
    address: CustomAddr,
    remote: CustomAddr,
    local: Watchable<Vec<CustomAddr>>,
    blocked: Partition,
    tx: mpsc::Sender<Vec<u8>>,
    rx: Mutex<mpsc::Receiver<Vec<u8>>>,
}

pub fn pair() -> (Partition, Arc<Port>, Arc<Port>) {
    let cut = Partition::default();
    let (to_a, a) = mpsc::channel(256);
    let (to_b, b) = mpsc::channel(256);
    let port = |id: u8, tx, rx| {
        let address = CustomAddr::from_parts(0x20, &[id]);
        Arc::new(Port {
            local: Watchable::new(vec![address.clone()]),
            address,
            remote: CustomAddr::from_parts(0x20, &[3 - id]),
            blocked: cut.clone(),
            tx,
            rx: Mutex::new(rx),
        })
    };
    (cut.clone(), port(1, to_b, a), port(2, to_a, b))
}

impl Port {
    pub fn addr(&self, id: EndpointId) -> EndpointAddr {
        EndpointAddr::from_parts(id, [TransportAddr::Custom(self.address.clone())])
    }

    pub fn configure(
        self: &Arc<Self>,
        builder: iroh::endpoint::Builder,
    ) -> iroh::endpoint::Builder {
        builder
            .clear_ip_transports()
            .clear_relay_transports()
            .add_custom_transport(Arc::new(Transport(self.clone())))
    }
}

#[derive(Debug)]
struct Transport(Arc<Port>);

impl CustomTransport for Transport {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        Ok(Box::new(Self(self.0.clone())))
    }
}

impl CustomSender for Port {
    fn is_valid_send_addr(&self, dst: &CustomAddr) -> bool {
        dst == &self.remote
    }

    fn poll_send(
        &self,
        _: &mut Context<'_>,
        dst: &CustomAddr,
        _: Option<&CustomAddr>,
        tx: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        assert_eq!(dst, &self.remote);
        if !self.blocked.0.load(Ordering::SeqCst) {
            for packet in tx
                .contents
                .chunks(tx.segment_size.unwrap_or(tx.contents.len()))
            {
                // Like a datagram socket, the port drops excess packets.
                drop(self.tx.try_send(packet.to_vec()));
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl CustomEndpoint for Transport {
    fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
        self.0.local.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        self.0.clone()
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        bufs: &mut [io::IoSliceMut<'_>],
        meta: &mut [noq_udp::RecvMeta],
        info: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        let packet = ready!(self.0.rx.lock().unwrap().poll_recv(cx))
            .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
        let len = packet.len();
        bufs[0][..len].copy_from_slice(&packet);
        meta[0].len = len;
        meta[0].stride = len;
        info[0] = RecvInfo::new(self.0.remote.clone(), Some(self.0.address.clone()));
        Poll::Ready(Ok(1))
    }
}
