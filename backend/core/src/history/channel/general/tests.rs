use super::{super::tests::resign, *};
#[cfg(feature = "chat")]
use crate::document::{Document, MISSING_DEPS};
use crate::roster::{Account, Device, Directory};

mod positions;
mod witnesses;

const NETWORK: Id = [91; 32];
const BLOB: Blob = Blob {
    id: [7; 32],
    size: 42,
};
const OBJECT: FileObject = FileObject {
    ciphertext: BLOB.id,
    size: BLOB.size,
    key: [0xab; 32],
};

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn account(root: u8, device: u8) -> Account {
    Account::certify(
        NETWORK,
        &key(root),
        &[Device {
            incarnation: [device; 32],
            endpoint: &key(device + 20),
            signing_key: &key(device + 40),
        }],
    )
    .unwrap()
}

fn founder() -> Roster {
    let (pin, directory) = Directory::genesis(NETWORK, [92; 32], &key(1), account(1, 1)).unwrap();
    directory.verify(&pin, pin.genesis).unwrap()
}

fn grant(roster: &Roster, device: u8) -> PostGrant {
    roster
        .active(&key(device + 20).verifying_key().to_bytes())
        .unwrap()
}

fn message(id: &str, ts: i64) -> Envelope {
    Envelope {
        chat: crate::GENERAL_CHAT.into(),
        id: id.into(),
        text: "ordinary".into(),
        ts: Some(ts),
        reply: None,
        extensions: BTreeMap::new(),
    }
}

#[cfg(feature = "chat")]
fn note(n: u8) -> Envelope {
    Envelope {
        text: "notes".into(),
        ..message(&format!("note-{}", HEXLOWER.encode(&[n; 32])), 10)
    }
}

// Re-sign the public directory as on a network predating the capability.
fn without(feature: &str) -> Roster {
    let current = founder();
    let mut pin = current.pin();
    let mut directory = serde_json::to_value(current.directory()).unwrap();
    let genesis: Vec<u8> = serde_json::from_value(directory["genesis"].take()).unwrap();
    let mut fields = event_fields(&genesis).unwrap();
    let Some(Map(extensions)) = fields.last_mut() else {
        panic!()
    };
    extensions.retain(|(name, _)| name != feature);
    let wire = signed::sign("genesis", &fields, &[&key(1)]).unwrap();
    pin.genesis = signed::verify(&wire, &[pin.initial_key], &[]).unwrap().id();
    directory["genesis"] = serde_json::json!(wire);
    let directory: Directory = serde_json::from_value(directory).unwrap();
    directory.verify(&pin, pin.genesis).unwrap()
}

#[cfg(feature = "chat")]
#[test]
fn a_note_can_arrive_before_the_signed_edit_capability() {
    let old = without("generalNotes");
    let enabled = old.enable_general_notes(&key(1)).unwrap();
    let grant = grant(&old, 1);
    let author = HEXLOWER.encode(&old.endpoint(&grant.device).unwrap());
    let edit = Document::default()
        .edit(&author, 0, "draft")
        .unwrap()
        .unwrap();
    let mut room = General::open(&old).unwrap();
    let compose =
        |room: &General, roster| room.compose_note(roster, &grant, &key(41), &note(1), &edit, None);
    assert_eq!(compose(&room, &old), Err(Error::Unauthorized));
    let wire = compose(&General::open(&enabled).unwrap(), &enabled).unwrap();
    let mut newer = General::open(&enabled).unwrap();
    newer.stage(&old, &wire, 11).unwrap().install();
    assert!(newer.note_edits().unwrap().is_empty());
    let staged = room.stage(&old, &wire, 11).unwrap();
    let event = staged.id();
    staged.install();
    for roster in [&old, &enabled, &old, &enabled] {
        room.recheck(roster).unwrap();
        assert!(room.rows().unwrap().is_empty());
        assert!(room.displayed(event, &key(8)).is_err());
        assert_eq!(
            room.history().packet(&event).unwrap().bytes().unwrap(),
            wire
        );
        let edits = room.note_edits().unwrap();
        if roster.general_notes() {
            assert_eq!(edits.len(), 1);
            assert_eq!(edits[0].edit, edit);
            assert_eq!(compose(&room, roster).unwrap(), wire);
        } else {
            assert!(edits.is_empty());
            assert_eq!(compose(&room, roster), Err(Error::Unauthorized));
        }
    }
}

#[test]
fn replies_need_their_own_grant_and_survive_a_missing_parent() {
    let old = without("generalReplies")
        .invite(&key(41), account(2, 2))
        .unwrap();
    let roster = old.enable_general_replies(&key(1)).unwrap();
    let mut writer = General::open(&roster).unwrap();
    let parent = writer
        .compose_file(
            &roster,
            &grant(&roster, 1),
            &key(41),
            &message("file", 1),
            OBJECT,
        )
        .unwrap();
    let staged = writer.stage(&roster, &parent, 1).unwrap();
    let id = staged.id();
    staged.install();
    let guest = grant(&roster, 2);
    let reply = Envelope {
        reply: Some(HEXLOWER.encode(&id)),
        ..message("response", 2)
    };
    let compose =
        |room: &General, r: &Roster, post: &Envelope| room.compose(r, &guest, &key(42), post);
    assert_eq!(compose(&writer, &old, &reply), Err(Error::Unauthorized));
    let mut reader = General::open(&old).unwrap();
    assert_eq!(compose(&reader, &roster, &reply), Err(Error::Unauthorized));
    for invalid in [
        "file".to_owned(),
        "AA".repeat(32),
        "f".repeat(63),
        "00".repeat(32),
    ] {
        assert!(
            compose(
                &writer,
                &roster,
                &Envelope {
                    reply: Some(invalid),
                    ..reply.clone()
                }
            )
            .is_err()
        );
    }
    let wire = compose(&writer, &roster, &reply).unwrap();
    let fact = reader.inspect(&wire).unwrap();
    assert_eq!(fact.kind, BodyKind::Reply);
    assert!(
        !reader
            .supports_kind(&old, fact.kind, &guest.device)
            .unwrap()
    );
    let staged = reader.stage(&old, &wire, 2).unwrap();
    let event = staged.id();
    staged.install();
    assert!(reader.rows().unwrap().iter().all(|r| r.message.is_none()));
    assert!(reader.displayed(event, &key(8)).is_err());
    let audit = reader.audit_positions(&roster).unwrap();
    assert!(
        reader
            .supports_kind(&roster, fact.kind, &guest.device)
            .unwrap()
    );
    assert_eq!(audit.visible, [event]);
    // The reader has cached the newer grant. A read against the earlier
    // roster must already fail before refreshing that cache.
    let supported = reader
        .supports_kind(&old, fact.kind, &guest.device)
        .unwrap();
    assert!(!supported);
    let reverted = reader.audit_positions(&old).unwrap();
    assert_eq!(reverted.unsupported.contains(&event), !supported);
    reader.recheck(&roster).unwrap();
    let rows = reader.rows().unwrap();
    assert_eq!(rows[0].slot.state, SlotState::Missing);
    assert_eq!(rows[1].message.as_ref().unwrap().1, reply);
    reader.displayed(event, &key(8)).unwrap();
    reader.stage(&roster, &parent, 3).unwrap().install();
    let rows = reader.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].slot.key.event(), id);
    assert_eq!(rows[1].message.as_ref().unwrap().1, reply);
    assert_eq!(compose(&reader, &roster, &reply).unwrap(), wire);
    // A detached General header is removal evidence, not a restorable
    // post. Retries bind the target in the body, not the header features.
    let header = reader.history().header(&event).unwrap().bytes().unwrap();
    let mut restored = General::open(&roster).unwrap();
    assert!(matches!(
        restored.restore(&header, 3),
        Err(Error::Malformed)
    ));
    // Dropping the reference cannot turn an uncertain retry into a new post.
    assert!(compose(&reader, &roster, &message("response", 2)).is_err());
    let nested = Envelope {
        reply: Some(HEXLOWER.encode(&event)),
        ..message("nested", 4)
    };
    assert!(compose(&reader, &roster, &nested).is_ok());
    let reaction = reader
        .compose_reaction(
            &roster,
            &guest,
            &key(42),
            &Envelope {
                text: REACTION.into(),
                ..message("react", 4)
            },
            Reaction {
                target: event,
                emoji: "🎉".into(),
                want: true,
            },
        )
        .unwrap();
    let staged = reader.stage(&roster, &reaction, 4).unwrap();
    let operation = staged.id();
    staged.install();
    assert_eq!(
        compose(
            &reader,
            &roster,
            &Envelope {
                reply: Some(HEXLOWER.encode(&operation)),
                ..nested
            }
        ),
        Err(Error::Unauthorized)
    );
    let safe = Channel::from_roster(&roster).unwrap();
    assert!(
        safe.compose(
            &guest,
            &key(42),
            &Envelope {
                chat: SAFE_CHAT.into(),
                ..reply
            }
        )
        .is_err()
    );
    reader.recheck(&old).unwrap();
    assert_eq!(reader.rows().unwrap()[1].slot.state, SlotState::Unsupported);
    assert_eq!(
        reader.history().packet(&event).unwrap().bytes().unwrap(),
        wire
    );
}

