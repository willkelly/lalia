//! Somebody who loses the right to a chat gets no more of its files, also in
//! the middle of one (`doc/design/files.md` 4). The Link stays, since the two
//! still share another chat.
use iroh_blobs::get::fsm::{self, ConnectedNext, RequestCounters};
use iroh_blobs::protocol::GetRequest;
use lalia_api::api::*;
use lalia_node::link_io::Transport;
use tokio::runtime::Runtime;

/// More than the connection holds while nobody reads.
const SIZE: usize = 32 << 20;

/// The start of an answer, or nothing if the other side refuses.
async fn ask(
    conn: &iroh::endpoint::Connection,
    hash: iroh_blobs::Hash,
) -> Option<fsm::AtBlobContent> {
    let start = fsm::start(
        conn.clone(),
        GetRequest::blob(hash),
        RequestCounters::default(),
    );
    let ConnectedNext::StartRoot(root) = start.next().await.ok()?.next().await.ok()? else {
        panic!("asked for one file");
    };
    Some(root.next().next().await.ok()?.0)
}

#[test]
fn a_member_who_leaves_gets_no_more_of_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let [b, c] = ["b", "c"].map(|name| {
        let request = prepare_join(sub(name), name.into(), None, export_join(a).unwrap()).unwrap();
        let join = admit_member_device(a, request).unwrap();
        let session = open_joined_session(sub(name), join, true).unwrap();
        connect_sessions(a, session.session_id).unwrap();
        session
    });
    let members = [&b, &c].map(|s| s.member_id_hex.clone());
    let chat = do_create_dm(a, members.to_vec()).unwrap().dm_id_hex;
    std::fs::write(sub("large.bin"), vec![7; SIZE]).unwrap();
    let file = do_add_draft_file(a, chat.clone(), sub("large.bin"), false)
        .unwrap()
        .unwrap()
        .file;
    let hash: iroh_blobs::Hash = file.hash_hex.parse().unwrap();
    do_send_post(a, chat.clone(), "x".into(), String::new(), None, vec![file]).unwrap();

    Runtime::new().unwrap().block_on(async {
        let mut last = 0;
        loop {
            let frame = next_frame(b.session_id, last).await.unwrap().unwrap();
            last = frame.number;
            if frame
                .channels
                .channels
                .iter()
                .any(|known| known.id_hex == chat)
            {
                break;
            }
        }
        let node = session_node(b.session_id).unwrap();
        let giver = session_node(a).unwrap().device_id();
        // One connection gives a few files only, so each question has its own.
        let dial = async || node.endpoint().files(giver).await.unwrap();
        // The other side can have the row, but not yet the news of our Link.
        let (conn, content) = loop {
            let conn = dial().await;
            if let Some(content) = ask(&conn, hash).await {
                break (conn, content);
            }
        };
        let (id, dm) = (b.session_id, chat.clone());
        tokio::task::spawn_blocking(move || do_leave_dm(id, dm).unwrap())
            .await
            .unwrap();
        // The other side has heard of it when it refuses a new question.
        while ask(&dial().await, hash).await.is_some() {}
        assert!(conn.close_reason().is_none(), "the Link is still there");
        let rest = content.concatenate_into_vec().await;
        assert!(rest.is_err(), "got all of it");
    });
    for session in [a, b.session_id, c.session_id] {
        close_session(session).unwrap();
    }
}
