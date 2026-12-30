//! Exercise T2 itself. A command gets no envelope on replay, conflict
//! or rollback. The expected sequence includes unprojected own originals.
use super::*;
use lalia_core::{AcceptedEntryWrite, StagedEnvelopeWrite};
use lalia_node::{CommandActor, CommandOutcome, CommandRefusal, CommandRequest};

#[derive(Clone, Debug)]
pub(super) struct Request {
    pub a: AudienceId,
    pub action: String,
    pub stamp: i64,
    pub changed: bool,
}

impl Request {
    pub fn submit(
        &self,
        store: &mut CoreStore,
        writers: &bulk::Writers,
        rotation: Option<(
            lalia_proto::sender_keys::PersistedKeyBook,
            Vec<SignedEnvelope>,
        )>,
        prior: Option<(lalia_proto::ids::EventId, i64)>,
        next: u64,
        nr: i64,
        rollback: bool,
    ) -> Option<Post> {
        let actor = CommandActor {
            author: AuthorId::Member(seed_member(1)),
            device: seed_dev(1),
            event_key: lalia_node::EventKey::of(seed_sk(1).as_bytes()),
            action_id: self.action.clone(),
        };
        let text = if self.changed { "different" } else { "saved" };
        let req = CommandRequest {
            chat: self.a,
            action_id: self.action.clone(),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: None,
            command: chat_command::post_body(text.into(), None, self.stamp),
        };
        let event_id = lalia_node::command_identity::<ChatFeature>(
            &lalia_node::EventKey::of(seed_sk(1).as_bytes()),
            &req,
        )
        .unwrap()
        .0;
        let mut staged = None;
        let (answer, post, result) = store.execute_command_tx::<ChatFeature, _>(
            &req,
            lalia_core::tx::CommandSource::Ordinary,
            &[],
            &actor,
            self.stamp + i64::from(prior.is_some()),
            |event, payload, seq, erase| {
                assert!(!erase.present());
                assert_eq!(event, event_id);
                assert_eq!(seq, next);
                assert!(prior.is_none());
                staged = Some(seq);
                let ChatPayload::Post { count, .. } = decode(payload).unwrap() else {
                    panic!("not a post");
                };
                assert!(count.unwrap().now >= self.stamp);
                let expected = ChatPayload::Post {
                    label: Default::default(),
                    posted_time_ms: self.stamp,
                    text: text.into(),
                    reply_to: None,
                    attachments: None,
                    link_preview: None,
                    mentioned_member_ids: None,
                    origin: None,
                    sent_ms: Some(self.stamp),
                    count,
                    poll: None,
                };
                assert_eq!(payload, encode(&expected).unwrap());
                let post = Post::signed(
                    writers,
                    AcceptedInput {
                        chat: self.a,
                        device: actor.device,
                        author: actor.author,
                        event_id,
                        signed_time_ms: Some(self.stamp),
                        payload: payload.to_vec(),
                    },
                    seq,
                );
                let (key_book, wraps) = match rotation {
                    None => (None, Vec::new()),
                    Some((book, wraps)) => (
                        Some(book),
                        wraps
                            .into_iter()
                            .map(|env| (self.a, env.as_bytes().to_vec()))
                            .collect(),
                    ),
                };
                Ok(StagedEnvelopeWrite {
                    key_book,
                    wraps,
                    entry: AcceptedEntryWrite {
                        envelope: post.envelope.clone(),
                    },
                    extra: post,
                })
            },
        );
        assert_eq!(staged, prior.is_none().then_some(next));
        if rollback {
            assert!(
                matches!(&answer,CommandOutcome::Refused(CommandRefusal::StoreError(e)) if e.contains("history rollback")),
                "{answer:?}"
            );
        } else if self.changed {
            let (first, _) = prior.unwrap();
            let item = [seed_dev(1).as_bytes().as_slice(), first.as_bytes()].concat();
            assert_eq!(
                answer,
                CommandOutcome::Refused(CommandRefusal::Conflict(Some(item)))
            );
        } else {
            if let Some((id, _)) = prior {
                assert_eq!(id, event_id);
            }
            assert_eq!(
                answer,
                CommandOutcome::Done {
                    device: actor.device,
                    event_id,
                    nr: prior.map_or(nr, |p| p.1),
                    replayed: prior.is_some()
                }
            );
        }
        assert_eq!(post.is_some(), prior.is_none() && !rollback);
        assert_eq!(
            result.visible_changed_chats.contains(&self.a),
            post.is_some()
        );
        post
    }
}