#[test]
fn a_malformed_reaction_is_opaque_even_with_a_valid_signature() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let send = |room: &General, id| {
        room.compose(&roster, &author, &key(41), &message(id, 1))
            .unwrap()
    };
    let first = send(&room, "post");
    let post = room.stage(&roster, &first, 1).unwrap();
    let target = post.id();
    post.install();
    let template = Wire::wrap(&send(&room, "second")).unwrap();
    let required = vec![Text(REACTION.into())];
    let parts = |target, emoji: &str, want| vec![target, Text(emoji.into()), want];
    let yes = Value::Bool(true);
    let valid = parts(bytes(target), "🎉", yes.clone());
    for (features, parts) in [
        (vec![], valid.clone()),
        (vec![Text("future".into())], valid.clone()),
        (
            required.clone(),
            parts(Bytes(target[..31].to_vec()), "🎉", yes.clone()),
        ),
        (required.clone(), parts(bytes(target), " ", yes.clone())),
        (required.clone(), parts(bytes(target), "x\ny", yes)),
        (required.clone(), parts(bytes(target), "🎉", Unsigned(1))),
        (required, [valid, vec![Null]].concat()),
    ] {
        let wire = resign(&template, 41, |_, body| {
            *body = Bytes(
                signed::encode(&Array(vec![
                    Text("a".into()),
                    Text(REACTION.into()),
                    Array(features),
                    Map(vec![(REACTION.into(), Array(parts))]),
                ]))
                .unwrap(),
            );
        })
        .bytes()
        .unwrap();
        let mut reader = General::open(&roster).unwrap();
        reader.stage(&roster, &first, 1).unwrap().install();
        let staged = reader.stage(&roster, &wire, 2).unwrap();
        let id = staged.id();
        staged.install();
        assert_eq!(reader.history().packet(&id).unwrap().bytes().unwrap(), wire);
        assert_eq!(reader.rows().unwrap()[1].slot.state, SlotState::Unsupported);
        assert!(
            reader
                .reactions(&roster)
                .unwrap()
                .for_post(&target)
                .next()
                .is_none()
        );
    }
}

#[test]
fn an_unobservable_depth_cannot_create_a_silently_ineffective_reaction() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let mut room = General::open(&roster).unwrap();
    let first = room
        .compose(&roster, &grant(&roster, 1), &key(41), &message("text", 1))
        .unwrap();
    let inflate = |wire: &[u8], seed, depth| {
        resign(&Wire::wrap(wire).unwrap(), seed, |fields, _| {
            fields[7] = Array(vec![Array(vec![
                bytes([3; 32]),
                Unsigned(1),
                bytes([seed; 32]),
                Unsigned(depth - 1),
            ])]);
            fields[8] = Unsigned(depth);
        })
        .bytes()
        .unwrap()
    };
    let inflated = inflate(&first, 41, MAX_SEQUENCE + 1);
    let staged = room.stage(&roster, &inflated, 1).unwrap();
    let target = staged.id();
    staged.install();
    assert!(room.rows().unwrap().iter().any(|r| r.message.is_some()));
    let guest = grant(&roster, 2);
    let post = Envelope {
        text: REACTION.into(),
        ..message("a", 2)
    };
    let react = |room: &General| {
        room.compose_reaction(
            &roster,
            &guest,
            &key(42),
            &post,
            Reaction {
                target,
                emoji: "🎉".into(),
                want: true,
            },
        )
    };
    assert_eq!(react(&room), Err(Error::Malformed));
    // Continuing our own signed stream now gives exactly the same depth
    // as the unobservable remote post. A tie is not a valid reference.
    let own = room.compose(&roster, &guest, &key(42), &post).unwrap();
    let high = inflate(&own, 42, MAX_SEQUENCE);
    room.stage(&roster, &high, 2).unwrap().install();
    assert_eq!(react(&room), Err(Error::Malformed));
    let next = room
        .compose(&roster, &guest, &key(42), &message("next", 3))
        .unwrap();
    room.stage(&roster, &next, 3).unwrap().install();
    assert!(react(&room).is_ok());
}

// Choose opposite halves of the ID space explicitly: changing the
// genesis changes all event IDs, including the signed tie break.
fn low_target(roster: &Roster, compose: impl Fn(i64) -> Vec<u8>) -> Vec<u8> {
    let mut reader = General::open(roster).unwrap();
    (1..=256)
        .map(compose)
        .find(|wire| reader.stage(roster, wire, 1).unwrap().id()[0] < 128)
        .unwrap()
}

// Keep the foreign author's valid signature and commitment, but remove
// the observation that puts the reference strictly after its target.
fn high_sibling(roster: &Roster, first: &[u8], reference: &[u8]) -> General {
    let mut reader = General::open(roster).unwrap();
    reader.stage(roster, first, 1).unwrap().install();
    let template = Wire::wrap(reference).unwrap();
    let sibling = (1..=256i64)
        .map(|ts| {
            resign(&template, 42, |fields, _| {
                fields[7] = Array(vec![]);
                fields[8] = Unsigned(1);
                fields[9] = Bytes(ts.to_be_bytes().to_vec());
            })
            .bytes()
            .unwrap()
        })
        .find(|wire| reader.stage(roster, wire, 2).unwrap().id()[0] >= 128)
        .unwrap();
    reader.stage(roster, &sibling, 2).unwrap().install();
    reader
}

#[test]
fn a_reaction_needs_a_known_actor_and_a_strictly_earlier_post() {
    let original = founder();
    let roster = original.invite(&key(41), account(2, 2)).unwrap();
    let mut room = General::open(&roster).unwrap();
    let first = low_target(&roster, |ts| {
        room.compose(&roster, &grant(&roster, 1), &key(41), &message("text", ts))
            .unwrap()
    });
    let staged = room.stage(&roster, &first, 1).unwrap();
    let target = staged.id();
    staged.install();
    let guest = grant(&roster, 2);
    let change = room
        .compose_reaction(
            &roster,
            &guest,
            &key(42),
            &Envelope {
                text: REACTION.into(),
                ..message("a", 20)
            },
            Reaction {
                target,
                emoji: "🎉".into(),
                want: true,
            },
        )
        .unwrap();
    let reader = high_sibling(&roster, &first, &change);
    assert!(
        reader
            .reactions(&roster)
            .unwrap()
            .for_post(&target)
            .next()
            .is_none()
    );
    room.stage(&roster, &change, 3).unwrap().install();
    assert!(
        room.reactions(&original)
            .unwrap()
            .for_post(&target)
            .next()
            .is_none()
    );
    assert!(
        room.reactions(&roster)
            .unwrap()
            .for_post(&target)
            .next()
            .is_some()
    );

    // A signer cannot repackage the authenticated General body as Safe text.
    let mut safe = Channel::from_roster(&roster).unwrap();
    let template = safe
        .compose(
            &guest,
            &key(42),
            &Envelope {
                chat: SAFE_CHAT.into(),
                ..message("safe", 4)
            },
        )
        .unwrap();
    let Array(parts) = signed::decode(&change).unwrap() else {
        panic!()
    };
    let Array(objects) = &parts[2] else { panic!() };
    let disguised = resign(&template, 42, |_, body| *body = objects[0].clone());
    safe.stage(disguised, 4, |_, _, _| true).unwrap().install();
    let rows = safe.rows().unwrap();
    assert_eq!(rows[0].slot.state, SlotState::Unsupported);
    assert!(rows[0].message.is_none());
}

#[test]
fn reactions_wait_for_target_and_grant_and_respect_witnessed_removal() {
    let old = without("generalReactions")
        .invite(&key(41), account(2, 2))
        .unwrap();
    let roster = old.enable_general_reactions(&key(1)).unwrap();
    let guest = grant(&roster, 2);
    let mut sender = General::open(&roster).unwrap();
    let target_wire = sender
        .compose(&roster, &grant(&roster, 1), &key(41), &message("text", 1))
        .unwrap();
    let post = sender.stage(&roster, &target_wire, 1).unwrap();
    let target = post.id();
    post.install();
    let react = |room: &General, r: &Roster, id: &str, target, want| {
        room.compose_reaction(
            r,
            &guest,
            &key(42),
            &Envelope {
                text: REACTION.into(),
                ..message(id, if want { 20 } else { 10 })
            },
            Reaction {
                target,
                emoji: "🎉".into(),
                want,
            },
        )
    };
    assert_eq!(
        react(&sender, &old, "a", target, true),
        Err(Error::Unauthorized)
    );
    let add = react(&sender, &roster, "a", target, true).unwrap();
    let staged = sender.stage(&roster, &add, 2).unwrap();
    let added = staged.id();
    staged.install();
    assert!(sender.displayed(added, &key(8)).is_err());
    assert_eq!(
        react(&sender, &roster, "b", added, true),
        Err(Error::Unauthorized)
    );
    let (heads, _) = roster
        .removal_heads(guest.account, &[sender.history()], None)
        .unwrap();
    let cut = roster.remove(&key(1), guest.account, &heads).unwrap();
    let undo = react(&sender, &roster, "b", target, false).unwrap();
    sender.stage(&roster, &undo, 3).unwrap().install();
    assert_eq!(react(&sender, &roster, "a", target, true).unwrap(), add);
    assert!(react(&sender, &roster, "a", target, false).is_err());
    let mut reader = General::open(&old).unwrap();
    for wire in [&undo, &add, &add] {
        reader.stage(&old, wire, 5).unwrap().install();
    }
    assert!(matches!(reader.reactions(&old), Err(Error::Unauthorized)));
    assert!(
        reader
            .reactions(&roster)
            .unwrap()
            .for_post(&target)
            .next()
            .is_none()
    );
    reader.recheck(&roster).unwrap();
    assert!(
        reader
            .reactions(&roster)
            .unwrap()
            .for_post(&target)
            .next()
            .is_none()
    );
    reader.stage(&roster, &target_wire, 6).unwrap().install();
    reader.recheck(&old).unwrap();
    assert_eq!(reader.rows().unwrap().len(), 1);
    assert_eq!(
        reader.history().packet(&added).unwrap().bytes().unwrap(),
        add
    );
    assert!(
        reader
            .reactions(&roster)
            .unwrap()
            .for_post(&target)
            .next()
            .is_none()
    );
    for (r, expected) in [(&roster, false), (&cut, true)] {
        reader.recheck(r).unwrap();
        let view = reader.reactions(r).unwrap();
        let states: Vec<_> = view
            .for_post(&target)
            .flat_map(|(emoji, states)| {
                assert_eq!(emoji, "🎉");
                states.map(|state| (state.account, state.want))
            })
            .collect();
        assert_eq!(
            states,
            [(r.stable_account(&guest.account).unwrap(), expected)]
        );
        assert_eq!(reader.rows().unwrap().len(), 1);
    }
}

