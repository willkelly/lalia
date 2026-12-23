//! Two copies on one machine know only each other's port.
#[path = "../../test_common.rs"]
#[allow(dead_code)]
mod test_common;

use std::net::{Ipv4Addr, UdpSocket};
use std::sync::Arc;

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
    member.open(writer, reach, Some(roster)).await.unwrap()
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
            posted_time_ms: 1_000,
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
                WindowRow::Damaged { .. } => None,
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
    let local = |port, peers| Reach::Local {
        port: Some(port),
        peers,
    };
    // The first peer port has no copy behind it: a dial tries them all.
    let a = open(dir.path(), 1, local(one, vec![9, two]), roster.clone()).await;
    let b = open(dir.path(), 2, local(two, vec![9, one]), roster).await;
    post(&a, chat, "from the first").await;
    post(&b, chat, "from the second").await;
    for node in [&a, &b] {
        shows(node, chat, ["from the first", "from the second"]).await;
    }
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}
