use super::*;

const PART: usize = 30 * 1024;

fn epoch_packet(byte: u8) -> ChatPacket {
    ChatPacket {
        packet: vec![0xaa; PART],
        archive: Some(vec![0xff; 768]),
        epoch: Some(vec![byte; PART + 1].into()),
    }
}

async fn page(writer: &mut Session, feed: &Feed, after: u64, through: u64, archived: &[Id]) {
    let Action::ChatPage {
        after: start,
        through: end,
        answer,
    } = writer.next().await
    else {
        panic!("expected ordinary inventory");
    };
    assert_eq!((start, end), (after, through));
    let entries = feed
        .page(start, end)
        .into_iter()
        .map(|(position, id)| (position, id, archived.contains(&id)))
        .collect();
    answer.send(entries).unwrap();
}

async fn offer(reader: &mut Session, expected: &[Id], archived: &[Id], want: Vec<Id>) {
    let Action::ChatOffer(ids, answer) = reader.next().await else {
        panic!("expected ordinary offer");
    };
    let (offered, held): (Vec<_>, Vec<_>) = ids.into_iter().unzip();
    assert_eq!(offered, expected);
    let flags: Vec<_> = expected.iter().map(|id| archived.contains(id)).collect();
    assert_eq!(held, flags);
    answer.send(want).unwrap();
}

async fn send(writer: &mut Session, reader: &mut Session, expected: Id, decision: Ack) {
    let Action::ChatRead(id, true, answer) = writer.next().await else {
        panic!("expected ordinary read");
    };
    assert_eq!(id, expected);
    let packet = ChatPacket {
        packet: (0..=255).cycle().take(30 * 1024).collect(),
        archive: Some((0..=255).rev().cycle().take(768).collect()),
        epoch: None,
    };
    answer.send(Some(packet.clone())).unwrap();
    let Action::ChatReceive(id, bytes, answer) = reader.next().await else {
        panic!("expected encrypted packet");
    };
    assert_eq!(id, expected);
    assert_eq!(bytes, packet);
    answer.send(decision.clone()).unwrap();
    let Action::ChatResult(id, result) = writer.next().await else {
        panic!("expected ordinary receipt");
    };
    assert_eq!((id, result), (expected, decision));
}

#[tokio::test]
async fn only_readers_with_an_account_key_advertise_hpke() {
    for hpke in [false, true] {
        with_links(async |ab, peer| {
            let safe = Feed::default();
            let chat = Feed::default();
            let mut reader = Session::open(&safe, Some((&chat, hpke)), ab);
            reader.controls(&[]).await;
            let id = [3; 32];
            let event = hex::encode(id);
            let request = json!({"chat_offer":[event]});
            let offered = [id];
            let (answer, ()) = tokio::join!(
                transport::query::<Value>(&peer, &request),
                offer(&mut reader, &offered, &[], vec![id])
            );
            let mut expected = json!({"chat_want":[event]});
            if hpke {
                expected["chat_hpke"] = json!(true);
            }
            assert_eq!(answer.unwrap(), expected);
            chat.seek_chat([id].into_iter());
            let lookup = if hpke {
                hpke_lookup(id)
            } else {
                chat_lookup(id)
            };
            reply(&peer, lookup, json!({"chat":[event,"00"]})).await;
            let Action::ChatReceive(found, packet, answer) = reader.next().await else {
                panic!("expected an exporter-only post");
            };
            assert_eq!(found, id);
            assert_eq!((packet.archive, packet.epoch), (None, None));
            answer.send(Ack::ACCEPTED).unwrap();
        })
        .await;
    }
}