#[test]
fn calendar_uses_only_granted_signed_positions_and_has_no_display_receipt() {
    let old = without("generalCalendar");
    let enabled = old.enable_general_calendar(&key(1)).unwrap();
    let grant = grant(&old, 1);
    let who = enabled.stable_account(&grant.account).unwrap();
    let mut room = General::open(&old).unwrap();
    let post = Envelope {
        text: CALENDAR.into(),
        ..message("common", 10)
    };
    let action = serde_json::json!({"op":"create","chat":"#general","id":"meet",
        "title":"Planning","start_ms":1800000000000_i64,"end_ms":1800001800000_i64});
    let operation = Agenda::default().prepare(who, action).unwrap().unwrap();
    let compose = |room: &General, roster| {
        room.compose_calendar(roster, &grant, &key(41), &post, operation.clone())
    };
    assert_eq!(compose(&room, &old), Err(Error::Unauthorized));
    let wire = compose(&General::open(&enabled).unwrap(), &enabled).unwrap();
    let staged = room.stage(&old, &wire, 11).unwrap();
    let event = staged.id();
    staged.install();
    for roster in [&old, &enabled, &old, &enabled] {
        room.recheck(roster).unwrap();
        assert!(room.rows().unwrap().is_empty());
        #[cfg(feature = "chat")]
        assert!(room.note_edits().unwrap().is_empty());
        assert!(room.displayed(event, &key(8)).is_err());
        assert_eq!(
            room.history().packet(&event).unwrap().bytes().unwrap(),
            wire
        );
        if roster.general_calendar() {
            let rows = room.calendar(roster).unwrap().rows(who, true);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["schedule_id"], HEXLOWER.encode(&event));
            assert_eq!(rows[0]["organizer"], HEXLOWER.encode(&who));
            assert_eq!(compose(&room, roster).unwrap(), wire);
        } else {
            assert!(matches!(room.calendar(roster), Err(Error::Unauthorized)));
            assert_eq!(compose(&room, roster), Err(Error::Unauthorized));
        }
    }
    let text = room.compose(&enabled, &grant, &key(41), &post).unwrap();
    room.stage(&enabled, &text, 12).unwrap().install();
    assert_eq!(room.rows().unwrap().len(), 1);
}

fn carrier(id: &str) -> Envelope {
    Envelope {
        text: "discordMirror".into(),
        ..message(id, 10)
    }
}

#[test]
fn native_channels_are_signed_scopes_even_when_names_collide_or_arrive_late() {
    let old = without("generalChannels");
    let roster = old.enable_general_channels(&key(1)).unwrap();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let create = |room: &General, id, name: &str| {
        room.compose_channel_create(
            &roster,
            &author,
            &key(41),
            &Envelope {
                text: name.into(),
                ..message(id, 10)
            },
        )
    };
    for name in [
        "",
        " #name",
        "#name",
        "@name",
        "name ",
        "General",
        "Ｇeneral",
        "Ⓖeneral",
        "Ｇｅｎｅｒａｌ",
        "Safe　Mode",
        "ＮＡＴＩＶＥ－room",
        "ｄiscord-123",
        "＃room",
        "＠room",
        "Gen\u{200d}eral",
        "safe-MODE",
        "Native-ab",
        "discord-3",
        "a\nb",
        "a\u{2069}b",
        &"é".repeat(65),
    ] {
        assert_eq!(create(&room, "bad", name), Err(Error::Malformed));
    }
    let mut reader = General::open(&old).unwrap();
    assert_eq!(create(&reader, "first", "studio"), Err(Error::Unauthorized));
    let first = create(&room, "first", "studio").unwrap();
    let staged = room.stage(&roster, &first, 10).unwrap();
    let scope = staged.id();
    staged.install();
    assert_eq!(create(&room, "first", "studio").unwrap(), first);
    assert_eq!(create(&room, "first", "new"), Err(Error::Malformed));
    let second = create(&room, "second", "studio").unwrap();
    let staged = room.stage(&roster, &second, 11).unwrap();
    let other = staged.id();
    staged.install();
    let chat = native_chat(&scope);
    assert_eq!(native_scope(&chat), Some(scope));
    assert_eq!(native_scope(&chat.to_uppercase()), None);
    let post = Envelope {
        chat,
        ..message("first", 12)
    };
    let send = |room: &General, post: &Envelope| room.compose(&roster, &author, &key(41), post);
    let text = send(&room, &post).unwrap();
    let staged = room.stage(&roster, &text, 12).unwrap();
    let event = staged.id();
    staged.install();
    assert_eq!(
        send(
            &room,
            &Envelope {
                ts: Some(99),
                ..post.clone()
            }
        )
        .unwrap(),
        text
    );
    for chat in [native_chat(&other), crate::GENERAL_CHAT.into()] {
        assert_eq!(
            send(
                &room,
                &Envelope {
                    chat,
                    ..post.clone()
                }
            ),
            Err(Error::Malformed)
        );
    }
    for target in [scope, event] {
        assert!(room.displayed(target, &key(8)).is_err());
        assert_eq!(
            send(
                &room,
                &Envelope {
                    reply: Some(HEXLOWER.encode(&target)),
                    ..message("reply", 13)
                }
            ),
            Err(Error::Unauthorized)
        );
    }
    assert_eq!(
        send(
            &room,
            &Envelope {
                chat: native_chat(&event),
                ..message("invalid", 14)
            }
        ),
        Err(Error::Unauthorized)
    );
    assert_eq!(
        send(
            &room,
            &Envelope {
                reply: Some(HEXLOWER.encode(&event)),
                ..post.clone()
            }
        ),
        Err(Error::Malformed)
    );
    assert!(room.rows().unwrap().is_empty());
    // The immediate predecessor is not the creation this post needs.
    reader.stage(&old, &text, 14).unwrap().install();
    assert!(reader.offers(&old, &event));
    assert!(reader.native_channels(&roster).is_err());
    reader.recheck(&roster).unwrap();
    let view = reader.native_channels(&roster).unwrap();
    assert_eq!(view.missing_at(14).collect::<Vec<_>>(), [scope]);
    assert!(view.channels.is_empty());
    assert!(
        reader
            .rows()
            .unwrap()
            .iter()
            .all(|row| row.message.is_none())
    );
    reader.stage(&roster, &second, 15).unwrap().install();
    assert!(
        reader.native_channels(&roster).unwrap().channels[&other]
            .rows
            .is_empty()
    );
    reader.stage(&roster, &first, 16).unwrap().install();
    for current in [&roster, &old, &roster] {
        reader.recheck(current).unwrap();
        assert!(reader.rows().unwrap().is_empty());
        if !current.general_channels() {
            assert!(reader.native_channels(current).is_err());
            assert!(send(&reader, &post).is_err());
            assert_eq!(
                reader.compose(current, &author, &key(41), &message("first", 17)),
                Err(Error::Malformed)
            );
            assert!(
                reader
                    .compose(current, &author, &key(41), &message("new", 17))
                    .is_ok()
            );
            continue;
        }
        let view = reader.native_channels(current).unwrap();
        assert!(view.missing_at(16).next().is_none());
        assert_eq!(view.channels.len(), 2);
        assert_eq!(view.channels[&scope].name, "studio");
        assert!(view.channels[&other].rows.is_empty());
        let rows = &view.channels[&scope].rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].slot.key.event(), event);
        assert_eq!(
            rows[0].message.as_ref().unwrap(),
            &(author.device, post.clone())
        );
    }
}

#[test]
fn channel_files_wait_for_the_exact_creation_and_both_grants() {
    for feature in ["generalFiles", "generalChannels"] {
        let old = without(feature);
        let roster = if old.general_files() {
            old.enable_general_channels(&key(1)).unwrap()
        } else {
            old.enable_general_files(&key(1)).unwrap()
        };
        let author = grant(&roster, 1);
        let mut room = General::open(&roster).unwrap();
        let [(scope, first), (other, second)] = ["a", "b"].map(|id| {
            let wire = room
                .compose_channel_create(&roster, &author, &key(41), &message(id, 1))
                .unwrap();
            let staged = room.stage(&roster, &wire, 1).unwrap();
            let id = staged.id();
            staged.install();
            (id, wire)
        });
        let post = Envelope {
            chat: native_chat(&scope),
            text: "Score.png".into(),
            ..message("offer", 2)
        };
        let compose = |room: &General, roster: &Roster, post: &Envelope, file| {
            room.compose_file(roster, &author, &key(41), post, file)
        };
        assert_eq!(
            compose(&room, &old, &post, OBJECT),
            Err(Error::Unauthorized)
        );
        let wire = compose(&room, &roster, &post, OBJECT).unwrap();
        let staged = room.stage(&roster, &wire, 2).unwrap();
        let event = staged.id();
        staged.install();
        assert_eq!(compose(&room, &roster, &post, OBJECT).unwrap(), wire);
        assert_eq!(
            compose(
                &room,
                &roster,
                &post,
                FileObject {
                    key: [1; 32],
                    ..OBJECT
                }
            ),
            Err(Error::Malformed)
        );
        assert_eq!(
            room.compose(&roster, &author, &key(41), &post),
            Err(Error::Malformed)
        );
        for chat in [native_chat(&other), crate::GENERAL_CHAT.into()] {
            assert_eq!(
                compose(
                    &room,
                    &roster,
                    &Envelope {
                        chat,
                        ..post.clone()
                    },
                    OBJECT
                ),
                Err(Error::Malformed)
            );
        }
        assert!(room.displayed(event, &key(8)).is_err());
        let mut reader = General::open(&roster).unwrap();
        reader.stage(&roster, &wire, 3).unwrap().install();
        reader.stage(&roster, &second, 4).unwrap().install();
        let pending = reader.native_channels(&roster).unwrap();
        assert!(pending.channels[&other].rows.is_empty());
        assert_eq!(pending.missing_at(3).collect::<Vec<_>>(), [scope]);
        assert!(pending.missing_at(3 + 4 * WEEK).next().is_none());
        assert!(reader.file_in(&event, Some(scope)).is_none());
        reader
            .stage(&roster, &first, 5 + 4 * WEEK)
            .unwrap()
            .install();
        for current in [&roster, &old, &roster] {
            reader.recheck(current).unwrap();
            assert!(reader.rows().unwrap().is_empty());
            assert!(reader.file(&event).is_none());
            assert!(reader.file_in(&event, Some(other)).is_none());
            let file = reader.file_in(&event, Some(scope));
            if !current.general_files() || !current.general_channels() {
                assert!(file.is_none());
                if current.general_channels() {
                    assert!(
                        reader.native_channels(current).unwrap().channels[&scope]
                            .rows
                            .is_empty()
                    );
                }
                continue;
            }
            assert_eq!(file, Some(OBJECT));
            let view = reader.native_channels(current).unwrap();
            let rows = &view.channels[&scope].rows;
            assert_eq!(rows.len(), 1);
            let projected = &rows[0].message.as_ref().unwrap().1;
            assert_eq!(projected.chat, post.chat);
            assert_eq!(General::attachment(projected), Some(BLOB));
            assert!(view.channels[&other].rows.is_empty());
        }
    }
}

