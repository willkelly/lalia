//! The endpoint of a node. iroh can close it for good without being asked. The
//! node then opens another one, and runs on offline until that stands. The
//! table is in section 7 of `doc/design/sync-3h.md`.
use std::sync::{Arc, Weak};

use iroh::Endpoint;
use iroh::protocol::Router;
use lalia_proto::sync::retry::Retry;

use super::Node;
use super::files::{Files, Give};
use super::profile::Relays;
use super::relays;
use crate::link_io::{Transport, router};
use crate::link_timer::LinkClock;
use crate::tasks::NodeTasks;

#[derive(Clone)]
pub(crate) struct Online {
    pub(super) endpoint: Endpoint,
    pub(super) router: Router,
    pub(crate) transport: Arc<dyn Transport>,
}

impl Online {
    pub(super) fn new(
        (endpoint, transport): (Endpoint, Arc<dyn Transport>),
        node: &Weak<Node>,
        files: Arc<Files>,
    ) -> Self {
        let router = router(endpoint.clone(), node, Give(files));
        Self {
            endpoint,
            router,
            transport,
        }
    }
}

/// Our own stop ends this task before it closes the endpoint. So nobody asked
/// for a close that is seen here.
pub(super) async fn keep(
    weak: Weak<Node>,
    clock: Arc<dyn LinkClock>,
    tasks: Arc<NodeTasks>,
    relays: Option<Arc<Relays>>,
) {
    let mut retry = Retry::default();
    loop {
        let Some(node) = weak.upgrade() else { return };
        let Some(online) = node.online() else { return };
        drop(node);
        let opener = online.transport.opener();
        let track = async {
            if let Some(relays) = &relays {
                relays::track(weak.clone(), &*clock, online.clone(), relays.clone()).await;
            }
            std::future::pending().await
        };
        tokio::select! {
            () = online.transport.closed() => {}
            () = track => {}
        }
        drop(online);
        tracing::warn!("the endpoint closed by itself");
        let Some(node) = weak.upgrade() else { return };
        node.online.lock().unwrap().take();
        // Nobody may think that the others still hear them.
        node.voice().lines.offline();
        drop(node);
        let new = loop {
            retry.fault(clock.now(), clock.jitter());
            if let Some(due) = retry.due() {
                clock.until(due).await;
            }
            retry.expire(clock.now());
            match tasks.network(opener.clone().open()).await {
                Ok(Ok(new)) => break new,
                Ok(Err(error)) => tracing::warn!(?error, "no other endpoint opened"),
                Err(error) => tracing::warn!(?error, "no other endpoint opened"),
            }
        };
        let Some(node) = weak.upgrade() else { return };
        // Before the driver can dial through it.
        if node.with_links(|links, _| links.online()).is_err() {
            return;
        }
        *node.online.lock().unwrap() = Some(Online::new(new, &weak, node.files.clone()));
        node.driver.wake.notify_one();
    }
}