#[tokio::test]
async fn a_legacy_requester_gets_only_exporter_posts_by_push_and_lookup() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = History::new(1..=1).feed;
        let mut holder = Session::hpke(&safe, &chat, ab);
        holder.controls(&[]).await;
        let id = [1; 32];
        let event = hex::encode(id);
        let exporter = ChatPacket {
            packet: vec![0xab],
            archive: None,
            epoch: None,
        };
        let post = json!({"chat":[event,"ab"]});
        page(&mut holder, &chat, 0, 1, &[]).await;
        reply(
            &peer,
            json!({"chat_offer":[event]}),
            json!({"chat_want":[event]}),
        )
        .await;
        let Action::ChatRead(found, false, answer) = holder.next().await else {
            panic!("expected an exporter-only read");
        };
        assert_eq!(found, id);
        answer.send(Some(exporter.clone())).unwrap();
        reply(&peer, post.clone(), json!(Ack::ACCEPTED)).await;
        assert!(matches!(
            holder.next().await,
            Action::ChatResult(_, Ack::ACCEPTED)
        ));

        let request = chat_lookup(id);
        for packet in [
            epoch_packet(7),
            ChatPacket {
                archive: Some(vec![1]),
                ..exporter.clone()
            },
            exporter,
        ] {
            let valid = packet.archive.is_none() && packet.epoch.is_none();
            let (reply, ()) = tokio::join!(transport::query::<Value>(&peer, &request), async {
                let Action::ChatRead(found, false, answer) = holder.next().await else {
                    panic!("expected an exporter-only lookup");
                };
                assert_eq!(found, id);
                answer.send(Some(packet)).unwrap();
            });
            let reply = reply.unwrap();
            if valid {
                assert_eq!(reply, post);
            } else {
                assert_eq!(reply["code"], "refused");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn only_a_post_receipt_allows_reusing_its_epoch_on_the_link() {
    with_links(async |ab, ba| {
        let safe = Feed::default();
        let chat = History::new(1..=4).feed;
        let incoming = Feed::default();
        let mut writer = Session::connect(&safe, Some(&chat), ab);
        let mut reader = Session::hpke(&safe, &incoming, ba);
        reader.controls(&[]).await;
        writer.controls(&[]).await;
        let ids = [4, 3, 2, 1].map(|n| [n; 32]);
        page(&mut writer, &chat, 0, 4, &ids).await;
        offer(&mut reader, &ids, &ids, ids.to_vec()).await;
        for (expected, byte, ack) in [
            (ids[0], 7, busy()),
            (ids[1], 7, Ack::ACCEPTED),
            (ids[2], 8, Ack::ACCEPTED),
            (ids[3], 7, Ack::ACCEPTED),
        ] {
            let Action::ChatRead(id, true, answer) = writer.next().await else {
                panic!("expected ordinary read");
            };
            assert_eq!(id, expected);
            // Equal bytes in separate allocations must hit the same cache.
            let mut packet = epoch_packet(byte);
            answer.send(Some(packet.clone())).unwrap();
            let Action::ChatReceive(found, received, answer) = reader.next().await else {
                panic!("expected the assembled post");
            };
            if expected == ids[3] {
                packet.epoch = None;
            }
            assert_eq!((found, received), (id, packet));
            answer.send(ack.clone()).unwrap();
            assert!(
                matches!(writer.next().await, Action::ChatResult(found, result)
                if found == id && result == ack)
            );
        }
    })
    .await;
}

#[tokio::test]
async fn unsupported_epoch_operation_falls_back_to_the_original_chat_post() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = History::new(1..=2).feed;
        let mut writer = Session::connect(&safe, Some(&chat), ab);
        writer.controls(&[]).await;
        let ids = [2, 1].map(|n| hex::encode([n; 32]));
        let digest = blake3::hash(&[0xab]).to_hex().to_string();
        let part = json!({"chat_epoch":[digest,0,1,"ab"]});
        for (index, expected) in [&ids[0], &ids[0], &ids[1]].into_iter().enumerate() {
            if index < 2 {
                page(&mut writer, &chat, 0, 2, &[]).await;
                reply(&peer, json!({"chat_offer":ids}), json!({"chat_want":ids,"chat_hpke":true})).await;
            }
            let Action::ChatRead(id, true, answer) = writer.next().await else {
                panic!("expected ordinary read");
            };
            assert_eq!(&hex::encode(id), expected);
            answer
                .send(Some(ChatPacket {
                    packet: vec![0xff],
                    archive: None,
                    epoch: Some([0xab].into()),
                }))
                .unwrap();
            if index == 0 {
                // An ordinary refusal cannot disable epochs or trigger a
                // second read under weaker encryption.
                reply(
                    &peer,
                    part.clone(),
                    json!({"result":"rejected","reason":"unsupported network packet","code":"unsupported"}),
                )
                .await;
                chat.refresh();
                continue;
            }
            if index == 1 {
                reply(
                    &peer,
                    part.clone(),
                    json!({"result":"deferred","reason":"unsupported network packet"}),
                )
                .await;
            }
            reply(&peer, json!({"chat":[expected,"ff"]}), json!(Ack::ACCEPTED)).await;
            assert!(matches!(
                writer.next().await,
                Action::ChatResult(_, Ack::ACCEPTED)
            ));
        }
    })
    .await;
}