#[test]
fn compatibility_names_keep_their_original_signed_creation_and_retry() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let mut post = message("room", 1);
    post.text = "Ｃafé".into();
    let create = |room: &General, post: &Envelope| {
        room.compose_channel_create(&roster, &author, &key(41), post)
    };
    let original = create(&room, &post).unwrap();
    assert_eq!(
        channel_name_key(&post.text),
        channel_name_key("Cafe\u{301}")
    );
    post.text = "Ｇeneral".into();
    assert_eq!(create(&room, &post), Err(Error::Malformed));
    let wire = resign(&Wire::wrap(&original).unwrap(), 41, |_, body| {
        let Bytes(bytes) = body else { panic!() };
        let Array(mut fields) = signed::decode(bytes).unwrap() else {
            panic!()
        };
        assert_eq!(fields[1], Text("Ｃafé".into()));
        fields[1] = Text(post.text.clone());
        *bytes = signed::encode(&Array(fields)).unwrap();
    });
    let saved = wire.bytes().unwrap();
    let creation = room.restore(&saved, 1).unwrap();
    let scope = creation.id();
    creation.install();
    room.recheck(&roster).unwrap();
    assert_eq!(
        room.native_channels(&roster).unwrap().channels[&scope].name,
        post.text
    );
    assert_eq!(create(&room, &post).unwrap(), saved);
}

#[test]
fn channel_posts_need_a_strictly_earlier_creation_even_when_the_tie_break_orders_it_first() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let mut room = General::open(&roster).unwrap();
    let first = low_target(&roster, |ts| {
        room.compose_channel_create(&roster, &grant(&roster, 1), &key(41), &message("room", ts))
            .unwrap()
    });
    let staged = room.stage(&roster, &first, 1).unwrap();
    let scope = staged.id();
    staged.install();
    let post = Envelope {
        chat: native_chat(&scope),
        ..message("text", 2)
    };
    let text = room
        .compose(&roster, &grant(&roster, 2), &key(42), &post)
        .unwrap();
    let file = room
        .compose_file(&roster, &grant(&roster, 2), &key(42), &post, OBJECT)
        .unwrap();
    let invalid = high_sibling(&roster, &first, &file);
    assert!(
        invalid.native_channels(&roster).unwrap().channels[&scope]
            .rows
            .is_empty()
    );
    for id in invalid.history().ids() {
        assert!(invalid.file_in(&id, Some(scope)).is_none());
    }
    let sibling = high_sibling(&roster, &first, &text);
    let view = sibling.native_channels(&roster).unwrap();
    assert!(view.missing_at(2).next().is_none());
    assert!(view.channels[&scope].rows.is_empty());
    assert!(sibling.rows().unwrap().is_empty());
    room.stage(&roster, &text, 2).unwrap().install();
    assert_eq!(
        room.native_channels(&roster).unwrap().channels[&scope]
            .rows
            .len(),
        1
    );
}

#[test]
fn oversized_channel_bodies_remain_opaque_on_upgrade() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let template = room
        .compose(&roster, &author, &key(41), &message("one", 1))
        .unwrap();
    let long = "x".repeat(MAX_TEXT + 1);
    let invalid = Envelope {
        text: long.clone(),
        ..message("one", 1)
    };
    assert_eq!(
        room.compose_channel_create(&roster, &author, &key(41), &invalid),
        Err(Error::Record(signed::Error::Limit))
    );
    for (kind, value) in [
        (CHANNEL_CREATE, Value::Bool(true)),
        (CHANNEL_TEXT, bytes([1; 32])),
        (
            CHANNEL_FILE,
            Array(vec![
                bytes([1; 32]),
                bytes(BLOB.id),
                Unsigned(BLOB.size),
                bytes(OBJECT.key),
            ]),
        ),
    ] {
        let wire = resign(&Wire::wrap(&template).unwrap(), 41, |_, body| {
            *body = Bytes(
                signed::encode(&Array(vec![
                    Text("one".into()),
                    Text(long.clone()),
                    Array(vec![Text(kind.into())]),
                    Map(vec![(kind.into(), value)]),
                ]))
                .unwrap(),
            );
        });
        let saved = wire.bytes().unwrap();
        let post = room.restore(&saved, 1).unwrap();
        let id = post.id();
        post.install();
        room.recheck(&roster).unwrap();
        assert_eq!(room.history().packet(&id), Some(&wire));
        assert!(room.native_channels(&roster).unwrap().channels.is_empty());
        assert!(room.rows().unwrap().iter().all(|row| row.message.is_none()));
    }
}

#[test]
fn a_withdrawn_creation_hides_other_members_posts_and_blocks_retries() {
    let base = founder();
    let roster = base.invite(&key(41), account(2, 2)).unwrap();
    let other = base.invite(&key(41), account(2, 3)).unwrap();
    let disputed = roster.merge(other.directory()).unwrap();
    let mut room = General::open(&roster).unwrap();
    let create = room
        .compose_channel_create(&roster, &grant(&roster, 2), &key(42), &message("create", 1))
        .unwrap();
    let staged = room.stage(&roster, &create, 1).unwrap();
    let scope = staged.id();
    staged.install();
    let post = Envelope {
        chat: native_chat(&scope),
        ..message("text", 2)
    };
    let author = grant(&roster, 1);
    let text = room.compose(&roster, &author, &key(41), &post).unwrap();
    room.stage(&roster, &text, 2).unwrap().install();
    room.recheck(&disputed).unwrap();
    assert!(room.native_channels(&disputed).unwrap().channels.is_empty());
    assert!(room.compose(&disputed, &author, &key(41), &post).is_err());
    assert!(room.rows().unwrap().iter().all(|row| row.message.is_none()));
    room.recheck(&roster).unwrap();
    assert_eq!(
        room.native_channels(&roster).unwrap().channels[&scope]
            .rows
            .len(),
        1
    );
}

#[test]
fn historical_inspection_checks_the_offered_body_even_after_installation() {
    let roster = founder();
    let mut room = General::open(&roster).unwrap();
    let author = grant(&roster, 1);
    let payload = vec![10, 20, 30];
    let wire = room
        .compose_discord_carrier(&roster, &author, &key(41), &carrier("a"), payload.clone())
        .unwrap();
    let inspected = room.inspect(&wire).unwrap();
    assert_eq!(inspected.kind, BodyKind::DiscordMirror);
    assert_eq!(inspected.grant, author);
    assert_eq!(inspected.sequence, 1);
    assert_eq!(inspected.discord.unwrap().as_slice(), payload);
    assert!(!room.contains(&inspected.event));
    let post = room.restore(&wire, 1).unwrap();
    assert_eq!(post.id(), inspected.event);
    post.install();
    assert_eq!(room.discord_positions(&roster).unwrap(), [inspected.event]);
    assert_eq!(
        room.inspect(&wire).unwrap().discord.unwrap().as_slice(),
        payload
    );
    let header = room
        .history()
        .header(&inspected.event)
        .unwrap()
        .bytes()
        .unwrap();
    let Array(fields) = signed::decode(&header).unwrap() else {
        unreachable!()
    };
    assert_eq!(fields[1], Bytes(inspected.record));
    assert_eq!(room.inspect(&header).err(), Some(Error::Malformed));
    let mut bad = wire;
    *bad.last_mut().unwrap() ^= 1;
    assert_eq!(room.inspect(&bad).err(), Some(Error::WrongCommitment));
    let plain = room
        .compose(&roster, &author, &key(41), &carrier("b"))
        .unwrap();
    assert!(room.inspect(&plain).unwrap().discord.is_none());
    assert_eq!(room.inspect(&plain).unwrap().kind, BodyKind::Text);
    assert_eq!(
        room.discord_carriers(&roster).unwrap(),
        [(inspected.event, payload)]
    );
}

#[test]
fn discord_carriers_sync_as_required_bytes_outside_the_timeline() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let post = carrier("a");
    let payload = vec![0xff; 20 * 1024];
    let compose = |room: &General| {
        room.compose_discord_carrier(&roster, &author, &key(41), &post, payload.clone())
    };
    let wire = compose(&room).unwrap();
    let staged = room.stage(&roster, &wire, 11).unwrap();
    let event = staged.id();
    staged.install();
    let body = room.channel.history.body(&event).unwrap();
    assert_eq!(
        signed::decode(body).unwrap(),
        Array(vec![
            Text("a".into()),
            Text("discordMirror".into()),
            Array(vec![Text("discordMirror".into())]),
            Map(vec![("discordMirror".into(), Bytes(payload.clone()))]),
        ])
    );
    assert!(room.offers(&roster, &event));
    let mut reader = General::open(&roster).unwrap();
    let relayed = room.history().packet(&event).unwrap().bytes().unwrap();
    reader.stage(&roster, &relayed, 12).unwrap().install();
    assert_eq!(compose(&reader).unwrap(), wire);
    assert!(reader.rows().unwrap().is_empty());
    assert!(reader.displayed(event, &key(8)).is_err());
    assert_eq!(reader.file(&event), None);
    let reply = Envelope {
        reply: Some(HEXLOWER.encode(&event)),
        ..message("reply", 13)
    };
    assert_eq!(
        reader.compose(&roster, &author, &key(41), &reply),
        Err(Error::Unauthorized)
    );
    assert_eq!(
        reader.compose_reaction(
            &roster,
            &author,
            &key(41),
            &Envelope {
                text: REACTION.into(),
                ..message("react", 13)
            },
            Reaction {
                target: event,
                emoji: "🎉".into(),
                want: true,
            },
        ),
        Err(Error::Unauthorized)
    );
    // A plain post with the same client ID and text is independent.
    let text = reader.compose(&roster, &author, &key(41), &post).unwrap();
    reader.stage(&roster, &text, 14).unwrap().install();
    assert_eq!(reader.rows().unwrap().len(), 1);
    assert_eq!(
        reader.discord_carriers(&roster).unwrap(),
        [(event, payload)]
    );

    let mut safe = Channel::from_roster(&roster).unwrap();
    let safe_post = Envelope {
        chat: SAFE_CHAT.into(),
        ..post
    };
    let template = safe.compose(&author, &key(41), &safe_post).unwrap();
    let disguised = resign(&template, 41, |_, object| *object = Bytes(body.to_vec()));
    safe.stage(disguised, 15, |_, _, _| true).unwrap().install();
    let rows = safe.rows().unwrap();
    assert_eq!(rows[0].slot.state, SlotState::Unsupported);
    assert!(rows[0].message.is_none());
}

