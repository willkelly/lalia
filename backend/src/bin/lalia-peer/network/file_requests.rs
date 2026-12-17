//! Recheck the requester when dispatching a full-link transfer, even
//! before the next snapshot can retire links or refresh file permissions.
use super::*;
use iroh::endpoint::RecvStream;
use lalia::network_sync::{BlockRequest, FileRequest, Source};
use serde_json::json;

#[tokio::test]
async fn only_the_current_link_of_a_current_member_gets_files_and_blocks() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let alice = tmp.path().join("alice");
    let (a, b, admitted, _) = paused::profiles(tmp.path()).await?;
    let mut holder = paused::session(&alice, admitted.clone())?;
    holder.open_files();

    // Keep a second authenticated connection to the same endpoint alive.
    let (other, replacement) = tokio::join!(b.connect(a.addr(), transport::ALPN), async {
        a.accept().await.unwrap().await
    });
    let _other = other?;
    let replacement = replacement?;
    let mut requester = Routes::start(
        b.clone(),
        vec![a.addr()],
        admitted.genesis(),
        transport::CHAT_GENERATION,
    )?;
    let (tx, mut rx) = mpsc::channel(32);
    let (routes, online) = tokio::join!(paused::connect(&mut holder, &a, &b, tx), requester.next());
    let mut routes = routes?;
    let Some(network_routes::Event::Online { connection, .. }) = online else {
        panic!("expected a live requester");
    };
    let original = holder.links[&b.id()].connection.clone();
    let source = Source {
        endpoint: b.id(),
        connection: original.stable_id(),
    };

    let path = tmp.path().join("film.mp4");
    let contents = b"one private block";
    fs::write(&path, contents)?;
    let offer = json!({"op":"offer","chat":GENERAL_CHAT,"id":"film","path":path});
    assert_eq!(
        holder.file_command(Some(1), json!({"op":"file","action":offer})),
        (None, None)
    );
    loop {
        let update = attachments::Files::next(&mut holder.files).await;
        let (seq, error) = holder.file_update(update, &mut routes);
        assert_eq!(error, None);
        if let Some(seq) = seq {
            assert_eq!(seq, 1);
            break;
        }
    }
    let card = &holder.snapshot(None, None)?["files"][0];
    let event = hex::decode(card["id"].as_str().unwrap())?
        .try_into()
        .unwrap();
    let object = holder
        .general
        .as_ref()
        .unwrap()
        .channel
        .file(&event)
        .unwrap();
    let file = FileRequest {
        event,
        via: vec![b.id()],
        offset: 0,
    };
    let block = BlockRequest { event, index: 0 };

    let root = SigningKey::from_bytes(&fs::read(alice.join("network.root"))?.try_into().unwrap());
    let mut removed = (*admitted).clone();
    let account = admitted.local_grant(b.id()).unwrap().account;
    removed.roster = admitted.roster.remove(&root, account, &[]).unwrap();
    assert!(!removed.active(b.id()));

    // Run refusals first so a previous transfer cannot occupy a serving slot.
    for (directory, link, refusal) in [
        (admitted.clone(), &replacement, Some("replaced link")),
        (Arc::new(removed), &original, Some("removed member")),
        (admitted.clone(), &original, None),
    ] {
        let mut next_request = async |stream: &mut RecvStream| -> Result<Event> {
            loop {
                let mut byte = [0];
                let request = tokio::select! {
                    event = rx.recv() => event.expect("original link closed"),
                    result = stream.read(&mut byte) => panic!("response before dispatch: {result:?}"),
                };
                if matches!(request.action, Action::ChatFile(..) | Action::ChatBlock(..)) {
                    assert_eq!(request.source, source);
                    return Ok(request);
                }
                holder.sync(request, &mut routes)?;
            }
        };
        let mut download = file.open(&connection).await?;
        let download_request = next_request(&mut download).await?;
        assert!(matches!(&download_request.action, Action::ChatFile(r, _) if r == &file));
        let mut playback = block.open(&connection).await?;
        let playback_request = next_request(&mut playback).await?;
        assert!(matches!(&playback_request.action, Action::ChatBlock(r, _) if r == &block));

        // Both requests crossed the original link while Bob was a member.
        // Change only the dispatch-time view, keeping Alice's offer valid.
        holder.directory = directory;
        holder.links.get_mut(&b.id()).unwrap().connection = link.clone();
        assert!(link.close_reason().is_none());
        assert!(holder.can_watch());
        assert!(
            holder
                .general
                .as_ref()
                .unwrap()
                .file_allowed(&holder.directory, &event)
        );
        holder.sync(download_request, &mut routes)?;
        holder.sync(playback_request, &mut routes)?;
        if refusal.is_none() {
            // Both providers have been authorized, but neither task has
            // run yet on this single-threaded runtime. A name change must
            // not reset the download or the player's open block request.
            holder.apply(json!({"op":"set_self_name","seq":2,"name":"Host"}))?;
            let view = holder.snapshot(Some(2), None)?;
            assert_eq!(view["self_name_set"], "Host");
            assert_eq!(view["files"][0]["access"], "open");
        }
        let bytes = download.read_to_end(4096).await?;
        let proof = playback.read_to_end(4096).await?;
        if let Some(reason) = refusal {
            assert!(bytes.is_empty(), "served a file: {reason}");
            assert!(proof.is_empty(), "served a block: {reason}");
        } else {
            assert_eq!(
                lalia::blob::network::decode_block(&object, 0, &proof)?,
                contents
            );
            // A single Bao leaf needs only the size prefix for a download.
            let (size, body) = bytes.split_first_chunk::<8>().expect("missing file size");
            assert_eq!(u64::from_le_bytes(*size), u64::try_from(proof.len())?);
            assert_eq!(body, proof);
        }
        holder.directory = admitted.clone();
        holder.links.get_mut(&b.id()).unwrap().connection = original.clone();
    }
    Ok(())
}
