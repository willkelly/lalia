//! Private sibling-only policy exchange. The driver checks authority
//! before even the first probe. Neither this lane nor its watches carry
//! policy on the public feed.
use super::*;
use lalia_core::roster::direct::{MAX_WIRE, Wire};
use zeroize::Zeroizing;

// Decode the operation tag before a JSON object can collapse duplicate
// keys. Arrays inside the argument carry only IDs and ordered tuples.
pub(super) struct Operation;

impl<'de> serde::de::DeserializeSeed<'de> for Operation {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, input: D) -> Result<Value, D::Error> {
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Operation {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("one private sync operation")
    }

    fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Value, E> {
        Ok(name.into())
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
        let Some((name, args)) = map.next_entry()? else {
            return Err(M::Error::custom("missing private operation"));
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(M::Error::custom("multiple private operations"));
        }
        Ok(Value::Object(Map::from_iter([(name, args)])))
    }
}

mod signed {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(value: &[u8], out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(&Zeroizing::new(hex::encode(value)))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Wire, D::Error> {
        let text = Zeroizing::new(String::deserialize(input)?);
        if text.len() <= 2 * MAX_WIRE
            && let Some(wire) = decode_hex(&text)
        {
            return Ok(wire.into());
        }
        Err(D::Error::custom("invalid private record"))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Probe,
    Limit,
    View(#[serde(with = "signed")] Wire),
    Page(Id, usize, Vec<Id>),
    Statement(Id, usize, Id, Id, #[serde(with = "signed")] Wire),
    Finish(Id),
    // Optional follow-up on this authenticated sibling link, after the
    // policy exchange. Never part of a signed block view or its receipt.
    History(Id),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Challenge(Id),
    Page(Id, usize),
    Want(Id, usize),
    Committed(Id),
    History(Option<String>),
    HistoryLimit,
    StagingLimit,
    Deferred,
    Unsupported,
}

pub enum Step {
    Read(Request, oneshot::Sender<Option<Response>>),
    Write(Option<Response>, oneshot::Sender<Option<Request>>),
    Abandon,
}

pub(super) type Work = mpsc::Receiver<(Request, SendStream)>;

pub(super) struct Lane {
    incoming: mpsc::Sender<(Request, SendStream)>,
    changes: watch::Receiver<()>,
}

impl Feed {
    pub fn enable_blocks(&mut self) {
        self.blocks.get_or_insert_default();
    }

    pub fn wake_blocks(&self) {
        if let Some(changes) = &self.blocks {
            changes.send_replace(());
        }
    }
}

impl Lane {
    pub(super) fn subscribe(changes: &watch::Sender<()>) -> (Self, Work) {
        let (incoming, work) = mpsc::channel(1);
        (
            Self {
                incoming,
                changes: changes.subscribe(),
            },
            work,
        )
    }

    pub(super) fn enqueue(&self, request: Request, stream: SendStream) {
        // A concurrent request violates the stop-and-wait protocol.
        // Dropping its stream never blocks the public control reader.
        let _ = self.incoming.try_send((request, stream));
    }
}

fn action(step: Step) -> Action {
    Action::Direct(Direct::Blocks(step))
}

impl Link {
    pub(super) async fn sync_blocks(&self, work: Option<Work>) {
        if let Some((lane, work)) = self.blocks.as_ref().zip(work) {
            let (ready, reverse) = watch::channel(None);
            tokio::join!(
                self.read_blocks(work, ready),
                self.write_blocks(lane, reverse)
            );
        }
    }

    async fn read_blocks(&self, mut work: Work, ready: watch::Sender<Option<u64>>) {
        while let Some((request, mut stream)) = work.recv().await {
            let revision = self.safe.tail.borrow().revision;
            let result = if self.check_controls().is_ok() {
                self.ask(|tx| action(Step::Read(request, tx)))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let reply = match result {
                Some(block_reply) if revision == self.safe.tail.borrow().revision => {
                    if matches!(block_reply, Response::Challenge(_)) {
                        ready.send_if_modified(|last| last.replace(revision) != Some(revision));
                    }
                    Reply::Blocks { block_reply }
                }
                _ => Reply::deferred(Code::Unsupported, UNSUPPORTED),
            };
            if transport::respond(&mut stream, &reply).await.is_err() {
                let _ = self.emit(action(Step::Abandon)).await;
            }
        }
    }

    async fn write_blocks(&self, lane: &Lane, mut reverse: watch::Receiver<Option<u64>>) {
        let mut controls = self.controls_sent.subscribe();
        let mut changes = lane.changes.clone();
        controls.mark_changed();
        let mut confirmed = None;
        loop {
            tokio::select! {
                result = controls.changed() => if result.is_err() { return; },
                result = changes.changed() => if result.is_err() { return; },
                result = reverse.changed() => {
                    if result.is_err() { return; }
                    if *reverse.borrow_and_update() == confirmed { continue; }
                }
            }
            let Some(sent) = *controls.borrow_and_update() else {
                continue;
            };
            if self.check_controls().is_err() {
                continue;
            }
            changes.borrow_and_update();
            let mut response = None;
            while sent.revision == self.safe.tail.borrow().revision {
                let Ok(Some(block_sync)) = self
                    .ask(|tx| action(Step::Write(response.take(), tx)))
                    .await
                else {
                    break;
                };
                if sent.revision != self.safe.tail.borrow().revision {
                    break;
                }
                let probing = matches!(block_sync, Request::Probe);
                let answer: io::Result<Packet<Reply>> = transport::private_query(
                    &self.connection,
                    &super::Request::Blocks { block_sync },
                )
                .await;
                response = Some(match answer {
                    Ok(Packet(Reply::Blocks {
                        block_reply: Response::Unsupported,
                    })) if !probing => Response::Deferred,
                    Ok(Packet(Reply::Blocks { block_reply })) => {
                        if matches!(block_reply, Response::Challenge(_)) {
                            confirmed = Some(sent.revision);
                        }
                        block_reply
                    }
                    // After a challenge, a control change can hide even a
                    // committed reply behind the ordinary privacy refusal.
                    Ok(Packet(Reply::Receipt(receipt)))
                        if probing && receipt.outcome() == Code::Unsupported =>
                    {
                        Response::Unsupported
                    }
                    _ => Response::Deferred,
                });
            }
        }
    }
}