#[test]
fn discord_carriers_require_the_marker_and_bound_untrusted_bytes() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let compose = |post: &Envelope, payload| {
        room.compose_discord_carrier(&roster, &author, &key(41), post, payload)
    };
    let post = carrier("a");
    let large = vec![0; 20 * 1024 + 1];
    assert_eq!(compose(&post, vec![]), Err(Error::Malformed));
    assert_eq!(compose(&message("a", 10), vec![1]), Err(Error::Malformed));
    assert_eq!(
        compose(&post, large.clone()),
        Err(Error::Record(signed::Error::Limit))
    );
    let template = Wire::wrap(&compose(&post, vec![1]).unwrap()).unwrap();
    let signed_body = |required, value| {
        resign(&template, 41, |_, object| {
            *object = Bytes(
                signed::encode(&Array(vec![
                    Text(post.id.clone()),
                    Text(post.text.clone()),
                    Array(required),
                    Map(vec![(DISCORD_MIRROR.into(), value)]),
                ]))
                .unwrap(),
            );
        })
        .bytes()
        .unwrap()
    };
    let required = vec![Text(DISCORD_MIRROR.into())];
    let oversized = signed_body(required.clone(), Bytes(large));
    assert_eq!(
        room.stage(&roster, &oversized, 11).err(),
        Some(Error::Record(signed::Error::Limit))
    );
    for wire in [
        signed_body(vec![], Bytes(vec![1])),
        signed_body(required, Text("not bytes".into())),
    ] {
        let staged = room.stage(&roster, &wire, 11).unwrap();
        let id = staged.id();
        staged.install();
        assert!(room.offers(&roster, &id));
    }
    assert!(room.discord_carriers(&roster).unwrap().is_empty());
    assert!(room.rows().unwrap().iter().all(|r| r.message.is_none()));
}

#[test]
fn only_witnessed_discord_carriers_survive_a_disputed_removal() {
    let base = founder();
    let roster = base.invite(&key(41), account(2, 2)).unwrap();
    let other = base.invite(&key(41), account(2, 3)).unwrap();
    let disputed = roster.merge(other.directory()).unwrap();
    let guest = grant(&roster, 2);
    let mut room = General::open(&roster).unwrap();
    let compose = |room: &General, r, id, byte| {
        room.compose_discord_carrier(r, &guest, &key(42), &carrier(id), vec![byte])
    };
    let first = compose(&room, &roster, "first", 1).unwrap();
    let staged = room.stage(&roster, &first, 11).unwrap();
    let witnessed = staged.id();
    staged.install();
    let (heads, _) = disputed
        .removal_heads(guest.account, &[room.history()], None)
        .unwrap();
    let cut = disputed.remove(&key(1), guest.account, &heads).unwrap();
    let second = compose(&room, &roster, "second", 2).unwrap();
    room.stage(&roster, &second, 12).unwrap().install();
    let pages = room.discord_carriers(&roster).unwrap();
    assert_eq!(pages.len(), 2);
    let cached = pages.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        room.discord_changes(&roster, &cached).unwrap(),
        (false, vec![])
    );
    assert_eq!(
        room.discord_changes(&roster, &[witnessed].into()).unwrap(),
        (false, vec![pages[1].clone()])
    );
    room.recheck(&disputed).unwrap();
    assert!(room.discord_carriers(&disputed).unwrap().is_empty());
    assert_eq!(compose(&room, &cut, "third", 3), Err(Error::Unauthorized));
    room.recheck(&cut).unwrap();
    assert_eq!(
        room.discord_changes(&cut, &cached).unwrap(),
        (true, vec![(witnessed, vec![1])])
    );
    assert_eq!(room.discord_carriers(&cut).unwrap(), [(witnessed, vec![1])]);

    // A push can both hide an unwitnessed carrier and introduce a new one.
    // A cache keyed only by the page count would retain the removed claim.
    let replacement = room
        .compose_discord_carrier(
            &cut,
            &grant(&cut, 1),
            &key(41),
            &carrier("replacement"),
            vec![3],
        )
        .unwrap();
    room.stage(&cut, &replacement, 13).unwrap().install();
    let current = room.discord_carriers(&cut).unwrap();
    assert_eq!(current.len(), cached.len());
    assert_eq!(
        room.discord_changes(&cut, &cached).unwrap(),
        (true, current)
    );

    // A late predecessor disproves the claimed depth even when the
    // carrier's signature and body commitment are both valid.
    let lie = resign(&Wire::wrap(&second).unwrap(), 42, |fields, _| {
        fields[6] = Array(vec![bytes(witnessed), Unsigned(7)]);
        fields[8] = Unsigned(8);
    });
    let mut reader = General::open(&roster).unwrap();
    reader.restore(&lie.bytes().unwrap(), 12).unwrap().install();
    reader.recheck(&roster).unwrap();
    let bad = reader.inspect(&lie.bytes().unwrap()).unwrap().event;
    assert_eq!(reader.discord_positions(&roster).unwrap(), [bad]);
    reader.restore(&first, 11).unwrap().install();
    reader.recheck(&roster).unwrap();
    assert_eq!(reader.inspect(&lie.bytes().unwrap()).unwrap().event, bad);
    assert_eq!(reader.discord_positions(&roster).unwrap(), [witnessed]);
    assert_eq!(
        reader.discord_carriers(&roster).unwrap(),
        [(witnessed, vec![1])]
    );
}

#[cfg(feature = "chat")]
#[test]
fn note_retries_share_neither_client_ids_nor_display_receipts_with_messages() {
    let roster = founder();
    let grant = grant(&roster, 1);
    let endpoint = key(21).verifying_key().to_bytes();
    let author = HEXLOWER.encode(&endpoint);
    let mut room = General::open(&roster).unwrap();
    let mut doc = Document::default();
    let edit = doc.edit(&author, 0, "draft").unwrap().unwrap();
    assert_eq!(doc.edit(&author, 1, "draft"), Ok(None));
    let mut post = note(1);
    let compose = |room: &General, post: &Envelope, edit: &Edit| {
        room.compose_note(&roster, &grant, &key(41), post, edit, None)
    };
    let wire = compose(&room, &post, &edit).unwrap();
    let staged = room.stage(&roster, &wire, 11).unwrap();
    let event = staged.id();
    drop(staged);
    assert!(room.note_edits().unwrap().is_empty());
    room.stage(&roster, &wire, 12).unwrap().install();
    let body = room.channel.history.body(&event).unwrap();
    assert_eq!(
        signed::decode(body).unwrap(),
        Array(vec![
            Text(post.id.clone()),
            Text("notes".into()),
            Array(vec![Text("note".into())]),
            Map(vec![(
                "note".into(),
                Bytes(edit.change_bytes().unwrap().to_vec())
            )]),
        ])
    );
    let mut tampered = wire.clone();
    *tampered.last_mut().unwrap() ^= 1;
    assert_eq!(
        room.stage(&roster, &tampered, 13).err(),
        Some(Error::WrongCommitment)
    );
    assert!(room.rows().unwrap().is_empty());
    assert_eq!(room.file(&event), None);
    assert!(room.displayed(event, &key(8)).is_err());
    assert!(room.offers(&roster, &event));
    post.ts = Some(20 * WEEK);
    let text = room.compose(&roster, &grant, &key(41), &post).unwrap();
    let staged = room.stage(&roster, &text, 14).unwrap();
    assert_eq!(staged.sequence(), 2);
    let text_event = staged.id();
    staged.install();
    room.displayed(text_event, &key(8)).unwrap();
    assert!(!room.channel.history.display.already_displayed(&event));
    let rows = room.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message, Some((grant.device, post.clone())));
    assert!(rows[0].already_displayed);
    assert_eq!(compose(&room, &post, &edit).unwrap(), wire);
    assert_eq!(
        room.compose(&roster, &grant, &key(41), &post).unwrap(),
        text
    );
    let duplicate = room.stage(&roster, &wire, 15).unwrap();
    assert!(!duplicate.fresh());
    duplicate.install();
    assert_eq!(room.history().received_ms(&event), Some(12));
    let other = doc.edit(&author, 1, "changed").unwrap().unwrap();
    assert_eq!(compose(&room, &post, &other), Err(Error::Malformed));
    assert_eq!(
        room.note_edits().unwrap(),
        [NoteEdit {
            event,
            endpoint,
            account: roster.stable_account(&grant.account).unwrap(),
            document: post.text,
            client_id: post.id,
            edit
        }]
    );
}

