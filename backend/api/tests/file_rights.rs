//! Somebody who loses the right to a chat gets no more of its files, also in
//! the middle of one (`doc/design/files.md` 4). The Link stays, since the two
//! still share another chat.
use iroh_blobs::get::fsm::{self, ConnectedNext, RequestCounters};
use iroh_blobs::protocol::{ERR_PERMISSION, GetRequest, RequestType};
use lalia_api::api::*;
use lalia_node::link_io::Transport;
use lalia_node::sync::Node;
use lalia_proto::ids::{AudienceId, DeviceId};
use lalia_proto::link::State;
use tokio::runtime::Runtime;

/// More than the connection holds while nobody reads.
const SIZE: usize = 32 << 20;

/// Only a broken build takes this long.
const LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    let done = tokio::time::timeout(LIMIT, work).await;
    done.unwrap_or_else(|_| panic!("waited in vain: {what}"))
}

/// The start of an answer.
async fn get(conn: &iroh::endpoint::Connection, hash: iroh_blobs::Hash) -> fsm::AtBlobContent {
    let start = fsm::start(
        conn.clone(),
        GetRequest::blob(hash),
        RequestCounters::default(),
    );
    let connected = start.next().await.unwrap().next().await.unwrap();
    let ConnectedNext::StartRoot(root) = connected else {
        panic!("asked for one file");
    };
    root.next().next().await.expect("a member gets the file").0
}

fn framed(kind: RequestType, request: Vec<u8>, rest: &[u8]) -> Vec<u8> {
    let mut raw = postcard::to_stdvec(&kind).unwrap();
    raw.extend(request);
    raw.extend(rest);
    raw
}

/// The answer to one question must be the refusal and nothing else.
async fn is_refused(conn: &iroh::endpoint::Connection, what: &str, question: &[u8]) {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    // The refusal can come before all of it is out.
    send.write_all(question).await.ok();
    send.finish().ok();
    let answer = in_time(what, recv.read_to_end(1 << 16)).await;
    let refused = matches!(
        &answer,
        Err(iroh::endpoint::ReadToEndError::Read(
            iroh::endpoint::ReadError::Reset(code)
        )) if *code == ERR_PERMISSION
    );
    assert!(refused, "{what} was not refused: {answer:?}");
}

/// Until this device has heard that the other one may no longer read.
async fn hears_of_the_leaving(node: &Node, chat: AudienceId, reader: DeviceId) {
    let mut progress = node.watch_progress().unwrap();
    while node.trust().unwrap().rights(reader, chat).reads {
        progress.changed().await.unwrap();
    }
}

async fn sees_chat(session: u64, chat: &str) {
    let mut last = 0;
    loop {
        let frame = next_frame(session, last).await.unwrap().unwrap();
        last = frame.number;
        let mut known = frame.channels.channels.iter();
        if known.any(|known| known.id_hex == chat) {
            break;
        }
    }
}

#[derive(Clone, Copy)]
enum Leaving {
    /// The device that gets the file says itself that its person leaves.
    TheReader,
    /// Another device of that person says it, far from the one that gives. A
    /// third person passes it on.
    Afar,
}

#[test]
fn a_member_who_leaves_gets_no_more_of_a_copied_file() {
    leaves_in_the_middle(false, Leaving::TheReader);
}

#[test]
fn a_member_who_leaves_gets_no_more_of_a_file_in_its_place() {
    leaves_in_the_middle(true, Leaving::TheReader);
}

#[test]
fn a_member_who_leaves_afar_gets_no_more_of_a_copied_file() {
    leaves_in_the_middle(false, Leaving::Afar);
}

#[test]
fn a_member_who_leaves_afar_gets_no_more_of_a_file_in_its_place() {
    leaves_in_the_middle(true, Leaving::Afar);
}

