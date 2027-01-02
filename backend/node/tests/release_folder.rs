//! A plain folder of releases that a person chose: doc/design/release-key.md, section 6.
//! The server is a few lines on this computer, which keep what they were asked.
use lalia_node::service_client::{Body, read_folder};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// Nothing here waits that long. Only the silent server is meant to use up its time.
const LONG: Duration = Duration::from_secs(60);
const SHORT: Duration = Duration::from_millis(200);
const LARGEST: usize = 64 << 10;

fn whole(body: &[u8]) -> Vec<u8> {
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
    [head.as_bytes(), body].concat()
}

/// Gives the answers in order, one for each connection. An empty one is silence, and a cut
/// one ends with the connection.
async fn server(answers: Vec<Vec<u8>>) -> (String, mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/a/fork", listener.local_addr().unwrap());
    let (tx, asked) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut silent = Vec::new();
        for answer in answers {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut question = Vec::new();
            while !question.ends_with(b"\r\n\r\n") {
                assert_ne!(stream.read_buf(&mut question).await.unwrap(), 0);
            }
            tx.send(String::from_utf8(question).unwrap()).unwrap();
            if answer.is_empty() {
                silent.push(stream);
            } else {
                // Who reads too little closes early.
                stream.write_all(&answer).await.ok();
                stream.shutdown().await.ok();
            }
        }
        std::future::pending::<()>().await;
    });
    (address, asked)
}

async fn all(mut body: Body) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(more) = body.next().await? {
        bytes.extend(more);
    }
    Ok(bytes)
}

/// The whole question, so that nothing can join it unseen: no device, pass, cookie or version.
fn question(address: &str, file: &str) -> String {
    let (host, folder) = address[7..].split_once('/').unwrap();
    format!("GET /{folder}/{file} HTTP/1.1\r\naccept: */*\r\nhost: {host}\r\n\r\n")
}

#[tokio::test]
async fn a_folder_hears_only_the_names_of_two_files() {
    let (address, mut asked) = server(vec![whole(b"the release"), whole(b"the update")]).await;
    let download = read_folder(&address, LONG).await.unwrap();
    assert_eq!(download.release, b"the release");
    let body = download.get([0xab; 32]).await.unwrap();
    assert_eq!(all(body).await.unwrap(), b"the update");
    let file = format!("{}-update", "ab".repeat(32));
    for name in ["release.txt", &file] {
        assert_eq!(asked.recv().await.unwrap(), question(&address, name));
    }
}

#[tokio::test]
async fn a_folder_that_does_not_answer_well_is_asked_once() {
    let moved = b"HTTP/1.1 302 Found\r\nLocation: /b\r\nContent-Length: 0\r\n\r\n".to_vec();
    let missing = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec();
    let mut cut = whole(b"the release");
    cut.pop();
    let larger = whole(&[b'a'; LARGEST + 1]);
    for (name, answer, patience) in [
        ("moved", moved, LONG),
        ("missing", missing, LONG),
        ("cut", cut, LONG),
        ("larger", larger, LONG),
        ("silent", vec![], SHORT),
    ] {
        let (address, mut asked) = server(vec![answer, whole(b"a second answer")]).await;
        assert!(read_folder(&address, patience).await.is_err(), "{name}");
        let first = asked.recv().await.unwrap();
        assert_eq!(first, question(&address, "release.txt"), "{name}");
        assert!(asked.try_recv().is_err(), "{name}");
    }
    let largest = vec![b'a'; LARGEST];
    let (address, _asked) = server(vec![whole(&largest)]).await;
    let download = read_folder(&address, LONG).await.unwrap();
    assert!(download.release == largest);
}

#[tokio::test]
async fn an_update_that_is_moved_or_cut_is_no_update() {
    let moved = b"HTTP/1.1 301 Moved\r\nLocation: /b\r\nContent-Length: 0\r\n\r\n".to_vec();
    let mut cut = whole(b"the update");
    cut.pop();
    for answer in [moved, cut] {
        let (address, mut asked) = server(vec![whole(b"r"), answer, whole(b"second")]).await;
        let download = read_folder(&address, LONG).await.unwrap();
        let got = match download.get([1; 32]).await {
            Ok(body) => all(body).await,
            Err(why) => Err(why),
        };
        assert!(got.is_err());
        for _ in 0..2 {
            asked.recv().await.unwrap();
        }
        assert!(asked.try_recv().is_err());
    }
}