#[tokio::test]
async fn only_a_matching_post_consumes_a_complete_epoch_independently_of_controls() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = Feed::default();
        let mut reader = Session::hpke(&safe, &chat, ab);
        reader.controls(&[]).await;
        let id = [9; 32];
        let event = hex::encode(id);
        let bytes = vec![0xab; PART + 1];
        let digest = blake3::hash(&bytes).to_hex().to_string();
        let first = json!({"chat_epoch":[digest,0,bytes.len(),"ab".repeat(PART)]});
        let last = json!({"chat_epoch":[digest,PART,bytes.len(),"ab"]});
        let post = json!({"chat":[event,"ff"],"chat_epoch_id":digest});
        for invalid in [
            json!({"chat_epoch":[event,PART,bytes.len(),"ab"]}),
            json!({"chat_epoch":[digest,PART,bytes.len()+1,"abab"]}),
            json!({"chat_epoch":[digest,PART-1,bytes.len(),"abab"]}),
            json!({"chat_epoch":[digest,PART,bytes.len(),"ac"]}),
        ] {
            assert_eq!(
                transport::exchange(&peer, &first).await.unwrap(),
                Ack::ACCEPTED
            );
            for request in [&invalid, &last, &post] {
                let reply: Value = transport::query(&peer, request).await.unwrap();
                assert_eq!(reply["code"], "refused");
            }
        }
        let proof = "cd".repeat(PART);
        for request in [json!({"control_part":proof}), first] {
            assert_eq!(
                transport::exchange(&peer, &request).await.unwrap(),
                Ack::ACCEPTED
            );
        }
        // Keep a file response open while both writers finish their proofs.
        let request = lalia::network_sync::FileRequest {
            event: id,
            offset: 0,
            via: vec![reader.source.endpoint],
        };
        let _recv = request.open(&peer).await.unwrap();
        let Action::ChatFile(received, _send) = reader.next().await else {
            panic!("expected file request");
        };
        assert_eq!(received, request);
        let incomplete: Value = transport::query(&peer, &post).await.unwrap();
        assert_eq!(incomplete["code"], "refused");
        let control = json!({"control":"ef"});
        let (ack, ()) = tokio::join!(transport::exchange(&peer, &control), async {
            let Action::Control(received, answer) = reader.next().await else {
                panic!("expected the assembled control");
            };
            assert_eq!(received, proof + "ef");
            answer.send(Ack::ACCEPTED).unwrap();
        });
        assert_eq!(ack.unwrap(), Ack::ACCEPTED);
        assert_eq!(
            transport::exchange(&peer, &last).await.unwrap(),
            Ack::ACCEPTED
        );
        let wrong = json!({"chat":[event,"ff"],"chat_epoch_id":event});
        let reply: Value = transport::query(&peer, &wrong).await.unwrap();
        assert_eq!(reply["code"], "refused");
        for (request, expected) in [
            (json!({"chat":[event,"ff"]}), None),
            (post.clone(), Some(bytes)),
        ] {
            let (ack, ()) = tokio::join!(transport::exchange(&peer, &request), async {
                let Action::ChatReceive(found, packet, answer) = reader.next().await else {
                    panic!("expected a post");
                };
                assert_eq!(found, id);
                assert_eq!(packet.epoch.as_deref(), expected.as_deref());
                answer.send(Ack::ACCEPTED).unwrap();
            });
            assert_eq!(ack.unwrap(), Ack::ACCEPTED);
        }
        let replay: Value = transport::query(&peer, &post).await.unwrap();
        assert_eq!(replay["code"], "refused");
    })
    .await;
}

