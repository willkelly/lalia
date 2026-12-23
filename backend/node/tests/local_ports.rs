//! Two copies on one machine know only each other's port.
#[path = "../../test_common.rs"]
#[allow(dead_code)]
mod test_common;

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;

use iroh::endpoint::{QuicTransportConfig, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, SecretKey};
use lalia_node::sync::Node;
use lalia_node::sync::profile::{Member, Reach, Writer};
use lalia_node::{
    ChatCommand, ChatFeature, CommandOutcome, CommandRequest, ItemRowView, WindowRow,
};
use lalia_proto::ids::{AudienceId, NetworkId};
use lalia_proto::roster::{AudienceKind, Role};
use lalia_proto::wire::SignedEnvelope;
use test_common::*;

const SERVICE: u8 = 250;

fn network() -> NetworkId {
    NetworkId::from_bytes([7; 32])
}

async fn open(dir: &std::path::Path, seed: u8, reach: Reach, roster: SignedEnvelope) -> Arc<Node> {
    let member = Member {
        network: network(),
        service: seed_dev(SERVICE),
        signing: seed_sk(seed),
        encryption: seed_enc(seed),
    };
    let writer = Writer::acquire(&dir.join(format!("{seed}.sqlite3"))).unwrap();
    member
        .open(
            writer,
            reach,
            Some(roster),
            Arc::new(lalia_node::SystemClock),
        )
        .await
        .unwrap()
}

async fn post(node: &Node, chat: AudienceId, text: &str) {
    let answer = node.command::<ChatFeature>(CommandRequest {
        chat,
        action_id: text.into(),
        base_nr: None,
        base_fingerprint: None,
        explicit_event_id: None,
        command: ChatCommand::Post {
            text: text.into(),
            reply_to: None,
            requested_ms: None,
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            bridge_author: None,
        },
    });
    let answer = answer.await.unwrap();
    assert!(matches!(answer, CommandOutcome::Done { .. }), "{answer:?}");
}

async fn shows(node: &Node, chat: AudienceId, texts: [&str; 2]) {
    let mut state = node.watch_state();
    loop {
        let page = node.window::<ChatFeature>(chat, None, 10).unwrap();
        let mut shown: Vec<_> = (page.rows.iter())
            .filter_map(|row| match row {
                WindowRow::Item {
                    view: ItemRowView { text, .. },
                    ..
                } => text.as_deref(),
                WindowRow::NotShown { .. } => None,
            })
            .collect();
        shown.sort_unstable();
        if shown == texts {
            return;
        }
        state.changed().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copies_reach_each_other_by_port() {
    let dir = tempfile::tempdir().unwrap();
    let chat = seed_aud(1);
    let roster = TestRosterBuilder::new(network(), SERVICE)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .member(2, Role::Member, true)
        .device(2, 2, true)
        .audience(chat, AudienceKind::Channel, &[1, 2])
        .sign();
    // Both are held at once, so they differ.
    let sockets = [0; 2].map(|_| UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
    let [one, two] = sockets.map(|socket| socket.local_addr().unwrap().port());
    let local = |port, peers: [u16; 2]| Reach::Local {
        port: Some(port),
        peers: peers
            .map(|port| SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
            .into(),
    };
    // The first peer port has no copy behind it: a dial tries them all.
    let a = open(dir.path(), 1, local(one, [9, two]), roster.clone()).await;
    let b = open(dir.path(), 2, local(two, [9, one]), roster).await;
    post(&a, chat, "from the first").await;
    post(&b, chat, "from the second").await;
    for node in [&a, &b] {
        shows(node, chat, ["from the first", "from the second"]).await;
    }
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

/// Both the node and a call of the app wait for the lock here. If packets
/// were read on a thread of either, connections would time out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn packets_do_not_wait_for_a_commit() {
    let dir = tempfile::tempdir().unwrap();
    let roster = TestRosterBuilder::new(network(), SERVICE)
        .version(1)
        .member(1, Role::Founder, true)
        .device(1, 1, true)
        .sign();
    let reach = Reach::Local {
        port: Some(0),
        peers: Vec::new(),
    };
    let app = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let path = dir.path().to_owned();
    let node = app.spawn(async move { open(&path, 1, reach, roster).await });
    let node = node.await.unwrap();
    let limit = QuicTransportConfig::builder()
        .max_idle_timeout(Some(VarInt::from_u32(5_000).into()))
        .build();
    let caller = Endpoint::builder(presets::Minimal)
        .transport_config(limit)
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .secret_key(SecretKey::from_bytes(&[9; 32]))
        .bind()
        .await
        .unwrap();
    let [addr] = node.endpoint().bound_sockets()[..] else {
        panic!("one address")
    };
    let addr = EndpointAddr::new(node.endpoint().id()).with_ip_addr(addr);
    let (locked, ready) = tokio::sync::oneshot::channel();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let held = node.clone();
    let commit = std::thread::spawn(move || {
        held.while_locked(|| {
            locked.send(()).unwrap();
            wait.recv().ok();
        });
    });
    ready.await.unwrap();
    let (waiting, ready) = tokio::sync::oneshot::channel();
    let asked = node.clone();
    let call = app.spawn(async move {
        waiting.send(()).unwrap();
        asked.while_locked(|| {});
    });
    ready.await.unwrap();
    let mut calls = Vec::new();
    let mut missed = None;
    for _ in 0..4 {
        match caller
            .connect(addr.clone(), lalia_node::link_io::ALPN)
            .await
        {
            Ok(call) => calls.push(call),
            Err(error) => missed = Some(error),
        }
    }
    drop(done);
    commit.join().unwrap();
    call.await.unwrap();
    assert!(missed.is_none(), "after {} calls: {missed:?}", calls.len());
    caller.close().await;
    node.shutdown().await.unwrap();
    app.shutdown_background();
}