fn leaves_in_the_middle(stays: bool, from: Leaving) {
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let a = founder.session_id;
    let join = |name: &str, member: Option<String>| {
        let network = export_join(a).unwrap();
        let request = prepare_join(sub(name), name.into(), member, network).unwrap();
        let join = admit_member_device(a, request).unwrap();
        open_joined_session(sub(name), join, true).unwrap()
    };
    let [b, c] = ["b", "c"].map(|name| join(name, None));
    connect_sessions(a, b.session_id).unwrap();
    connect_sessions(a, c.session_id).unwrap();
    let far = match from {
        Leaving::TheReader => None,
        Leaving::Afar => {
            let far = join("far", Some(b.member_id_hex.clone())).session_id;
            connect_sessions(c.session_id, far).unwrap();
            Some(far)
        }
    };
    let members = [&b, &c].map(|s| s.member_id_hex.clone());
    let chat = do_create_dm(a, members.to_vec()).unwrap().dm_id_hex;
    let giver = session_node(a).unwrap();
    giver.set_files_stay(stays);
    std::fs::write(sub("large.bin"), vec![7; SIZE]).unwrap();
    let file = choose_file(a, chat.clone(), sub("large.bin"), false)
        .unwrap()
        .unwrap();
    let hash: iroh_blobs::Hash = file.file.hash_hex.parse().unwrap();
    do_send_post(
        a,
        chat.clone(),
        "x".into(),
        String::new(),
        String::new(),
        None,
        looked(a, vec![file]).unwrap(),
    )
    .unwrap();

    Runtime::new().unwrap().block_on(async {
        let leaver = far.unwrap_or(b.session_id);
        in_time("the leaver knows the chat", sees_chat(leaver, &chat)).await;
        let node = session_node(b.session_id).unwrap();
        let reader = node.device_id();
        let linked = in_time("the giver has the Link", giver.files_linked(reader));
        linked.await.unwrap();
        let loaded = in_time("the giver knows its file", giver.files_loaded());
        loaded.await.unwrap();
        // One connection gives a few files only, so each question has its own.
        let dial = async || node.endpoint().files(giver.device_id()).await.unwrap();
        let conn = dial().await;
        let content = in_time("the file begins", get(&conn, hash)).await;
        let dm = chat.clone();
        tokio::task::spawn_blocking(move || do_leave_dm(leaver, dm).unwrap())
            .await
            .unwrap();
        let id = AudienceId::from_bytes(*hex::decode(&chat).unwrap().first_chunk().unwrap());
        let hears = hears_of_the_leaving(&giver, id, reader);
        in_time("the giver hears of the leaving", hears).await;
        if let Some(far) = far {
            let far = session_node(far).unwrap().device_id();
            let contact = giver.contact(far);
            assert_ne!(contact, State::Linked, "no news through the third person");
        }
        let question = postcard::to_stdvec(&GetRequest::blob(hash)).unwrap();
        let question = framed(RequestType::Get, question, &[]);
        is_refused(&dial().await, "a file after the leaving", &question).await;
        assert!(conn.close_reason().is_none(), "the Link is still there");
        let rest = in_time("the end of the file", content.concatenate_into_vec()).await;
        assert!(rest.is_err(), "got all of it");
    });
    for session in [Some(a), Some(b.session_id), Some(c.session_id), far] {
        session.map(close_session).transpose().unwrap();
    }
}

/// Another device may only get files from here. Whatever else it asks is
/// refused, and above all it can put nothing into our store.
#[test]
fn a_member_can_only_get_files() {
    use iroh_blobs::protocol::{ChunkRangesSeq, GetManyRequest, ObserveRequest, PushRequest};
    let dir = tempfile::tempdir().unwrap();
    let sub = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let founder = create_profile(sub("a"), "one".into(), true).unwrap();
    let (a, chat) = (founder.session_id, founder.default_chat_id_hex);
    let request = prepare_join(sub("b"), "two".into(), None, export_join(a).unwrap()).unwrap();
    let join = admit_member_device(a, request).unwrap();
    let b = open_joined_session(sub("b"), join, true)
        .unwrap()
        .session_id;
    connect_sessions(a, b).unwrap();
    // A copy, so the store of the giver is open and has something.
    std::fs::write(sub("sent.txt"), "sent").unwrap();
    let file = choose_file(a, chat.clone(), sub("sent.txt"), false)
        .unwrap()
        .unwrap();
    let sent: iroh_blobs::Hash = file.file.hash_hex.parse().unwrap();
    do_send_post(
        a,
        chat,
        "x".into(),
        String::new(),
        String::new(),
        None,
        looked(a, vec![file]).unwrap(),
    )
    .unwrap();

    let pushed = b"nobody asked for this";
    let hash = iroh_blobs::Hash::new(pushed);
    let push = PushRequest::new(hash, ChunkRangesSeq::root());
    // As the library sends it: its length in front, then the size and the
    // bytes, which are one group.
    let push = postcard::to_stdvec(&postcard::to_stdvec(&push).unwrap()).unwrap();
    let body = [&(pushed.len() as u64).to_le_bytes(), &pushed[..]].concat();
    let many = GetManyRequest::new(vec![sent], ChunkRangesSeq::root());
    let many = postcard::to_stdvec(&many).unwrap();
    let observe = postcard::to_stdvec(&ObserveRequest::new(sent)).unwrap();
    let questions = [
        ("push", framed(RequestType::Push, push, &body)),
        ("get many", framed(RequestType::GetMany, many, &[])),
        ("observe", framed(RequestType::Observe, observe, &[])),
    ];
    let giver = session_node(a).unwrap();
    let asker = session_node(b).unwrap();
    Runtime::new().unwrap().block_on(async {
        let dial = async || asker.endpoint().files(giver.device_id()).await.unwrap();
        let linked = in_time(
            "the giver has the Link",
            giver.files_linked(asker.device_id()),
        );
        linked.await.unwrap();
        let loaded = in_time("the giver knows its file", giver.files_loaded());
        loaded.await.unwrap();
        // This one may get files, or a refusal below would say nothing.
        in_time("the file begins", get(&dial().await, sent)).await;
        for (what, question) in questions {
            is_refused(&dial().await, what, &question).await;
            let held = giver.files_in_store().await.unwrap();
            assert!(
                !held.iter().any(|(h, _)| h.as_bytes() == hash.as_bytes()),
                "a {what} was stored"
            );
        }
    });
    close_session(a).unwrap();
    close_session(b).unwrap();
}