#[tokio::test]
async fn simultaneous_lookups_recheck_the_event_for_every_manifest_chunk() {
    async fn serve(session: &mut Session, ours: Id, theirs: Id) {
        let mut reads = 0;
        let mut received = false;
        for _ in 0..4 {
            match session.next().await {
                Action::ChatRead(id, true, answer) => {
                    assert_eq!(id, ours);
                    reads += 1;
                    answer.send(Some(epoch_packet(id[0]))).unwrap();
                }
                Action::ChatReceive(id, packet, answer) => {
                    assert_eq!(id, theirs);
                    assert_eq!(packet, epoch_packet(id[0]));
                    received = true;
                    answer.send(Ack::ACCEPTED).unwrap();
                }
                _ => panic!("expected only lookup activity"),
            }
        }
        assert_eq!(reads, 3);
        assert!(received);
    }

    with_links(async |ab, ba| {
        let safe = Feed::default();
        let a = Feed::default();
        let b = Feed::default();
        let mut left = Session::hpke(&safe, &a, ab);
        let mut right = Session::hpke(&safe, &b, ba);
        left.controls(&[]).await;
        right.controls(&[]).await;
        let [ours, theirs] = [1, 2].map(|n| [n; 32]);
        a.seek_chat([theirs].into_iter());
        b.seek_chat([ours].into_iter());
        tokio::join!(
            serve(&mut left, ours, theirs),
            serve(&mut right, theirs, ours)
        );
    })
    .await;
}

#[tokio::test]
async fn a_chunk_selector_cannot_read_a_changed_or_withdrawn_manifest() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = Feed::default();
        let mut holder = Session::connect(&safe, Some(&chat), ab);
        holder.controls(&[]).await;
        let id = [7; 32];
        let packet = epoch_packet(7);
        let digest = blake3::hash(packet.epoch.as_deref().unwrap())
            .to_hex()
            .to_string();
        let selector =
            |offset| json!({"chat_fetch":format!("epoch:{}:{digest}:{offset}", hex::encode(id)),"chat_hpke":true});
        let missing = json!({"result":"deferred","code":"not_held","reason":"not held"});
        let invalid =
            json!({"result":"deferred","code":"refused","reason":"invalid network packet"});
        for (offset, local, expected) in [
            (
                0,
                Some(packet.clone()),
                json!({"chat_epoch":[digest,0,PART+1,"07".repeat(PART)]}),
            ),
            (PART, Some(epoch_packet(8)), missing.clone()),
            (PART, None, missing),
            (2 * PART, Some(packet.clone()), invalid),
            (
                PART,
                Some(packet),
                json!({"chat_epoch":[digest,PART,PART+1,"07"]}),
            ),
        ] {
            let request = selector(offset);
            let (reply, ()) = tokio::join!(transport::query::<Value>(&peer, &request), async {
                let Action::ChatRead(found, true, answer) = holder.next().await else {
                    panic!("expected a fresh authorization");
                };
                assert_eq!(found, id);
                answer.send(local).unwrap();
            });
            assert_eq!(reply.unwrap(), expected);
        }
    })
    .await;
}

