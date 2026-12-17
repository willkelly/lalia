//! One bidirectional stream per message on a persistent connection.
//! Each direction carries one bounded JSON value (envelope or ack), then FIN.

use std::io::{self, Error, ErrorKind};

use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{ConnectError, ConnectOptions, Connection, ReadToEndError, RecvStream, SendStream},
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{Ack, Frame, MAX_ENVELOPE};

// Compile the upgrade fixture from the same sources. A Cargo feature would
// also change the protocol of ordinary `--all-features` builds.
const CHAT: (&[u8], u32) = if option_env!("LALIA_TEST_NEXT_CHAT").is_some() {
    (b"lalia/chat/2", 2)
} else {
    (b"lalia/chat", 1)
};
pub const ALPN: &[u8] = CHAT.0;
pub const CHAT_GENERATION: u32 = CHAT.1;
pub const TEXT_ALPN: &[u8] = b"lalia/text";

/// Iroh chooses the first common protocol in the listener's order.
pub fn alpns() -> Vec<Vec<u8>> {
    vec![ALPN.to_vec(), TEXT_ALPN.to_vec()]
}

pub fn is_chat_alpn(alpn: &[u8]) -> bool {
    matches!(alpn, ALPN | TEXT_ALPN)
}

/// Offer both protocols in one handshake. Use the authenticated
/// `Connection::alpn()` to select the session's wire format.
pub async fn connect(
    endpoint: &Endpoint,
    target: EndpointAddr,
) -> Result<Connection, ConnectError> {
    let options = ConnectOptions::new().with_additional_alpns(vec![TEXT_ALPN.to_vec()]);
    let connecting = endpoint.connect_with_opts(target, ALPN, options).await?;
    Ok(connecting.await?)
}

fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; MAX_ENVELOPE];
    encode_into(value, &mut bytes)?;
    Ok(bytes)
}

fn encode_into(value: &impl Serialize, bytes: &mut Vec<u8>) -> io::Result<()> {
    let mut remaining = bytes.as_mut_slice();
    serde_json::to_writer(&mut remaining, value)
        .map_err(|error| Error::new(ErrorKind::InvalidInput, error))?;
    let len = MAX_ENVELOPE - remaining.len();
    bytes.truncate(len);
    Ok(())
}

async fn read_json<T: DeserializeOwned>(mut recv: RecvStream) -> io::Result<T> {
    let bytes = recv
        .read_to_end(MAX_ENVELOPE)
        .await
        .map_err(|error| match error {
            ReadToEndError::Read(error) => error.into(),
            ReadToEndError::TooLong => Error::new(ErrorKind::InvalidData, error),
        })?;
    serde_json::from_slice(&bytes).map_err(|error| Error::new(ErrorKind::InvalidData, error))
}

/// Only an accepted ack confirms acceptance by the remote application.
pub async fn exchange(connection: &Connection, message: &impl Serialize) -> io::Result<Ack> {
    query(connection, message).await
}

/// Inventory exchanges have a bounded reply other than a delivery receipt.
pub async fn query<T: DeserializeOwned>(
    connection: &Connection,
    message: &impl Serialize,
) -> io::Result<T> {
    query_bytes(connection, &encode(message)?).await
}

/// Keep a private request's encoded bytes inside the caller's read lease,
/// including on serialization failure or cancellation during the exchange.
pub(crate) async fn private_query<T: DeserializeOwned>(
    connection: &Connection,
    message: &impl Serialize,
) -> io::Result<T> {
    let mut bytes = zeroize::Zeroizing::new(vec![0; MAX_ENVELOPE]);
    encode_into(message, &mut bytes)?;
    query_bytes(connection, &bytes).await
}

async fn query_bytes<T: DeserializeOwned>(connection: &Connection, bytes: &[u8]) -> io::Result<T> {
    let (mut send, recv) = connection.open_bi().await?;
    send.write_all(bytes).await?;
    send.finish()?;
    read_json(recv).await
}

