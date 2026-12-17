//! Interpose on both loopback connections so we can withhold both reply
//! responses while the real session writers have retries queued behind them.

use super::*;
use iroh::endpoint::SendStream;
use lalia::{Envelope, MAX_ENVELOPE};

async fn take(conn: &Connection) -> (SendStream, Envelope) {
    let (answer, mut request) = conn.accept_bi().await.unwrap();
    let bytes = request.read_to_end(MAX_ENVELOPE).await.unwrap();
    (answer, serde_json::from_slice(&bytes).unwrap())
}

async fn accept(mut stream: SendStream) {
    stream
        .write_all(&serde_json::to_vec(&Ack::ACCEPTED).unwrap())
        .await
        .unwrap();
    stream.finish().unwrap();
}

// Read *both* requests before sending either on. In particular, neither
// recovery can depend on the other side having answered the blocked head.
async fn parents(
    a: &Connection,
    b: &Connection,
    expected: Option<&[Envelope; 2]>,
) -> [Envelope; 2] {
    let ((mut left, pa), (mut right, pb)) = tokio::join!(take(a), take(b));
    let posts = [pa, pb];
    if let Some(original) = expected {
        assert_eq!(&posts, original);
    } else {
        assert_eq!(posts[0].text, "left");
        assert_eq!(posts[1].text, "right");
    }
    let receipts = tokio::try_join!(
        transport::exchange(b, &posts[0]),
        transport::exchange(a, &posts[1]),
    )
    .unwrap();
    assert_eq!(receipts, (Ack::ACCEPTED, Ack::ACCEPTED));
    if expected.is_none() {
        // Both copies are durable. Lose just the two return legs.
        left.reset(1u32.into()).unwrap();
        right.reset(1u32.into()).unwrap();
    } else {
        tokio::join!(accept(left), accept(right));
    }
    posts
}

async fn crossing() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let mut ends = [
        (local(left.path()).await, left.path()),
        (local(right.path()).await, right.path()),
    ];
    ends.sort_by_key(|(endpoint, _)| endpoint.id());
    let [(a, dir_a), (b, dir_b)] = ends;
    // Each peer sees the real identity of its counterpart. The two extra
    // loopback endpoints use the same temporary profiles, so forwarded
    // frames need no rewriting, including author-qualified reply IDs.
    let via_a = local(dir_a).await;
    let via_b = local(dir_b).await;
    let ab = pair(&a, &via_b);
    let ba = pair(&b, &via_a);
    let target = b.addr();
    let open = |dir: &Path, local: &Endpoint, remote: &Endpoint| {
        Paired::open(
            &dir.join("chat"),
            Peer::new(local.id().to_string(), remote.id().to_string()),
        )
        .unwrap()
    };
    let da = open(dir_a, &a, &b);
    let db = open(dir_b, &b, &a);
    let (mut input_a, read_a) = tokio::io::duplex(1024);
    let (mut input_b, read_b) = tokio::io::duplex(1024);
    let (tx_a, mut rx_a) = mpsc::unbounded_channel();
    let (tx_b, mut rx_b) = mpsc::unbounded_channel();
    let exercise = async move {
        let a = via_b.accept().await.unwrap().await.unwrap();
        let b = via_a.connect(target, transport::ALPN).await.unwrap();
        identify(&a, read_boot(&b).await.unwrap()).await.unwrap();
        for (input, text) in [(&mut input_a, "left"), (&mut input_b, "right")] {
            line(
                input,
                json!({"op":"submit","chat":"#dev","id":"p","text":text}),
            )
            .await;
        }
        let original = parents(&a, &b, None).await;
        for (input, rx) in [(&mut input_a, &mut rx_a), (&mut input_b, &mut rx_b)] {
            let view = until(rx, |s| s["rows"][0]["status"] == "unconfirmed").await;
            assert_eq!(view["rows"][1]["status"], "received");
            line(
                input,
                json!({"op":"submit","chat":"#dev","id":"r","text":"reply",
                              "reply":view["rows"][1]["id"]}),
            )
            .await;
        }
        let ((left, ra), (right, rb)) = tokio::join!(take(&a), take(&b));
        assert_eq!((ra.id.as_str(), rb.id.as_str()), ("r", "r"));
        for (input, rx) in [(&mut input_a, &mut rx_a), (&mut input_b, &mut rx_b)] {
            line(input, json!({"op":"retry","chat":"#dev","id":"p"})).await;
            let view = until(rx, |s| s["rows"][0]["attempt"] == 2).await;
            assert_eq!(view["rows"][0]["status"], "sending");
            assert_eq!(view["rows"][2]["status"], "sending");
        }
        // The ordinary queues are now [reply awaiting ack, manual retry].
        // Withhold both acks until both independent replays have crossed.
        let (replies, _) = tokio::join!(
            async { tokio::try_join!(transport::exchange(&b, &ra), transport::exchange(&a, &rb)) },
            parents(&a, &b, Some(&original)),
        );
        assert_eq!(replies.unwrap(), (Ack::ACCEPTED, Ack::ACCEPTED));
        tokio::join!(accept(left), accept(right));
        // Only now can the ordinary writers drain the stale retries.
        parents(&a, &b, Some(&original)).await;
        for rx in [&mut rx_a, &mut rx_b] {
            let view = until(rx, |s| s["rows"][2]["status"] == "sent").await;
            let rows = view["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 4);
            assert_eq!(rows[0]["status"], "sent");
            assert_eq!(rows[0]["attempt"], 3);
            assert_eq!(rows[2]["attempt"], 1);
            assert_eq!(rows[3]["reply"], "p");
            assert_eq!(rows[3]["status"], "received");
        }
        drop((input_a, input_b));
        Ok(())
    };
    tokio::try_join!(
        run(
            dir_a,
            a,
            ab,
            da,
            reqwest::RequestBuilder::send,
            BufReader::new(read_a),
            move |s| {
                tx_a.send(s).ok();
                Ok(())
            }
        ),
        run(
            dir_b,
            b,
            ba,
            db,
            reqwest::RequestBuilder::send,
            BufReader::new(read_b),
            move |s| {
                tx_b.send(s).ok();
                Ok(())
            }
        ),
        exercise,
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crossed_replies_recover_before_either_ordinary_writer_can_advance() {
    socket_test(crossing()).await;
}