#[tokio::test]
async fn lookup_never_admits_a_substituted_missing_or_stale_epoch() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = Feed::default();
        let mut reader = Session::hpke(&safe, &chat, ab);
        reader.controls(&[]).await;
        let [wrong, corrupt, missing, stale, fresh] = [1, 2, 3, 4, 5].map(|n| [n; 32]);
        let digest = blake3::hash(&[0xab]).to_hex().to_string();
        let other = blake3::hash(&[0xcd]).to_hex().to_string();
        chat.seek_chat([wrong, corrupt, missing, stale].into_iter());
        for (id, chunk) in [
            (wrong, json!({"chat_epoch":[other,0,1,"cd"]})),
            (corrupt, json!({"chat_epoch":[digest,0,1,"cd"]})),
            (missing, json!({"result":"deferred","reason":"not held"})),
            (stale, json!({"chat_epoch":[digest,0,1,"ab"]})),
        ] {
            let event = hex::encode(id);
            reply(
                &peer,
                hpke_lookup(id),
                json!({"chat":[event,"ff"],"chat_epoch_id":digest}),
            )
            .await;
            transport::answer(
                &peer,
                |request: Value| {
                    assert_eq!(
                        request,
                        json!({"chat_fetch":format!("epoch:{event}:{digest}:0"),"chat_hpke":true})
                    );
                    if id == stale {
                        chat.seek_chat([fresh].into_iter());
                    }
                    std::future::ready(chunk)
                },
                || panic!("expected an epoch selector"),
            )
            .await
            .unwrap();
        }
        reply(
            &peer,
            hpke_lookup(fresh),
            json!({"chat":[hex::encode(fresh),"ff"]}),
        )
        .await;
        let Action::ChatReceive(id, packet, answer) = reader.next().await else {
            panic!("expected only the current post");
        };
        assert_eq!(id, fresh);
        assert!(packet.epoch.is_none());
        answer.send(Ack::ACCEPTED).unwrap();
    })
    .await;
}

#[tokio::test]
async fn controls_then_paged_ordinary_history_live_updates_and_reoffers() {
    with_links(async |ab, ba| {
        let safe = Feed::default();
        let mut chat = History::new(1..=65).feed;
        let remote = Feed::default();
        let incoming = Feed::default();
        let mut writer = Session::connect(&safe, Some(&chat), ab);
        let mut reader = Session::hpke(&remote, &incoming, ba);
        reader.controls(&[]).await;
        writer.offer_proof(&mut reader, "grant").await;
        let Action::Control(proof, answer) = reader.next().await else {
            panic!("expected controls before ordinary posts");
        };
        assert_eq!(proof, "grant");
        answer.send(Ack::ACCEPTED).unwrap();

        let ids: Vec<_> = (1..=65).rev().map(|n| [n; 32]).collect();
        let archived = [ids[0], ids[1], ids[63]];
        page(&mut writer, &chat, 0, 65, &archived).await;
        offer(
            &mut reader,
            &ids[..64],
            &archived,
            vec![ids[63], ids[1], ids[0]],
        )
        .await;
        send(&mut writer, &mut reader, ids[0], Ack::ACCEPTED).await;
        send(&mut writer, &mut reader, ids[1], busy()).await;
        send(&mut writer, &mut reader, ids[63], busy()).await;
        page(&mut writer, &chat, 0, 1, &[]).await;
        offer(&mut reader, &ids[64..], &[], vec![]).await;

        let fresh = [66; 32];
        chat.publish(fresh);
        page(&mut writer, &chat, 65, 66, &[fresh]).await;
        offer(&mut reader, &[fresh], &[fresh], vec![fresh]).await;
        send(&mut writer, &mut reader, fresh, Ack::ACCEPTED).await;

        // A receiver nudge compacts the page to the deferred positions.
        // The envelope for the second one moves from bit 63 to bit 1.
        incoming.refresh();
        page(&mut writer, &chat, 0, 64, &archived).await;
        offer(&mut reader, &[ids[1], ids[63]], &archived, vec![ids[63]]).await;
        send(&mut writer, &mut reader, ids[63], Ack::ACCEPTED).await;

        for controls in [false, true] {
            if controls {
                safe.refresh();
                writer.controls(&[]).await;
            } else {
                chat.refresh();
            }
            let archived = [fresh, ids[0], ids[1], ids[63]];
            page(&mut writer, &chat, 0, 66, &archived).await;
            let newest: Vec<_> = (3..=66).rev().map(|n| [n; 32]).collect();
            offer(&mut reader, &newest, &archived, vec![]).await;
            page(&mut writer, &chat, 0, 2, &archived).await;
            offer(&mut reader, &ids[63..], &archived, vec![]).await;
        }
    })
    .await;
}