#[cfg(feature = "chat")]
#[test]
fn missing_note_dependencies_keep_their_gap_and_replay_in_signed_order() {
    let roster = founder();
    let grant = grant(&roster, 1);
    let author = HEXLOWER.encode(&roster.endpoint(&grant.device).unwrap());
    let mut doc = Document::default();
    let mut writer = General::open(&roster).unwrap();
    let [first, second] = [1, 2].map(|n| {
        let edit = doc
            .edit(&author, doc.revision(), &n.to_string())
            .unwrap()
            .unwrap();
        let wire = writer
            .compose_note(&roster, &grant, &key(41), &note(n), &edit, None)
            .unwrap();
        let post = writer.stage(&roster, &wire, 10).unwrap();
        let id = post.id();
        post.install();
        (id, wire)
    });
    let mut reader = General::open(&roster).unwrap();
    reader.restore(&second.1, 11).unwrap().install();
    reader.recheck(&roster).unwrap();
    let rows = reader.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].slot.key.event(), first.0);
    assert_eq!(rows[0].slot.state, SlotState::Missing);
    let mut replica = Document::default();
    let pending = reader.note_edits().unwrap().pop().unwrap();
    assert_eq!(pending.event, second.0);
    assert_eq!(replica.apply(&author, pending.edit), Err(MISSING_DEPS));
    let file = reader
        .compose_file(&roster, &grant, &key(41), &note(2), OBJECT)
        .unwrap();
    let staged = reader.stage(&roster, &file, 12).unwrap();
    assert_eq!(staged.sequence(), 3);
    let attachment = staged.id();
    staged.install();
    let cached = Some(std::slice::from_ref(&second.0));
    assert!(reader.note_runs(cached).unwrap().is_none());
    reader.stage(&roster, &first.1, 13).unwrap().install();
    assert_eq!(reader.rows().unwrap().len(), 1);
    assert_eq!(reader.file(&attachment), Some(OBJECT));
    let edits = reader
        .note_runs(cached)
        .unwrap()
        .unwrap()
        .current(None)
        .unwrap()
        .edits;
    assert!(
        reader
            .note_runs(Some(&[first.0, second.0]))
            .unwrap()
            .is_none()
    );
    assert!(
        reader
            .note_runs(Some(&[second.0, first.0]))
            .unwrap()
            .is_some()
    );
    assert_eq!(edits, writer.note_edits().unwrap());
    for entry in edits {
        assert!(replica.apply(&author, entry.edit).unwrap());
    }
    assert_eq!(replica, doc);
}

#[cfg(feature = "chat")]
#[test]
fn note_successor_seed_has_fresh_actor_positions() {
    let empty = Document::successor("notes", "").unwrap();
    assert_eq!(empty.revision(), 0);
    assert_eq!(empty.text(), "");
    let text = "# Score\n\n🎵 café\n";
    let mut writer = Document::successor("notes", text).unwrap();
    let mut reader = Document::successor("notes", text).unwrap();
    let edit = writer
        .edit("alice", 1, &format!("{text}!"))
        .unwrap()
        .unwrap();
    assert_eq!(edit.network_position("alice").unwrap().1, 1);
    assert!(
        crate::document::Waiting::default()
            .integrate(&mut reader, [1; 32], "alice", &edit)
            .is_some()
    );
    assert_eq!(reader.text(), writer.text());
}

#[cfg(feature = "chat")]
#[test]
fn a_note_link_requires_its_exact_prefix_even_with_concurrent_offline_edits() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let a = grant(&roster, 1);
    let b = grant(&roster, 2);
    let mut writer = General::open(&roster).unwrap();
    let mut offline = General::open(&roster).unwrap();
    let change = |grant: &PostGrant, text: &str| {
        let endpoint = roster.endpoint(&grant.device).unwrap();
        Document::default()
            .edit(&HEXLOWER.encode(&endpoint), 0, text)
            .unwrap()
            .unwrap()
    };
    let first = writer
        .compose_note(&roster, &a, &key(41), &note(1), &change(&a, "one"), None)
        .unwrap();
    let late = offline
        .compose_note(&roster, &b, &key(42), &note(2), &change(&b, "late"), None)
        .unwrap();
    writer.stage(&roster, &first, 1).unwrap().install();
    let early = writer
        .note_runs(None)
        .unwrap()
        .unwrap()
        .current(None)
        .unwrap();
    let premature = writer
        .compose_continuation(&roster, &a, &key(41), &note(5), &early.boundary.unwrap())
        .unwrap();
    writer.stage(&roster, &premature, 2).unwrap().install();
    let mut rest = vec![premature];
    // At least sixteen changes are needed to approach the operations
    // limit. Only the document projection can check exact exhaustion.
    for n in 6..21 {
        let inner = writer
            .compose_note(&roster, &a, &key(41), &note(n), &change(&a, "x"), None)
            .unwrap();
        writer.stage(&roster, &inner, 2).unwrap().install();
        rest.push(inner);
    }
    let prefix = writer
        .note_runs(None)
        .unwrap()
        .unwrap()
        .current(None)
        .unwrap();
    let boundary = prefix.boundary.unwrap();
    let link = writer
        .compose_continuation(&roster, &a, &key(41), &note(3), &boundary)
        .unwrap();
    offline.stage(&roster, &late, 2).unwrap().install();
    offline.stage(&roster, &link, 3).unwrap().install();
    assert_eq!(
        offline
            .note_runs(None)
            .unwrap()
            .unwrap()
            .proposals(None)
            .filter_map(|link| link.prefix().unwrap())
            .count(),
        0
    );
    offline.stage(&roster, &first, 4).unwrap().install();
    for inner in rest {
        offline.stage(&roster, &inner, 4).unwrap().install();
    }
    writer.stage(&roster, &link, 3).unwrap().install();
    writer.stage(&roster, &late, 4).unwrap().install();
    for reader in [&writer, &offline] {
        let runs = reader.note_runs(None).unwrap().unwrap();
        assert_eq!(runs.current(None).unwrap().edits.len(), 17);
        let mut links = runs
            .proposals(None)
            .filter_map(|link| link.prefix().unwrap());
        let covered = links.next().unwrap();
        assert_eq!(covered.boundary.unwrap().digest, boundary.digest);
        assert_eq!(covered.edits, prefix.edits);
        assert!(links.next().is_none());
        assert!(reader.rows().unwrap().is_empty());
    }
    // A second proposal covers both edits. Its signer remains authorized,
    // but withdrawing the unwitnessed guest edit must invalidate its tips.
    let both = writer
        .note_runs(None)
        .unwrap()
        .unwrap()
        .current(None)
        .unwrap();
    let next = both.boundary.unwrap();
    let other = writer
        .compose_continuation(&roster, &a, &key(41), &note(4), &next)
        .unwrap();
    writer.stage(&roster, &other, 5).unwrap().install();
    let proposals = |room: &General| {
        room.note_runs(None)
            .unwrap()
            .unwrap()
            .proposals(None)
            .filter_map(|link| link.prefix().unwrap())
            .map(|prefix| prefix.boundary.unwrap().digest)
            .collect::<Vec<_>>()
    };
    assert_eq!(proposals(&writer), [boundary.digest, next.digest]);
    let (heads, _) = roster.removal_heads(b.account, &[], None).unwrap();
    let cut = roster.remove(&key(1), b.account, &heads).unwrap();
    writer.recheck(&cut).unwrap();
    assert_eq!(proposals(&writer), [boundary.digest]);
}

#[cfg(feature = "chat")]
#[test]
fn the_signed_endpoint_must_match_the_change_actor() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let signer = grant(&roster, 1);
    let endpoint = roster.endpoint(&signer.device).unwrap();
    let other = roster.endpoint(&grant(&roster, 2).device).unwrap();
    let mut room = General::open(&roster).unwrap();
    let mut doc = Document::default();
    let forged = doc
        .edit(&HEXLOWER.encode(&other), 0, "spoof")
        .unwrap()
        .unwrap();
    let compose = |post: &Envelope, edit: &Edit| {
        room.compose_note(&roster, &signer, &key(41), post, edit, None)
    };
    let post = note(1);
    assert_eq!(compose(&post, &forged), Err(Error::Unauthorized));
    let author = HEXLOWER.encode(&endpoint);
    let valid = doc.edit(&author, 0, "draft").unwrap().unwrap();
    assert_eq!(compose(&message("a", 10), &valid), Err(Error::Malformed));
    let reply = Envelope {
        reply: Some("a".into()),
        ..post.clone()
    };
    assert_eq!(compose(&reply, &valid), Err(Error::Malformed));
    let large = Edit::from_change(author.clone(), vec![0; crate::MAX_ENVELOPE / 2]);
    assert_eq!(
        compose(&post, &large),
        Err(Error::Record(signed::Error::Limit))
    );
    // A hostile signer can bypass composition. Bind the author to their
    // own endpoint even though the raw change names the other device.
    let template = Wire::wrap(&compose(&post, &valid).unwrap()).unwrap();
    let spoof = resign(&template, 41, |_, body| {
        let Bytes(data) = body else { panic!() };
        let Array(mut fields) = signed::decode(data).unwrap() else {
            panic!()
        };
        fields[3] = Map(vec![(
            "note".into(),
            Bytes(forged.change_bytes().unwrap().to_vec()),
        )]);
        *data = signed::encode(&Array(fields)).unwrap();
    });
    room.stage(&roster, &spoof.bytes().unwrap(), 11)
        .unwrap()
        .install();
    let received = room.note_edits().unwrap().pop().unwrap();
    assert_eq!(received.endpoint, endpoint);
    assert_eq!(received.edit.author, author);
    assert!(Document::default().apply(&author, received.edit).is_err());
    assert!(room.rows().unwrap().is_empty());
}

