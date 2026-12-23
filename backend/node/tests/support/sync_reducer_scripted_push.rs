//! §10: an honest receiver gaining room must restart the session. Only
//! a scripted peer can answer Stored for this same post-cut id after
//! refusing it during this walk. Publish solely the RD observation.
use super::*;

fn reply(l: &mut Side, msg: Message, ranges: &[Range]) {
    let decoded = Message::decode(&msg.encode().unwrap()).unwrap();
    assert_eq!(decoded, msg);
    l.frame(decoded, ranges);
}

fn select_range(l: &mut Side, set: Set, keys: &[Key]) {
    let r = Range::whole(set);
    let fp = summary(keys);
    assert!(matches!(l.work,Work::Fingerprint(x) if x==r));
    l.step(Input::Fingerprint(fp), &[r]);
    l.send(Message::Select(r, fp), &[r]);
}

#[test]
fn scripted_peer_stores_the_same_id_on_the_incomplete_push() {
    evidence::histories("reducer-scripted-push", 100, |tc, t| {
        let body = group(u32::from(tc.draw(gs::integers::<u16>())));
        let cut = tc.draw(gs::integers::<i64>().min_value(1).max_value(1000));
        let mut l = Side::new(0, &body, false, cut);
        let witness = sign_attestation(&seed_sk(SEEDS[0]), body.id()).unwrap();
        select_range(&mut l, Set::Membership, &[Key::Id(record_id(&witness))]);
        reply(&mut l, Message::Equal, &[]);
        l.send(Message::Scope(SyncScope::Full), &[]);
        reply(
            &mut l,
            Message::Scope(SyncScope::Full),
            &[Range::whole(Set::Keys)],
        );
        select_range(&mut l, Set::Keys, &[]);
        let range = Range::whole(Set::Entries);
        reply(&mut l, Message::Equal, &[range]);

        let seq = cut + 1;
        let (key, env) = entry(
            body.id(),
            0,
            seq,
            tc.draw(gs::integers::<usize>().min_value(16).max_value(512)),
        );
        let id = record_id(&env);
        select_range(&mut l, Set::Entries, &[key]);
        reply(&mut l, Message::Ids(vec![]), &[range]);
        assert!(matches!(l.work,Work::Keys(r,None) if r==range));
        l.step(Input::Keys(vec![key]), &[range]);
        assert!(matches!(l.work,Work::Original(k) if k==key));
        l.step(Input::Original(Some(env.clone())), &[range]);
        let Work::Send(Message::Records(batch)) = &l.work else {
            panic!("missing walk offer")
        };
        assert_eq!(batch.records(), std::slice::from_ref(&env));
        let offered = Message::Records(batch.clone());
        l.send(offered.clone(), &[range]);
        reply(
            &mut l,
            Message::Ack(vec![Ack {
                id,
                outcome: Outcome::RefusedCap,
            }]),
            &[],
        );
        l.send(Message::End(range), &[]);
        l.send(Message::Done { complete: false }, &[]);
        reply(&mut l, Message::Done { complete: false }, &[]);
        let Work::Complete(mut c) = l.work else {
            panic!("missing incomplete push")
        };
        assert_eq!(c.scope, SyncScope::Full);
        assert!(!c.complete);
        assert_eq!((c.full_cut, c.clean_through), (None, None));
        assert_eq!(c.push.cursor(), cut);
        assert!(c.push.ready());
        assert!(c.push.due(None, Set::Entries));
        assert!(
            c.push
                .include(seq, None, Set::Entries, key, Some(&env))
                .unwrap()
        );
        let pushed = c.push.flush(Some(seq)).unwrap().unwrap();
        assert_eq!(Message::decode(&pushed.encode().unwrap()).unwrap(), offered);
        let stored = Message::Ack(vec![Ack {
            id,
            outcome: Outcome::Stored,
        }]);
        let Message::Ack(acks) = Message::decode(&stored.encode().unwrap()).unwrap() else {
            unreachable!()
        };
        assert_eq!(
            acks,
            [Ack {
                id,
                outcome: Outcome::Stored
            }]
        );
        assert!(!c.push.ready());
        assert_eq!(c.push.cursor(), cut);
        let k = keeper(DEVICES[0], &l.trust);
        assert_eq!(
            c.push.acknowledge(&k, &l.trust, &acks),
            Ok(Credit {
                ids: vec![id],
                refused: false
            })
        );
        assert!(c.push.ready());
        assert_eq!(c.push.cursor(), seq);
        t.observed(
            "RD",
            "push",
            "outstanding",
            "scriptedStoredAfterRefusal",
            "ready",
        );
    });
}