#[tokio::test]
async fn text_and_safe_only_links_never_consult_an_ordinary_feed() {
    for protocol in [transport::TEXT_ALPN, transport::ALPN] {
        with_protocol(protocol, async |ab, peer| {
            let safe = Feed::default();
            let mut chat = History::new(1..=2).feed;
            let mut session = if protocol == transport::TEXT_ALPN {
                Session::hpke(&safe, &chat, ab)
            } else {
                Session::start(&safe, ab)
            };
            session.controls(&[]).await;
            chat.publish([3; 32]);
            chat.refresh();
            let id = hex::encode([1; 32]);
            for request in [
                json!({"chat_offer":[id]}),
                json!({"chat_offer":[id],"chat_archived":"0000000000000001"}),
                json!({"chat":[id,"00"]}),
                json!({"chat":[id,"00"],"chat_archive":"ff"}),
                json!({"chat":[id,"00"],"chat_epoch_id":id}),
                json!({"chat_epoch":[id,0,1,"00"]}),
                json!({"chat_fetch":format!("epoch:{id}:{id}:0"),"chat_hpke":true}),
                json!({"chat_fetch":format!("id:{id}"),"chat_hpke":true}),
                json!({"chat_fetch":"deferred"}),
                json!({"chat_fetch":id}),
            ] {
                let result: Value = transport::query(&peer, &request).await.unwrap();
                assert_eq!(result["code"], "unsupported");
            }
            // The next operation on the wire must be a Safe controls pass.
            safe.refresh();
            session.controls(&[[4; 32]]).await;
            reply(
                &peer,
                json!({"controls":[hex::encode([4; 32])]}),
                json!({"want":[]}),
            )
            .await;
            assert!(session.events.is_empty());
        })
        .await;
    }
}