#[cfg(feature = "chat")]
#[test]
fn unsupported_notes_never_fall_back_to_text_or_files() {
    let old = without("generalNotes");
    let roster = old.enable_general_notes(&key(1)).unwrap();
    let grant = grant(&roster, 1);
    let author = HEXLOWER.encode(&roster.endpoint(&grant.device).unwrap());
    let edit = Document::default()
        .edit(&author, 0, "draft")
        .unwrap()
        .unwrap();
    let post = note(1);
    let mut room = General::open(&old).unwrap();
    let template = Wire::wrap(&room.compose(&old, &grant, &key(41), &post).unwrap()).unwrap();
    let note = Text("note".into());
    let raw = Bytes(edit.change_bytes().unwrap().to_vec());
    let body = |text: &str, required, value, file| {
        let mut extensions = vec![("note".into(), value)];
        if file {
            extensions.push((
                "file".into(),
                Array(vec![bytes(BLOB.id), Unsigned(BLOB.size), bytes(OBJECT.key)]),
            ));
        }
        Bytes(
            signed::encode(&Array(vec![
                Text(post.id.clone()),
                Text(text.into()),
                Array(required),
                Map(extensions),
            ]))
            .unwrap(),
        )
    };
    let valid = body("notes", vec![note.clone()], raw.clone(), false);
    let unsupported = [
        (valid.clone(), vec![Text("future".into())]),
        (body("notes", vec![], raw.clone(), false), vec![]),
        (
            body(
                "notes",
                vec![note.clone(), Text("future".into())],
                raw.clone(),
                false,
            ),
            vec![],
        ),
        (body("notes", vec![note.clone()], Null, false), vec![]),
        (
            body("notes", vec![note.clone()], Bytes(vec![]), false),
            vec![],
        ),
        (
            body("other", vec![note.clone()], raw.clone(), false),
            vec![],
        ),
        (
            body("note-a", vec![note.clone()], raw.clone(), false),
            vec![],
        ),
        (
            body(
                &format!("note-{}", "A".repeat(32)),
                vec![note.clone()],
                raw.clone(),
                false,
            ),
            vec![],
        ),
        (body("notes", vec![note], raw.clone(), true), vec![]),
        (body("notes", vec![Text("file".into())], raw, true), vec![]),
    ];
    let count = unsupported.len();
    for (payload, header) in unsupported {
        let wire = resign(&template, 41, |fields, object| {
            fields[11] = Array(header);
            *object = payload;
        })
        .bytes()
        .unwrap();
        room.recheck(&old).unwrap();
        let staged = room.restore(&wire, 11).unwrap();
        let event = staged.id();
        staged.install();
        room.recheck(&roster).unwrap();
        assert_eq!(
            room.history().packet(&event).unwrap().bytes().unwrap(),
            wire
        );
        assert!(room.displayed(event, &key(8)).is_err());
        assert!(room.file(&event).is_none());
        assert!(room.note_edits().unwrap().is_empty());
    }
    let rows = room.rows().unwrap();
    assert_eq!(rows.len(), count);
    assert!(
        rows.iter()
            .all(|r| r.slot.state == SlotState::Unsupported && r.message.is_none())
    );

    let mut safe = Channel::from_roster(&roster).unwrap();
    let post = Envelope {
        chat: SAFE_CHAT.into(),
        ..post
    };
    let template = safe.compose(&grant, &key(41), &post).unwrap();
    let wire = resign(&template, 41, |_, object| *object = valid);
    safe.stage(wire, 11, |_, _, _| true).unwrap().install();
    let rows = safe.rows().unwrap();
    assert_eq!(rows[0].slot.state, SlotState::Unsupported);
    assert!(rows[0].message.is_none());
}

#[cfg(feature = "chat")]
#[test]
fn a_removal_retains_only_witnessed_note_edits_in_the_projection() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let grant = grant(&roster, 2);
    let author = HEXLOWER.encode(&roster.endpoint(&grant.device).unwrap());
    let mut doc = Document::default();
    let mut room = General::open(&roster).unwrap();
    let mut send = |room: &mut General, n| {
        let edit = doc
            .edit(&author, doc.revision(), &format!("draft {n}"))
            .unwrap()
            .unwrap();
        let wire = room
            .compose_note(&roster, &grant, &key(42), &note(n), &edit, None)
            .unwrap();
        let staged = room.stage(&roster, &wire, 11).unwrap();
        let id = staged.id();
        staged.install();
        id
    };
    let witnessed = send(&mut room, 1);
    let (heads, _) = roster
        .removal_heads(grant.account, &[room.history()], None)
        .unwrap();
    let cut = roster.remove(&key(1), grant.account, &heads).unwrap();
    let hidden = send(&mut room, 2);
    assert_eq!(room.note_edits().unwrap().len(), 2);
    room.recheck(&cut).unwrap();
    let edits = room.note_edits().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].event, witnessed);
    assert!(room.offers(&cut, &witnessed));
    assert!(room.contains(&hidden));
    assert!(!room.offers(&cut, &hidden));
    assert!(room.rows().unwrap().is_empty());
}

#[test]
fn sealed_length_counts_tags_even_for_empty_files_and_checks_overflow() {
    for (plain, sealed) in [
        (0, 16),
        (1, 17),
        (65_535, 65_551),
        (65_536, 65_552),
        (65_537, 65_569),
        (131_072, 131_104),
        (131_073, 131_121),
        (18_442_241_573_325_438_959, u64::MAX),
    ] {
        assert_eq!(FileObject::sealed_len(plain), Some(sealed));
    }
    assert_eq!(FileObject::sealed_len(18_442_241_573_325_438_960), None);
    assert_eq!(FileObject::sealed_len(u64::MAX), None);
}

#[test]
fn file_replay_preserves_the_signed_body_and_display_receipt() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let mut post = message("a", 10);
    post.text = "Café.zip".into();
    let wire = room
        .compose_file(&roster, &author, &key(41), &post, OBJECT)
        .unwrap();
    // The key itself is committed, not just the public attachment.
    let mut tampered = wire.clone();
    let offset = wire.windows(32).position(|w| w == OBJECT.key).unwrap();
    tampered[offset] ^= 1;
    assert_eq!(
        room.stage(&roster, &tampered, 11).err(),
        Some(Error::WrongCommitment)
    );
    let staged = room.stage(&roster, &wire, 11).unwrap();
    let id = staged.id();
    staged.install();
    let body = room.channel.history.body(&id).unwrap();
    assert_eq!(
        signed::decode(body).unwrap(),
        Array(vec![
            Text("a".into()),
            Text("Café.zip".into()),
            Array(vec![Text("file".into())]),
            Map(vec![(
                "file".into(),
                Array(vec![
                    Bytes(vec![7; 32]),
                    Unsigned(42),
                    Bytes(vec![0xab; 32])
                ])
            )]),
        ])
    );
    assert_eq!(room.file(&id), Some(OBJECT));
    let receipt = room.displayed(id, &key(8)).unwrap();
    let key_json = serde_json::to_vec(&OBJECT.key).unwrap();
    let key_hex = data_encoding::HEXLOWER.encode(&OBJECT.key);
    let header = room.history().header(&id).unwrap().bytes().unwrap();
    for public in [&receipt, &header] {
        for secret in [OBJECT.key.as_slice(), &key_json, key_hex.as_bytes()] {
            assert!(!public.windows(secret.len()).any(|w| w == secret));
        }
    }
    let packet = room.history().packet(&id).unwrap();
    assert!(!format!("{packet:?}").contains(&key_hex));
    let rekeyed = FileObject {
        key: [8; 32],
        ..OBJECT
    };
    assert_eq!(format!("{OBJECT:?}"), format!("{rekeyed:?}"));
    let mut restored = General::open(&roster).unwrap();
    restored.restore(&wire, 11).unwrap().install();
    restored.recheck(&roster).unwrap();
    restored.restore_display(&key(8), &receipt).unwrap();
    assert_eq!(restored.file(&id), Some(OBJECT));
    assert!(restored.offers(&roster, &id));
    let rows = restored.rows().unwrap();
    assert!(rows[0].already_displayed);
    let (device, projected) = rows[0].message.as_ref().unwrap();
    assert_eq!(*device, author.device);
    let mut expected = post.clone();
    expected
        .extensions
        .insert("lalia_general_file".into(), serde_json::json!(BLOB));
    assert_eq!(projected, &expected);
    assert_eq!(General::attachment(projected), Some(BLOB));

    // A projected extension must never serve as composer input, even on a new ID.
    let mut spoof = projected.clone();
    spoof.id = "new".into();
    assert_eq!(
        restored.compose(&roster, &author, &key(41), &spoof),
        Err(Error::Malformed)
    );
    assert_eq!(
        restored.compose_file(&roster, &author, &key(41), &spoof, OBJECT),
        Err(Error::Malformed)
    );
    post.ts = Some(20 * WEEK);
    let retry = |object| restored.compose_file(&roster, &author, &key(41), &post, object);
    assert_eq!(retry(OBJECT).unwrap(), wire);
    assert_eq!(retry(rekeyed), Err(Error::Malformed));
    assert_eq!(
        retry(FileObject {
            ciphertext: [8; 32],
            ..OBJECT
        }),
        Err(Error::Malformed)
    );
    assert_eq!(
        retry(FileObject { size: 43, ..OBJECT }),
        Err(Error::Malformed)
    );
    assert_eq!(
        restored.compose(&roster, &author, &key(41), &post),
        Err(Error::Malformed)
    );
}

#[test]
fn a_filename_in_legacy_text_is_never_an_attachment() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut room = General::open(&roster).unwrap();
    let mut post = message("a", 10);
    post.text = "note.txt".into();
    let text = room.compose(&roster, &author, &key(41), &post).unwrap();
    let staged = room.stage(&roster, &text, 11).unwrap();
    let id = staged.id();
    staged.install();
    assert_eq!(
        room.channel.history.body(&id).unwrap(),
        b"\x84\x61a\x68note.txt\x80\xa0"
    );
    assert_eq!(room.file(&id), None);
    let rows = room.rows().unwrap();
    let projected = &rows[0].message.as_ref().unwrap().1;
    assert_eq!(projected, &post);
    assert_eq!(General::attachment(projected), None);
    assert_eq!(
        room.compose_file(&roster, &author, &key(41), &post, OBJECT),
        Err(Error::Malformed)
    );

    // An optional extension may be invisible, but is part of the retry identity.
    let optional = resign(&Wire::wrap(&text).unwrap(), 41, |_, object| {
        let Bytes(data) = object else { panic!() };
        let Array(mut fields) = signed::decode(data).unwrap() else {
            panic!()
        };
        fields[3] = Map(vec![("future".into(), Unsigned(1))]);
        *data = signed::encode(&Array(fields)).unwrap();
    });
    let mut restored = General::open(&roster).unwrap();
    restored
        .restore(&optional.bytes().unwrap(), 11)
        .unwrap()
        .install();
    restored.recheck(&roster).unwrap();
    assert_eq!(
        restored.rows().unwrap()[0].message.as_ref().unwrap().1,
        post
    );
    assert_eq!(
        restored.compose(&roster, &author, &key(41), &post),
        Err(Error::Malformed)
    );
}