/// Handle one stream after the caller has checked `connection.remote_id()`.
/// Return `Ack::Accepted` from `receive` only after persistence.
pub async fn accept<F: Future<Output = Ack>>(
    connection: &Connection,
    receive: impl FnOnce(Frame) -> F,
) -> io::Result<()> {
    accept_message(connection, receive).await
}

/// The paired driver also accepts file control envelopes. Use the same
/// bounded framing and acknowledgment rules for both kinds of metadata.
pub async fn accept_message<T: DeserializeOwned, F: Future<Output = Ack>>(
    connection: &Connection,
    receive: impl FnOnce(T) -> F,
) -> io::Result<()> {
    answer(connection, receive, || Ack::Rejected {
        reason: "unsupported or oversized envelope".into(),
    })
    .await
}

pub async fn answer<T: DeserializeOwned, R: Serialize, F: Future<Output = R>>(
    connection: &Connection,
    receive: impl FnOnce(T) -> F,
    invalid: impl FnOnce() -> R,
) -> io::Result<()> {
    let (mut send, message) = request(connection).await?;
    let ack = match message {
        Some(message) => receive(message).await,
        None => invalid(),
    };
    respond(&mut send, &ack).await
}

/// A malformed message still has a response stream for its refusal.
pub(crate) async fn request<T: DeserializeOwned>(
    connection: &Connection,
) -> io::Result<(SendStream, Option<T>)> {
    let (send, recv) = connection.accept_bi().await?;
    let message = match read_json(recv).await {
        Ok(message) => Some(message),
        Err(e) if e.kind() == ErrorKind::InvalidData => None,
        Err(e) => return Err(e),
    };
    Ok((send, message))
}