#[tokio::test]
async fn stalled_then_unsupported_ordinary_inventory_leaves_safe_and_controls_live() {
    with_links(async |ab, peer| {
        let mut safe = Feed::default();
        let mut chat = History::new(1..=1).feed;
        let mut writer = Session::connect(&safe, Some(&chat), ab);
        writer.controls(&[]).await;
        page(&mut writer, &chat, 0, 1, &[]).await;
        let (mut send, mut recv) = peer.accept_bi().await.unwrap();
        let request: Value =
            serde_json::from_slice(&recv.read_to_end(lalia::MAX_ENVELOPE).await.unwrap()).unwrap();
        let id = hex::encode([1; 32]);
        assert_eq!(request, json!({"chat_offer":[id]}));

        // Safe can make progress even before the other peer replies.
        safe.publish([1; 32]);
        let Action::Page { answer, .. } = writer.next().await else {
            panic!("ordinary inventory blocked Safe");
        };
        answer.send(safe.page(0, 1)).unwrap();
        reply(&peer, json!({"offer":[id]}), json!({"want":[]})).await;
        send.write_all(br#"{"result":"deferred","reason":"unsupported network packet"}"#)
            .await
            .unwrap();
        send.finish().unwrap();
        chat.publish([2; 32]);
        safe.refresh();
        writer.controls(&[[3; 32]]).await;
        reply(
            &peer,
            json!({"controls":[hex::encode([3; 32])]}),
            json!({"want":[]}),
        )
        .await;
        let Action::Page { answer, .. } = writer.next().await else {
            panic!("legacy reader should receive only Safe");
        };
        answer.send(safe.page(0, 1)).unwrap();
        reply(&peer, json!({"offer":[id]}), json!({"want":[id]})).await;
        let Action::Read(post, answer) = writer.next().await else {
            panic!("expected Safe post");
        };
        answer.send(Some(wire(post))).unwrap();
        reply(&peer, json!(wire(post)), json!(Ack::ACCEPTED)).await;
        assert!(matches!(
            writer.next().await,
            Action::Result(_, _, Ack::ACCEPTED)
        ));
    })
    .await;
}

#[tokio::test]
async fn only_a_valid_ordinary_subset_authorizes_reads() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = History::new(1..=1).feed;
        let mut writer = Session::connect(&safe, Some(&chat), ab);
        writer.controls(&[]).await;
        let id = hex::encode([1; 32]);
        let inventory = json!({"chat_offer":[id]});
        for invalid in [
            json!({"want":[id]}),
            json!({"chat_want":[id,id]}),
            json!({"chat_want":[hex::encode([2; 32])]}),
            json!({"chat_want":[id],"want":[]}),
            json!({"chat_want":[id],"chat_hpke":null}),
            json!({"chat_want":[id],"chat_hpke":"true"}),
        ] {
            page(&mut writer, &chat, 0, 1, &[]).await;
            reply(&peer, inventory.clone(), invalid).await;
            chat.refresh();
        }
        page(&mut writer, &chat, 0, 1, &[]).await;
        reply(&peer, inventory.clone(), json!({"chat_want":[id]})).await;
        let Action::ChatRead(_, false, answer) = writer.next().await else {
            panic!("expected an ordinary read");
        };
        // Oversized bytes must not reach the peer or produce a receipt.
        answer
            .send(Some(ChatPacket {
                packet: vec![0; 30 * 1024 + 1],
                archive: None,
                epoch: None,
            }))
            .unwrap();
        chat.refresh();
        page(&mut writer, &chat, 0, 1, &[]).await;
        reply(&peer, inventory, json!({"chat_want":[]})).await;
    })
    .await;
}