#[test]
fn malformed_or_unsupported_files_remain_opaque_including_in_safe() {
    let roster = founder();
    let author = grant(&roster, 1);
    let room = General::open(&roster).unwrap();
    let post = message("a", 10);
    let invalid = Envelope {
        text: "../private".into(),
        ..post.clone()
    };
    let large = FileObject {
        size: files::MAX_BYTES + 1,
        ..OBJECT
    };
    for (post, object) in [(&invalid, OBJECT), (&post, large.clone())] {
        assert_eq!(
            room.compose_file(&roster, &author, &key(41), post, object),
            Err(Error::Malformed)
        );
    }
    let template = Wire::wrap(&room.compose(&roster, &author, &key(41), &post).unwrap()).unwrap();
    let file = Text("file".into());
    let feature = vec![file.clone()];
    let object = Array(vec![bytes(BLOB.id), Unsigned(BLOB.size), bytes(OBJECT.key)]);
    let body = |name: &str, required, value| {
        Bytes(
            signed::encode(&Array(vec![
                Text("a".into()),
                Text(name.into()),
                Array(required),
                Map(vec![("file".into(), value)]),
            ]))
            .unwrap(),
        )
    };
    let valid = body("ok", feature.clone(), object.clone());
    let unsupported = |parts| (body("ok", feature.clone(), Array(parts)), vec![]);
    for (payload, header) in [
        (valid.clone(), vec![Text("future".into())]),
        (
            body("ok", vec![file, Text("future".into())], object.clone()),
            vec![],
        ),
        (body("ok", vec![], object.clone()), vec![]),
        (body(&invalid.text, feature.clone(), object), vec![]),
        // The legacy cleartext descriptor is never a usable file.
        unsupported(vec![bytes(BLOB.id), Unsigned(BLOB.size)]),
        unsupported(vec![
            bytes(BLOB.id),
            Unsigned(large.size),
            bytes(OBJECT.key),
        ]),
        unsupported(vec![Bytes(vec![7; 31]), Unsigned(42), bytes(OBJECT.key)]),
        unsupported(vec![Bytes(vec![7; 33]), Unsigned(42), bytes(OBJECT.key)]),
        unsupported(vec![bytes(BLOB.id), Unsigned(42), Bytes(vec![8; 31])]),
        unsupported(vec![bytes(BLOB.id), Unsigned(42), Bytes(vec![8; 33])]),
        unsupported(vec![bytes(BLOB.id), Unsigned(42), Text("x".repeat(32))]),
        unsupported(vec![bytes(BLOB.id), Unsigned(42), bytes(OBJECT.key), Null]),
    ] {
        let wire = resign(&template, 41, |fields, object| {
            fields[11] = Array(header);
            *object = payload;
        })
        .bytes()
        .unwrap();
        let mut reader = General::open(&roster).unwrap();
        assert_eq!(reader.inspect(&wire).unwrap().kind, BodyKind::Opaque);
        let staged = reader.restore(&wire, 11).unwrap();
        let id = staged.id();
        staged.install();
        reader.recheck(&roster).unwrap();
        assert_eq!(reader.history().packet(&id).unwrap().bytes().unwrap(), wire);
        assert_eq!(reader.file(&id), None);
        let rows = reader.rows().unwrap();
        assert_eq!(rows[0].slot.state, SlotState::Unsupported);
        assert!(rows[0].message.is_none());
        assert!(reader.displayed(id, &key(8)).is_err());
    }
    let mut safe = Channel::from_roster(&roster).unwrap();
    let post = Envelope {
        chat: SAFE_CHAT.into(),
        ..post
    };
    let template = safe.compose(&author, &key(41), &post).unwrap();
    let wire = resign(&template, 41, |_, object| *object = valid);
    safe.stage(wire, 11, |_, _, _| true).unwrap().install();
    let rows = safe.rows().unwrap();
    assert_eq!(rows[0].slot.state, SlotState::Unsupported);
    assert!(rows[0].message.is_none());
}

#[test]
fn only_installed_posts_affect_retries_and_the_next_sequence() {
    let roster = founder().invite(&key(41), account(2, 2)).unwrap();
    let mut room = General::open(&roster).unwrap();
    let author = grant(&roster, 1);
    let first = message("a", i64::MIN);
    let second = message("b", i64::MAX);
    let compose = |room: &General, post: &Envelope| room.compose(&roster, &author, &key(41), post);
    let a = compose(&room, &first).unwrap();
    let other = room
        .compose(&roster, &grant(&roster, 2), &key(42), &first)
        .unwrap();
    let dropped = room.stage(&roster, &a, 9).unwrap();
    let id = dropped.id();
    drop(dropped);
    assert!(!room.contains(&id));
    assert_eq!(compose(&room, &first).unwrap(), a);

    room.stage(&roster, &a, 10).unwrap().install();
    room.stage(&roster, &other, 11).unwrap().install();
    assert!(room.history().compose(&author, &key(41), &second).is_err());
    assert_eq!(compose(&room, &message("a", 12)).unwrap(), a);
    let mut edited = message("a", 12);
    edited.text.push('!');
    assert_eq!(compose(&room, &edited), Err(Error::Malformed));
    let duplicate = room.stage(&roster, &a, 13).unwrap();
    assert!(!duplicate.fresh());
    duplicate.install();
    assert_eq!(room.history().received_ms(&id), Some(10));
    let b = compose(&room, &second).unwrap();
    let successor = room.stage(&roster, &b, 13).unwrap();
    assert_eq!(successor.sequence(), 2);
    assert_eq!(successor.signing_key(), author.signing_key);
    successor.install();
    assert!(room.offers(&roster, &id));
    assert_eq!(room.rows().unwrap().len(), 3);
}

#[test]
fn a_restored_general_writer_exposes_both_signed_siblings_in_either_order() {
    let roster = founder();
    let author = grant(&roster, 1);
    let backup = General::open(&roster).unwrap();
    let compose = |room: &General, id: &str| {
        let mut body = message(id, 10);
        body.text = id.into();
        room.compose(&roster, &author, &key(41), &body).unwrap()
    };
    let left = compose(&backup, "left");
    let right = compose(&backup, "right");
    for pair in [[&left, &right], [&right, &left]] {
        let mut room = General::open(&roster).unwrap();
        let siblings = pair.map(|wire| {
            let post = room.stage(&roster, wire, 10).unwrap();
            assert_eq!(post.sequence(), 1);
            let id = post.id();
            post.install();
            id
        });
        assert_ne!(siblings[0], siblings[1]);
        room.recheck(&roster).unwrap();
        let next = compose(&room, "next");
        let post = room.stage(&roster, &next, 11).unwrap();
        assert_eq!(post.sequence(), 2);
        let successor = post.id();
        post.install();
        let rows = room.rows().unwrap();
        assert_eq!(rows.len(), 3);
        let texts: BTreeSet<_> = rows
            .iter()
            .filter(|row| row.disputed)
            .map(|row| row.message.as_ref().unwrap().1.text.as_str())
            .collect();
        assert_eq!(texts, BTreeSet::from(["left", "right"]));
        assert!(rows.iter().any(|row| {
            row.slot.key.event() == successor && !row.disputed && row.message.is_some()
        }));
    }
}

#[test]
fn replay_keeps_the_entire_chain_and_original_receipts_in_any_order() {
    let roster = founder();
    let author = grant(&roster, 1);
    let mut writer = General::open(&roster).unwrap();
    let posts = [10, 11, 12, 12 * WEEK].map(|received| {
        let message = message(&received.to_string(), received);
        let wire = writer
            .compose(&roster, &author, &key(41), &message)
            .unwrap();
        let post = writer.stage(&roster, &wire, received).unwrap();
        let event = post.id();
        post.install();
        (event, wire, received)
    });
    let mut room = General::open(&roster).unwrap();
    for (event, wire, received) in posts.iter().rev() {
        let post = room.restore(wire, *received).unwrap();
        assert_eq!(post.id(), *event);
        assert_eq!(post.signing_key(), author.signing_key);
        post.install();
    }
    room.recheck(&roster).unwrap();
    for channel in [&mut writer, &mut room] {
        assert_eq!(channel.history().next_expiry(), None);
        let rows = channel.rows().unwrap();
        assert_eq!(rows.len(), posts.len());
        for (row, (event, wire, received)) in rows.iter().zip(&posts) {
            assert_eq!(row.slot.key.event(), *event);
            assert!(channel.offers(&roster, event));
            let duplicate = channel.stage(&roster, wire, 20 * WEEK).unwrap();
            assert!(!duplicate.fresh());
            duplicate.install();
            assert_eq!(channel.history().received_ms(event), Some(*received));
            let retry = message(&received.to_string(), 20 * WEEK);
            assert_eq!(
                channel.compose(&roster, &author, &key(41), &retry).unwrap(),
                *wire
            );
        }
    }
}

#[test]
fn only_witnessed_posts_cross_a_removal_of_competing_revisions() {
    let founder = founder();
    let left = founder.invite(&key(41), account(2, 2)).unwrap();
    let right = founder.invite(&key(41), account(2, 3)).unwrap();
    let mut room = General::open(&left).unwrap();
    let a = room
        .compose_file(&left, &grant(&left, 2), &key(42), &message("a", 0), OBJECT)
        .unwrap();
    let first = room.stage(&left, &a, 10).unwrap();
    let hidden = first.id();
    first.install();
    assert_eq!(room.file(&hidden), Some(OBJECT));
    let mut peer = General::open(&right).unwrap();
    let revision = grant(&right, 3);
    let b = peer
        .compose(&right, &revision, &key(43), &message("b", 0))
        .unwrap();
    peer.stage(&right, &b, 11).unwrap().install();
    // Only a witnessed position can cross the key dispute.
    let merged = left.merge(right.directory()).unwrap();
    let (heads, skipped) = merged
        .removal_heads(revision.account, &[peer.history()], None)
        .unwrap();
    assert!(skipped.is_empty());
    let cut = merged.remove(&key(1), revision.account, &heads).unwrap();
    room.recheck(&cut).unwrap();
    assert!(room.contains(&hidden));
    assert_eq!(room.file(&hidden), None);
    assert!(!room.offers(&cut, &hidden));
    assert_eq!(room.stage(&cut, &a, 12).err(), Some(Error::Unauthorized));
    let witnessed = room.stage(&cut, &b, 12).unwrap();
    let visible = witnessed.id();
    assert_eq!(witnessed.signing_key(), revision.signing_key);
    witnessed.install();
    assert!(room.offers(&cut, &visible));
    let rows = room.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].slot.key.event(), visible);
}