pub(crate) async fn respond(send: &mut SendStream, reply: &impl Serialize) -> io::Result<()> {
    send.write_all(&encode(reply)?).await?;
    send.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Envelope;
    use iroh::endpoint::{NetReportConfig, PortmapperConfig, presets};
    use std::time::Duration;

    async fn loopback(protocols: Vec<Vec<u8>>) -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(NetReportConfig::minimal())
            .alpns(protocols)
            .bind()
            .await
            .unwrap()
    }

    async fn with_connection(test: impl AsyncFnOnce(Connection, Connection)) {
        tokio::time::timeout(Duration::from_secs(60), async {
            let sender = loopback(alpns()).await;
            let receiver = loopback(alpns()).await;
            let (outgoing, incoming) = tokio::join!(
                async { connect(&sender, receiver.addr()).await.unwrap() },
                async { receiver.accept().await.unwrap().await.unwrap() }
            );
            assert_eq!(outgoing.alpn(), ALPN);
            assert_eq!(incoming.alpn(), ALPN);
            assert_eq!(incoming.remote_id(), sender.id());
            test(outgoing, incoming).await;
        })
        .await
        .expect("loopback transport test stalled");
    }

    #[tokio::test]
    async fn paired_protocols_negotiate_in_either_direction() {
        const OLD: &[u8] = b"lalia/chat";
        const OTHER: &[u8] = b"lalia/other-chat";
        const TEXT: &[u8] = b"lalia/text";
        assert!(!is_chat_alpn(OTHER));

        let local = loopback(alpns()).await;
        for (full, fallback, expected) in [
            (OLD, Some(TEXT), Some(OLD)),
            (OTHER, Some(TEXT), Some(TEXT)),
            (OLD, None, Some(OLD)),
            (OTHER, None, None),
        ] {
            let mut protocols = vec![full.to_vec()];
            if let Some(text) = fallback {
                protocols.push(text.to_vec());
            }
            let peer = loopback(protocols).await;
            let (outgoing, incoming) = tokio::join!(connect(&local, peer.addr()), async {
                peer.accept().await.unwrap().await
            });
            let dial_back = async {
                let Some(text) = fallback else {
                    return peer.connect(local.addr(), full).await;
                };
                // Offer text first to check that the listener prefers full chat.
                let options = ConnectOptions::new().with_additional_alpns(vec![full.to_vec()]);
                let connecting = peer.connect_with_opts(local.addr(), text, options).await?;
                Ok(connecting.await?)
            };
            let (reverse, accepted) =
                tokio::join!(dial_back, async { local.accept().await.unwrap().await });
            for (dial, accept) in [(outgoing, incoming), (reverse, accepted)] {
                if let Some(protocol) = expected {
                    let dial = dial.unwrap();
                    let accept = accept.unwrap();
                    assert_eq!(dial.alpn(), protocol);
                    assert_eq!(accept.alpn(), protocol);
                    assert!(is_chat_alpn(accept.alpn()));
                } else {
                    dial.unwrap_err();
                    accept.unwrap_err();
                }
            }
        }
    }

    fn message() -> Envelope {
        Envelope {
            chat: "friends".into(),
            id: "two".into(),
            text: "Hi!\nΚαλημέρα".into(),
            reply: Some("one".into()),
            ts: Some(42),
            extensions: [("future".into(), serde_json::json!({"x": [1, 2]}))].into(),
        }
    }

    #[tokio::test]
    async fn one_connection_carries_multiple_messages_and_decisions() {
        with_connection(check_decisions).await;
    }

    async fn check_decisions(outgoing: Connection, incoming: Connection) {
        let decisions = [
            Ack::ACCEPTED,
            Ack::Rejected {
                reason: "wrong chat".into(),
            },
            Ack::Deferred {
                reason: "busy".into(),
            },
        ];
        for (index, decision) in decisions.into_iter().enumerate() {
            let envelope = Frame::Post(Envelope {
                id: format!("message-{index}"),
                ..message()
            });
            let (result, ()) = tokio::try_join!(
                exchange(&outgoing, &envelope),
                accept(&incoming, |received| {
                    assert_eq!(received, envelope);
                    std::future::ready(decision.clone())
                })
            )
            .unwrap();
            assert_eq!(result, decision);
        }
    }

    #[tokio::test]
    async fn malformed_or_oversized_ack_is_not_acceptance() {
        with_connection(check_invalid_acks).await;
    }

    async fn check_invalid_acks(outgoing: Connection, incoming: Connection) {
        let envelope = Frame::Post(message());
        let mut malformed = serde_json::to_vec(&Ack::ACCEPTED).unwrap();
        let mut oversized = malformed.clone();
        malformed.push(b'!');
        oversized.resize(MAX_ENVELOPE + 1, b' ');
        for bytes in [malformed, oversized, vec![]] {
            let send = async {
                let error = exchange(&outgoing, &envelope).await.unwrap_err();
                assert_eq!(error.kind(), ErrorKind::InvalidData);
            };
            let receive = async {
                let (mut send, mut recv) = incoming.accept_bi().await.unwrap();
                recv.read_to_end(MAX_ENVELOPE).await.unwrap();
                send.write_all(&bytes).await.unwrap();
                send.finish().unwrap();
            };
            tokio::join!(send, receive);
        }
    }

    #[tokio::test]
    async fn invalid_envelopes_are_refused_without_closing_the_session() {
        with_connection(check_invalid_envelopes).await;
    }

    #[tokio::test]
    async fn a_timed_only_calendar_can_refuse_dates_and_continue_chatting() {
        use serde::Deserialize;
        use serde_json::json;

        // The old receiver checks the fields inside event.details strictly.
        #[derive(Deserialize)]
        struct Publication {
            calendar: Event,
        }
        #[derive(Deserialize)]
        struct Event {
            details: Timed,
        }
        #[derive(Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        struct Timed {
            title: String,
            description: Option<String>,
            start_ms: i64,
            end_ms: i64,
        }
        with_connection(async |outgoing, incoming| {
            let mut details = json!({"title":"Holiday","description":null,
                "start_ms":0,"end_ms":86400000,"all_day":true});
            for all_day in [true, false] {
                if !all_day {
                    details.as_object_mut().unwrap().remove("all_day");
                }
                let event: crate::calendar::Message = serde_json::from_value(json!({
                    "op":"event","chat":"friends","id":"holiday","cancelled":false,
                    "revision":1,"details":details
                }))
                .unwrap();
                let packet = json!({"calendar":event});
                let (response, ()) = tokio::try_join!(
                    exchange(&outgoing, &packet),
                    accept_message(&incoming, |p: Publication| {
                        assert_eq!(json!(p.calendar.details), details);
                        std::future::ready(Ack::ACCEPTED)
                    })
                )
                .unwrap();
                if all_day {
                    assert_eq!(
                        response,
                        Ack::Rejected {
                            reason: "unsupported or oversized envelope".into(),
                        }
                    );
                } else {
                    assert_eq!(response, Ack::ACCEPTED);
                }
            }
            let chat = Frame::Post(message());
            let (response, ()) = tokio::try_join!(
                exchange(&outgoing, &chat),
                accept(&incoming, |_| async { Ack::ACCEPTED })
            )
            .unwrap();
            assert_eq!(response, Ack::ACCEPTED);
        })
        .await;
    }

    async fn check_invalid_envelopes(outgoing: Connection, incoming: Connection) {
        let mut oversized = serde_json::to_vec(&message()).unwrap();
        oversized.resize(MAX_ENVELOPE + 1, b' ');
        for bytes in [
            oversized,
            b"{".to_vec(),
            br#"{"unsupported":true}"#.to_vec(),
            br##"{"chat":"#dev","id":"key-only"}"##.to_vec(),
            br##"{"chat":"#dev","id":1,"poll":true}"##.to_vec(),
        ] {
            let send = async {
                let (mut send, recv) = outgoing.open_bi().await.unwrap();
                send.write_all(&bytes).await.unwrap();
                send.finish().unwrap();
                assert!(matches!(
                    read_json::<Ack>(recv).await.unwrap(),
                    Ack::Rejected { .. }
                ));
            };
            let receive = async {
                accept(&incoming, |_| async { panic!("invalid envelope") })
                    .await
                    .unwrap();
            };
            tokio::join!(send, receive);
        }
        // A newer kind of post may have no text fallback at all.
        use serde_json::json;
        let peer = crate::Peer::new("a".into(), "b".into());
        let state = crate::State::default()
            .step(crate::Input::Connected)
            .unwrap()
            .0;
        let future = json!({"chat":"#dev","id":"new","poll":{"choices":["a","b"]}});
        for (field, value) in [
            ("chat", json!(" ")),
            ("chat", json!("#outside")),
            ("id", json!("\u{feff}")),
            ("id", json!("a:1")),
            ("text", json!(5)),
            ("text", json!(null)),
            ("reply", json!(false)),
            ("ts", json!("yesterday")),
            ("id", json!("new")),
        ] {
            let mut packet = future.clone();
            packet[field] = value;
            let (response, ()) = tokio::try_join!(
                exchange(&outgoing, &packet),
                accept(&incoming, |frame| async {
                    let Frame::Post(post) = frame else {
                        panic!("expected post")
                    };
                    peer.receive(&state, post).unwrap_err()
                })
            )
            .unwrap();
            if packet == future {
                assert!(matches!(response, Ack::Deferred { .. }));
            } else {
                assert!(matches!(response, Ack::Rejected { .. }), "{packet}");
            }
        }
        let next = Frame::Post(message());
        let (response, ()) = tokio::try_join!(
            exchange(&outgoing, &next),
            accept(&incoming, |_| async { Ack::ACCEPTED })
        )
        .unwrap();
        assert_eq!(response, Ack::ACCEPTED);
    }
}