#[tokio::test]
async fn malformed_ordinary_requests_never_reach_the_driver() {
    with_links(async |ab, peer| {
        let safe = Feed::default();
        let chat = Feed::default();
        let mut reader = Session::hpke(&safe, &chat, ab);
        reader.controls(&[]).await;
        let id = "ab".repeat(32);
        for request in [
            json!({"chat_offer":[id.to_uppercase()]}),
            json!({"chat_offer":[id,id]}),
            json!({"chat_offer":vec![id.clone();65]}),
            json!({"chat_offer":[id],"offer":[]}),
            json!({"chat_offer":[id],"chat_archived":null}),
            json!({"chat_offer":[id],"chat_archived":1}),
            json!({"chat_offer":[id],"chat_archived":"1"}),
            json!({"chat_offer":[id],"chat_archived":"0000000000000002"}),
            json!({"chat_offer":[],"chat_archived":"0000000000000001"}),
            json!({"chat_offer":[id,id],"chat_archived":"0000000000000001"}),
            json!({"chat":[id,"00"],"chat_archived":"0000000000000001"}),
            json!({"chat":[id,"00"],"safe":"00"}),
            json!({"safe":"00","chat_archive":"00"}),
            json!({"chat_offer":[id],"chat_archive":"00"}),
            json!({"chat":[id,"00"],"chat_archive":null}),
            json!({"chat":[id,"00"],"chat_archive":["00"]}),
            json!({"chat":[id,"00"],"chat_archive":""}),
            json!({"chat":[id,"00"],"chat_archive":"a"}),
            json!({"chat":[id,"00"],"chat_archive":"AB"}),
            json!({"chat":[id,"00"],"chat_archive":"gg"}),
            json!({"chat":[id,"00"],"chat_archive":"00".repeat(769)}),
            json!({"chat":[id,"00"],"chat_epoch_id":null}),
            json!({"chat":[id,"00"],"chat_epoch_id":"ab"}),
            json!({"chat":[id,"00"],"chat_epoch_id":id}),
            json!({"chat_epoch":[id,0,1,"00"],"chat":[id,"00"]}),
            json!({"chat_epoch":[id,0,1,"00"],"chat_epoch_id":id}),
            json!({"chat_epoch":[id,0,1,"00"],"requires":["critical"]}),
            json!({"chat_epoch":[id,0,0,""]}),
            json!({"chat_epoch":[id,0,1,"00"]}),
            json!({"chat_epoch":[id,0,2,"00"]}),
            json!({"chat_epoch":[id,1,2,"00"]}),
            json!({"chat_epoch":[id,0,30*1024+1,"00".repeat(30*1024+1)]}),
            json!({"chat_epoch":[id,0,128*1024*1024+1,"00".repeat(30*1024)]}),
            json!({"chat_epoch":[id,0,30*1024+1,"AB".repeat(30*1024)]}),
            json!({"chat_epoch":[id.to_uppercase(),0,30*1024+1,"00".repeat(30*1024)]}),
            json!({"chat":[id,"00"],"requires":["new"]}),
            json!({"chat":[id,"00","extra"]}),
            json!({"chat":[id.to_uppercase(),"00"]}),
            json!({"chat":["ab","00"]}),
            json!({"chat":[id,""]}),
            json!({"chat":[id,"a"]}),
            json!({"chat":[id,"AB"]}),
            json!({"chat":[id,"gg"]}),
            json!({"chat":[id,"00".repeat(30 * 1024 + 1)]}),
            json!({"chat_fetch":id}),
        ] {
            let result: Value = transport::query(&peer, &request).await.unwrap();
            assert_eq!(result["code"], "refused", "{request}");
        }
        assert!(reader.events.is_empty());
    })
    .await;
}

#[tokio::test]
async fn relaying_a_push_by_lookup_preserves_the_archive_or_its_absence() {
    let safe = Feed::default();
    let chat = Feed::default();
    let id = [0xab; 32];
    let posts = [
        json!({"chat":[hex::encode(id),"00ff"]}),
        json!({"chat":[hex::encode(id),"00ff"],"chat_archive":"80ab00ff"}),
    ];
    let mut received = Vec::new();
    with_links(async |link, sender| {
        let mut relay = Session::connect(&safe, Some(&chat), link);
        relay.controls(&[]).await;
        for post in &posts {
            let (ack, ()) = tokio::join!(transport::exchange(&sender, post), async {
                let Action::ChatReceive(found, packet, answer) = relay.next().await else {
                    panic!("expected valid encrypted packet");
                };
                assert_eq!(found, id);
                assert_eq!(packet.packet, [0, 255]);
                received.push(packet);
                answer.send(Ack::ACCEPTED).unwrap();
            });
            assert_eq!(ack.unwrap(), Ack::ACCEPTED);
        }
    })
    .await;
    assert_eq!(received[0].archive, None);
    assert_eq!(received[1].archive, Some(vec![0x80, 0xab, 0, 0xff]));
    with_links(async |link, reader| {
        let mut relay = Session::connect(&safe, Some(&chat), link);
        relay.controls(&[]).await;
        let request = hpke_lookup(id);
        for (packet, post) in received.into_iter().zip(posts) {
            let (reply, ()) = tokio::join!(transport::query::<Value>(&reader, &request), async {
                let Action::ChatRead(found, true, answer) = relay.next().await else {
                    panic!("expected a relay read");
                };
                assert_eq!(found, id);
                answer.send(Some(packet)).unwrap();
            });
            assert_eq!(reply.unwrap(), post);
        }
    })
    .await;
}
