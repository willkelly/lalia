use super::*;
use signed::Value::Bool;

// Build a future writer's proof independently of Statement::control.
fn sign(change: &mut Change, signer: u8) {
    sign_at(change, signer, u64::from(FOUNDER_CONTROL_LEVEL) + 1)
}

fn sign_at(change: &mut Change, signer: u8, level: u64) {
    let Action::Control {
        conversation,
        scope,
        effect,
        critical,
        feature,
        payload,
    } = &change.action
    else {
        panic!()
    };
    let fields = [
        bytes(NET),
        bytes(records::set_root("parents", &change.parents).unwrap()),
        bytes(change.issuers[0]),
        bytes(*conversation),
        Text(scope.clone()),
        Text(effect.clone()),
        Bool(*critical),
        Text(feature.clone()),
        Bytes(payload.clone()),
        Array(vec![]),
        Map(
            if *critical || scope != "generalFeature" || effect != "add" {
                vec![("introduced".into(), Unsigned(level))]
            } else {
                vec![]
            },
        ),
    ];
    change.wire = signed::sign("netControl", &fields, &[&key(signer)]).unwrap();
    change.id = signed::verify(&change.wire, &[public(&key(signer))], &[])
        .unwrap()
        .id();
}

pub(super) fn future(base: &Roster) -> Change {
    control(base, false, "future")
}

fn founder_control(base: &Roster, parents: Vec<Id>, action: Action) -> Change {
    let mut change = Change {
        id: [0; 32],
        issuers: vec![live(base, 1).account],
        parents,
        action,
        wire: vec![],
    };
    sign(&mut change, 1);
    change
}

fn control(base: &Roster, critical: bool, feature: &str) -> Change {
    founder_control(
        base,
        vec![base.pin().genesis],
        Action::Control {
            conversation: base.general_conversation().unwrap_or(SAFE),
            scope: "generalFeature".into(),
            effect: "add".into(),
            critical,
            feature: feature.into(),
            // Even a verbatim known grant confers nothing under another name.
            payload: signed::encode(&policy("#general", &["edit"])).unwrap(),
        },
    )
}

pub(super) fn causal(base: &Roster, critical: bool) -> Change {
    founder_control(
        base,
        base.history_frontier(),
        Action::Control {
            conversation: SAFE,
            scope: "membership".into(),
            effect: "replace".into(),
            critical,
            feature: "generalNotes".into(),
            payload: vec![0xff, 0, 1],
        },
    )
}

fn proof(change: Change) -> Vec<u8> {
    serde_json::to_vec(&Proof::Change(change)).unwrap()
}

#[test]
fn sign_in_review_stops_on_network_and_account_pauses() {
    use crate::roster::{replacement::fixture::enrolled, signin::tests::check_review};
    let (base, _, _) = enrolled();
    let account = live(&base, 1).account;
    let paused = base.append(&proof(causal(&base, true))).unwrap();
    assert!(paused.requires_update());
    assert!(paused.history_key(&account).is_some());
    check_review(&base, &paused, false);
    let frozen = base
        .append(&proof(accounts::control(&base, 1, "replace", false)))
        .unwrap();
    assert!(!frozen.requires_update());
    assert!(frozen.account_requires_update(&account));
    assert!(frozen.history_key(&account).is_none());
    check_review(&base, &frozen, false);
}

#[test]
fn sign_in_reserves_only_actual_holder_keys_in_its_own_past() {
    use crate::roster::{
        replacement::fixture::enrolled,
        signin::{Request, tests::add},
    };
    let (base, _, enrollment) = enrolled();
    let revision = live(&base, 1).account;
    let reserved = endpoint(2);
    let held = base.grant_holder(&key(1), reserved).unwrap();
    let retired = held.retire_holder(&key(1), reserved).unwrap();
    for view in [&held, &retired] {
        let result = Request::new(
            view,
            revision,
            enrollment.service,
            &pairing::request(view.pin(), revision, 2),
            [3; 32],
        );
        assert!(matches!(result, Err(Error::IdentityConflict)));
    }
    let added = add(&base, 2, 3);
    for union in [
        held.merge(added.directory()).unwrap(),
        added.merge(held.directory()).unwrap(),
    ] {
        assert_eq!(live(&union, 2), live(&added, 2));
        assert!(!union.permits_holder(&reserved));
    }
    let mut ignored = held.directory.changes[0].clone();
    sign_at(&mut ignored, 1, 2);
    let earlier = base.append(&proof(ignored)).unwrap();
    assert!(earlier.ignored_founder_control().is_some());
    assert_eq!(live(&add(&earlier, 2, 3), 2), live(&added, 2));
}

#[test]
fn holder_requires_exact_founder_grant_and_cannot_act_as_a_member() {
    let base = text_only_general();
    let endpoint = public(&key(70));
    let mut expected = founder_control(
        &base,
        base.history_frontier(),
        Action::Control {
            conversation: base.pin().genesis,
            scope: "historyStorage".into(),
            effect: "grant".into(),
            critical: true,
            feature: "holderKey".into(),
            payload: endpoint.to_vec(),
        },
    );
    sign_at(&mut expected, 1, 3);
    let granted = base.grant_holder(&key(1), endpoint).unwrap();
    assert_eq!(granted.control(&expected.id), Some(proof(expected.clone())));
    let joined = base.invite(&key(41), account(2)).unwrap();
    let member = live(&joined, 2);
    let trusted = joined.trust(&key(1), member.account).unwrap();
    check_authority(&base, &trusted, &member, expected.clone());
    assert_eq!(
        trusted.grant_holder(&key(2), endpoint).unwrap_err(),
        Error::Unauthorized
    );
    assert_eq!(
        base.grant_holder(&key(1), [0; 32]).unwrap_err(),
        Error::InvalidProof
    );
    assert!(granted.permits_holder(&endpoint));
    assert!(granted.active(&endpoint).is_none());
    assert_eq!(granted.grants(), base.grants());
    assert!(
        granted
            .direct_peer(&endpoint, live(&base, 1).account)
            .is_none()
    );
    assert!(granted.invite(&key(70), account(3)).is_err());
    assert!(granted.trust(&key(70), member.account).is_err());
    assert_eq!(
        granted.grant_holder(&key(1), endpoint).unwrap().tip(),
        granted.tip()
    );

    for level in [2, u64::from(FOUNDER_CONTROL_LEVEL) + 1] {
        let mut change = expected.clone();
        sign_at(&mut change, 1, level);
        let seen = granted.append(&proof(change)).unwrap();
        assert_eq!(seen.requires_update(), level > 3);
        assert_eq!(seen.permits_holder(&endpoint), level == 2);
    }
    let mut extra = expected.clone();
    extra.wire = resign(&extra.wire, 1, |fields| {
        let Map(extensions) = &mut fields[10] else {
            panic!()
        };
        extensions.push(("future".into(), Null));
    });
    extra.id = signed::verify(&extra.wire, &[base.pin().initial_key], &[])
        .unwrap()
        .id();
    let ignored = base.append(&proof(extra)).unwrap();
    assert!(!ignored.permits_holder(&endpoint));
    assert!(ignored.ignored_founder_control().is_some());
    let mut altered = expected;
    let Action::Control { effect, .. } = &mut altered.action else {
        panic!()
    };
    *effect = "retire".into();
    assert_eq!(
        granted.append(&proof(altered)).unwrap_err(),
        Error::InvalidProof
    );
    let founder = live(&base, 1).account;
    let concurrent = base.rotate_root(founder, &key(1), &key(8)).unwrap();
    for union in [
        concurrent.merge(granted.directory()),
        granted.merge(concurrent.directory()),
    ] {
        let union = union.unwrap();
        assert_eq!(
            union.holders().collect::<Vec<_>>(),
            [(endpoint, Holder::Lapsed)]
        );
        assert!(!union.permits_holder(&endpoint));
    }
    let rotated = granted.rotate_root(founder, &key(1), &key(8)).unwrap();
    assert!(!rotated.permits_holder(&endpoint));
    let renewed = rotated.grant_holder(&key(8), endpoint).unwrap();
    assert!(renewed.permits_holder(&endpoint));
    let unseen = granted.retire_holder(&key(1), endpoint).unwrap();
    for union in [
        renewed.merge(unseen.directory()),
        unseen.merge(renewed.directory()),
    ] {
        let union = union.unwrap();
        assert_eq!(
            union.holders().collect::<Vec<_>>(),
            [(endpoint, Holder::Retired)]
        );
        assert!(!union.permits_holder(&endpoint));
    }
    let sibling = granted.rotate_root(founder, &key(1), &key(9)).unwrap();
    let disputed = renewed.merge(sibling.directory()).unwrap();
    assert!(!disputed.permits_holder(&endpoint));
    assert!(disputed.grant_holder(&key(8), endpoint).is_err());
    assert!(rotated.retire_holder(&key(1), endpoint).is_err());
    let retired = rotated.retire_holder(&key(8), endpoint).unwrap();
    assert!(!retired.permits_holder(&endpoint));
    assert!(retired.grant_holder(&key(8), endpoint).is_err());
    assert!(
        retired
            .history_view(&granted.history_frontier())
            .unwrap()
            .permits_holder(&endpoint)
    );
}

#[test]
fn discord_revocation_is_an_exact_critical_founder_control() {
    let base = text_only_general();
    let bridge = public(&key(5));
    let revoked = base.revoke_discord(&key(1), bridge).unwrap();
    let mut expected = Change {
        id: [0; 32],
        issuers: vec![live(&base, 1).account],
        parents: base.history_frontier(),
        action: Action::Control {
            conversation: base.pin().genesis,
            scope: "discordMirror".into(),
            effect: "revoke".into(),
            critical: true,
            feature: "bridgeKey".into(),
            payload: bridge.to_vec(),
        },
        wire: vec![],
    };
    sign_at(&mut expected, 1, 2);
    assert_eq!(revoked.control(&expected.id), Some(proof(expected.clone())));
    let joined = base.invite(&key(41), account(2)).unwrap();
    let member = live(&joined, 2);
    let trusted = joined.trust(&key(1), member.account).unwrap();
    check_authority(&base, &trusted, &member, expected.clone());
    assert_eq!(
        trusted.revoke_discord(&key(2), bridge).unwrap_err(),
        Error::Unauthorized
    );

    for (field, value) in [
        ("critical", serde_json::json!(false)),
        ("conversation", serde_json::json!(SAFE)),
        ("scope", serde_json::json!("membership")),
        ("effect", serde_json::json!("replace")),
        ("feature", serde_json::json!("future")),
        ("payload", serde_json::json!([0])),
        (
            "payload",
            serde_json::json!([bridge.as_slice(), &[0]].concat()),
        ),
        ("payload", serde_json::json!(vec![0; 32])),
    ] {
        let mut altered = serde_json::to_value(&expected).unwrap();
        altered["action"]["Control"][field] = value;
        let mut change: Change = serde_json::from_value(altered).unwrap();
        assert_eq!(
            revoked.append(&proof(change.clone())).unwrap_err(),
            Error::InvalidProof
        );
        sign_at(&mut change, 1, 2);
        let peer = base.append(&proof(change)).unwrap();
        assert!(peer.ignored_founder_control().is_some());
        assert!(!peer.discord_revoked(bridge) && !peer.requires_update());
    }

    for (extensions, pause) in [
        (vec![], false),
        (vec![("introduced".into(), Unsigned(1))], false),
        (vec![("introduced".into(), Text("2".into()))], false),
        (
            vec![("introduced".into(), Unsigned(2)), ("future".into(), Null)],
            false,
        ),
        // Level 3 is now understood, but only level 2 can revoke a
        // bridge. A genuinely newer critical policy still pauses.
        (vec![("introduced".into(), Unsigned(3))], false),
        (
            vec![(
                "introduced".into(),
                Unsigned(u64::from(FOUNDER_CONTROL_LEVEL) + 1),
            )],
            true,
        ),
    ] {
        let mut change = expected.clone();
        change.wire = resign(&change.wire, 1, |fields| fields[10] = Map(extensions));
        change.id = signed::verify(&change.wire, &[base.pin().initial_key], &[])
            .unwrap()
            .id();
        let id = change.id;
        let bytes = proof(change);
        let peer = base.append(&bytes).unwrap();
        assert_eq!(peer.control(&id), Some(bytes));
        assert!(!peer.discord_revoked(bridge));
        assert_eq!(peer.requires_update(), pause);
        assert_eq!(peer.ignored_founder_control().is_some(), !pause);
        if pause {
            assert_eq!(
                peer.revoke_discord(&key(1), bridge).unwrap_err(),
                Error::Unsupported
            );
        }
    }
}

#[test]
fn upgrades_use_one_wire_layout_and_coexist_with_every_legacy_proof() {
    let old = text_only_general();
    let conversation = old.general_conversation().unwrap();
    for (new, legacy, name, rights) in [
        (
            old.enable_general_files(&key(1)),
            Action::EnableGeneralFiles { conversation },
            "generalFiles",
            &["offer", "fetch", "serve"][..],
        ),
        (
            old.enable_general_notes(&key(1)),
            Action::EnableGeneralNotes { conversation },
            "generalNotes",
            &["edit"][..],
        ),
        (
            old.enable_general_calendar(&key(1)),
            Action::EnableGeneralCalendar { conversation },
            "generalCalendar",
            CALENDAR,
        ),
    ] {
        let mut expected = future(&old);
        let Action::Control {
            feature, payload, ..
        } = &mut expected.action
        else {
            panic!()
        };
        *feature = name.into();
        *payload = signed::encode(&policy("#general", rights)).unwrap();
        sign(&mut expected, 1);
        let new = new.unwrap();
        assert_eq!(new.control(&expected.id), Some(proof(expected.clone())));

        let mut previous = expected.clone();
        previous.action = legacy;
        previous.wire = signed::sign(
            &format!("netEnableGeneral{}", &name["general".len()..]),
            &[
                bytes(NET),
                bytes(records::set_root("parents", &[old.pin().genesis]).unwrap()),
                bytes(live(&old, 1).account),
                bytes(conversation),
                Array(vec![
                    Text("channel-roles".into()),
                    Text("network-trust".into()),
                ]),
                Map(vec![(name.into(), policy("#general", rights))]),
            ],
            &[&key(1)],
        )
        .unwrap();
        previous.id = signed::verify(&previous.wire, &[old.pin().initial_key], FEATURES)
            .unwrap()
            .id();
        let bytes = proof(previous.clone());
        let both = new.append(&bytes).unwrap();
        assert_eq!(both.controls().len(), 3);
        assert_eq!(both.control(&previous.id), Some(bytes));
        assert_eq!(both.general.features, new.general.features);
        assert_eq!(
            both.history_view(&[previous.id]).unwrap().general.features,
            new.general.features
        );
        previous.action = expected.action;
        assert_eq!(
            old.append(&proof(previous)).unwrap_err(),
            Error::InvalidProof
        );
    }
}

#[test]
fn general_reactions_require_the_exact_grant_in_genesis_or_a_founder_control() {
    check_exact_grant(
        "generalReactions",
        &["react"],
        Roster::general_reactions,
        Roster::enable_general_reactions,
    );
}

#[test]
fn general_replies_require_the_exact_grant_in_genesis_or_a_founder_control() {
    check_exact_grant(
        "generalReplies",
        &["reply"],
        Roster::general_replies,
        Roster::enable_general_replies,
    );
}

#[test]
fn general_watch_requires_the_exact_grant_in_genesis_or_a_founder_control() {
    check_exact_grant(
        "generalWatch",
        WATCH,
        Roster::general_watch,
        Roster::enable_general_watch,
    );
}

#[test]
fn general_folders_require_the_exact_grant_in_genesis_or_a_founder_control() {
    check_exact_grant(
        "generalFolders",
        FOLDERS,
        Roster::general_folders,
        Roster::enable_general_folders,
    );
}

#[test]
fn general_channels_require_the_exact_grant_in_genesis_or_a_founder_control() {
    check_exact_grant(
        "generalChannels",
        CHANNELS,
        Roster::general_channels,
        Roster::enable_general_channels,
    );
}

fn check_exact_grant(
    name: &str,
    rights: &[&str],
    enabled: fn(&Roster) -> bool,
    enable: fn(&Roster, &SigningKey) -> Result<Roster, Error>,
) {
    let (_, current) = genesis();
    assert!(enabled(&current));
    check_genesis_grant(&current, name, rights);

    let old = text_only_general();
    let grant = |value| {
        founder_control(
            &old,
            vec![old.pin().genesis],
            Action::Control {
                conversation: old.general_conversation().unwrap(),
                scope: "generalFeature".into(),
                effect: "add".into(),
                critical: false,
                feature: name.into(),
                payload: signed::encode(&value).unwrap(),
            },
        )
    };
    let expected = grant(policy("#general", rights));
    let upgraded = enable(&old, &key(1)).unwrap();
    assert_eq!(
        upgraded.control(&expected.id),
        Some(proof(expected.clone()))
    );
    let joined = old.invite(&key(41), account(2)).unwrap();
    let member = live(&joined, 2);
    let trusted = joined.trust(&key(1), member.account).unwrap();
    check_authority(&old, &trusted, &member, expected);

    let mut malformed = vec![
        Null,
        policy("#other", rights),
        policy("#general", &[]),
        policy("#general", &["post"]),
        policy("#general", &[rights, &["invite"]].concat()),
    ];
    if rights.len() > 1 {
        for index in 0..rights.len() {
            let mut partial = rights.to_vec();
            partial.remove(index);
            malformed.push(policy("#general", &partial));
        }
        let mut reordered = rights.to_vec();
        reordered.reverse();
        malformed.push(policy("#general", &reordered));
    }
    for value in malformed {
        assert_eq!(
            old.append(&proof(grant(value.clone()))).unwrap_err(),
            Error::Unsupported
        );
        let roster = edit_genesis(|extensions| {
            extensions.retain(|(key, _)| key != name);
            extensions.push((name.into(), value));
        });
        assert!(!enabled(&roster));
        assert!(roster.general_calendar());
    }
}

#[test]
fn future_additions_are_opaque_ancestors_not_permissions() {
    let base = text_only_general();
    let mut change = future(&base);
    change.wire = resign(&change.wire, 1, |fields| {
        fields[10] = Map(vec![(
            "generalCalendar".into(),
            policy("#general", CALENDAR),
        )]);
    });
    let id = signed::verify(&change.wire, &[base.pin().initial_key], &[])
        .unwrap()
        .id();
    change.id = id;
    let bytes = proof(change);
    let peer = base.append(&bytes).unwrap();
    assert!(!peer.requires_update());
    assert!(peer.permits_general(&live(&base, 1)));
    assert_eq!(peer.grants(), base.grants());
    assert_eq!(peer.default_channel(), base.default_channel());
    assert!(!peer.general_files() && !peer.general_notes() && !peer.general_calendar());
    assert!(!peer.general_reactions() && !peer.general_replies() && !peer.general_watch());
    assert!(!peer.general_folders() && !peer.general_channels());
    assert_eq!(peer.history_frontier(), [id]);
    let joined = peer.invite(&key(41), account(2)).unwrap();
    let removed = joined
        .remove(&key(1), live(&joined, 2).account, &[])
        .unwrap();
    let latest = removed.enable_general_notes(&key(1)).unwrap();
    let batch: Vec<_> = latest
        .relay_order()
        .iter()
        .rev()
        .map(|id| latest.control(id).unwrap())
        .collect();
    let relay = base.append_all(batch.iter().map(Vec::as_slice)).unwrap();
    assert_eq!(relay.control(&id), Some(bytes));
    assert_eq!(relay.tip(), latest.tip());
    assert!(relay.general_notes());
    assert!(relay.active(&endpoint(2)).is_none());
    assert_eq!(relay.history_view(&[id]).unwrap().tip(), peer.tip());
    let view = relay.history_view(&removed.history_frontier()).unwrap();
    assert!(view.has_control(&id) && !view.general_notes());
    assert!(view.active(&endpoint(2)).is_none());
    assert_eq!(
        base.directory()
            .verify_extending(&base.pin(), peer.controls())
            .unwrap_err(),
        Error::Stale
    );
}

#[test]
fn only_genesis_and_the_pinned_channel_authorize_noncritical_general_additions() {
    let base = text_only_general();
    let joined = base.invite(&key(41), account(2)).unwrap();
    let absent = without_grants(&["defaultChannel"]);
    for name in ["future", "generalNotes"] {
        let mut later = control(&joined, false, name);
        later.parents = joined.history_frontier();
        sign(&mut later, 1);
        assert_eq!(
            joined.append(&proof(later)).unwrap_err(),
            Error::Unauthorized
        );

        for roster in [&joined, &absent] {
            let mut other = control(roster, false, name);
            let Action::Control { conversation, .. } = &mut other.action else {
                panic!()
            };
            *conversation = SAFE;
            sign(&mut other, 1);
            assert_eq!(
                roster.append(&proof(other)).unwrap_err(),
                Error::Unauthorized
            );
        }
    }
}

#[test]
fn even_unknown_controls_require_the_exact_founder_and_signature() {
    let base = text_only_general();
    let joined = base.invite(&key(41), account(2)).unwrap();
    let member = live(&joined, 2);
    let trusted = joined.trust(&key(1), member.account).unwrap();
    for original in [future(&base), control(&base, true, "future")] {
        check_authority(&base, &trusted, &member, original);
    }
}

fn check_authority(base: &Roster, trusted: &Roster, member: &PostGrant, original: Change) {
    for (issuer, signer) in [(2, 1), (2, 2), (1, 2), (1, 41)] {
        let mut changed = original.clone();
        changed.issuers = vec![live(trusted, issuer).account];
        sign(&mut changed, signer);
        assert!(trusted.append(&proof(changed)).is_err());
    }
    let mut extra = original.clone();
    extra.issuers.push(member.account);
    assert_eq!(
        trusted.append(&proof(extra)).unwrap_err(),
        Error::Unauthorized
    );
    let peer = trusted.append(&proof(original.clone())).unwrap();
    let mut renamed = original.clone();
    renamed.id[0] ^= 1;
    assert_eq!(
        peer.append(&proof(renamed)).unwrap_err(),
        Error::InvalidProof
    );
    for (index, value) in [
        (0, bytes(SAFE)),
        (1, bytes(NET)),
        (2, bytes(member.account)),
        (3, bytes(SAFE)),
    ] {
        let mut changed = original.clone();
        changed.wire = resign(&changed.wire, 1, |fields| fields[index] = value);
        changed.id = signed::verify(&changed.wire, &[base.pin().initial_key], &[])
            .unwrap()
            .id();
        assert_eq!(
            peer.append(&proof(changed)).unwrap_err(),
            Error::InvalidProof
        );
    }
    let mut replay = original.clone();
    let (other_pin, other) = genesis();
    replay.parents = vec![other_pin.genesis];
    let Action::Control { conversation, .. } = &mut replay.action else {
        panic!()
    };
    *conversation = other.general_conversation().unwrap();
    assert_eq!(
        other.append(&proof(replay)).unwrap_err(),
        Error::InvalidProof
    );
    let mut forged = original;
    *forged.wire.last_mut().unwrap() ^= 1;
    assert_eq!(
        peer.append(&proof(forged)).unwrap_err(),
        Error::Record(signed::Error::InvalidSignature)
    );
}

#[test]
fn detached_hints_cannot_reinterpret_an_authenticated_duplicate() {
    let old = text_only_general();
    let bytes = proof(future(&old));
    let peer = old.append(&bytes).unwrap();
    assert_eq!(peer.append(&bytes).unwrap().tip(), peer.tip());
    for (key, value) in [
        ("conversation", serde_json::json!(SAFE)),
        ("scope", serde_json::json!("membership")),
        ("effect", serde_json::json!("remove")),
        ("critical", serde_json::json!(true)),
        ("feature", serde_json::json!("generalNotes")),
        ("payload", serde_json::json!([246])),
    ] {
        let mut altered: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        altered["Change"]["action"]["Control"][key] = value;
        assert!(
            peer.append(&serde_json::to_vec(&altered).unwrap()).is_err(),
            "{key}"
        );
    }
}

#[test]
fn unknown_critical_controls_need_signed_evidence_of_a_newer_level_to_pause() {
    let base = text_only_general();
    let founder = live(&base, 1);
    let mut combined = base.clone();
    let mut reports = BTreeSet::new();
    for level in [
        None,
        Some(Unsigned(2)),
        Some(Unsigned(1)),
        Some(Unsigned(0)),
        Some(Text("2".into())),
        Some(Unsigned(u64::MAX)),
    ] {
        let mut change = causal(&base, true);
        change.wire = resign(&change.wire, 1, |fields| {
            fields[10] = Map(level
                .map(|n| ("introduced".into(), n))
                .into_iter()
                .collect());
        });
        change.id = signed::verify(&change.wire, &[base.pin().initial_key], &[])
            .unwrap()
            .id();
        let id = change.id;
        reports.insert(id);
        let wire = proof(change);
        let peer = base.append(&wire).unwrap();
        assert!(peer.permits_general(&founder));
        assert!(!peer.requires_update() && !peer.general_notes());
        assert_eq!(peer.ignored_founder_control(), Some((founder.account, id)));
        assert_eq!(peer.control(&id).unwrap(), wire);
        combined = combined.append(&wire).unwrap();
    }
    let expected = Some((founder.account, *reports.first().unwrap()));
    assert_eq!(combined.ignored_founder_control(), expected);
    assert_eq!(
        combined
            .history_view(&combined.history_frontier())
            .unwrap()
            .ignored_founder_control(),
        expected
    );
    let newer = causal(&combined, true);
    let paused = combined.append(&proof(newer)).unwrap();
    assert!(paused.requires_update());
    assert_eq!(paused.ignored_founder_control(), expected);
    assert!(!paused.permits_general(&founder));
}

#[test]
fn critical_is_bound_in_both_directions_even_for_duplicates_and_exact_grants() {
    let base = text_only_general();
    for signed in [false, true] {
        let mut change = control(&base, signed, "generalNotes");
        let peer = base.append(&proof(change.clone())).unwrap();
        assert_eq!(peer.requires_update(), signed);
        assert_eq!(peer.general_notes(), !signed);
        assert_eq!(peer.permits_general(&live(&base, 1)), !signed);
        let Action::Control { critical, .. } = &mut change.action else {
            panic!()
        };
        *critical = !signed;
        let tampered = proof(change);
        for reader in [&base, &peer] {
            assert_eq!(reader.append(&tampered).unwrap_err(), Error::InvalidProof);
        }
        if signed {
            assert_eq!(
                peer.enable_general_notes(&key(1)).unwrap_err(),
                Error::Unsupported
            );
        }
    }
}

#[test]
fn only_the_founder_can_require_an_update_even_without_general() {
    let base = without_grants(&[
        "defaultChannel",
        "generalFiles",
        "generalNotes",
        "generalCalendar",
        "generalReactions",
        "generalReplies",
        "generalWatch",
        "generalFolders",
        "generalChannels",
    ]);
    let joined = base.invite(&key(41), account(2)).unwrap();
    let member = live(&joined, 2);
    for critical in [false, true] {
        let original = causal(&joined, critical);
        assert_eq!(original.parents, [member.membership]);
        for issuer in [member.account, original.issuers[0]] {
            let mut forged = original.clone();
            forged.issuers = vec![issuer];
            sign(&mut forged, 2);
            assert!(joined.append(&proof(forged)).is_err());
        }
        assert!(!joined.requires_update());
        let id = original.id;
        let bytes = proof(original);
        let restricted = joined.append(&bytes).unwrap();
        let saved = serde_json::to_vec(restricted.directory()).unwrap();
        let directory: Directory = serde_json::from_slice(&saved).unwrap();
        let restored = directory.verify(&base.pin(), restricted.tip()).unwrap();
        assert_eq!(restored.default_channel(), DefaultChannel::Absent);
        assert_eq!(restored.grants(), joined.grants());
        assert_eq!(restored.history_frontier(), [id]);
        assert_eq!(restored.control(&id), Some(bytes));
        assert!(restored.requires_update() && !restored.general_notes());
        assert!(
            !restored
                .history_view(&[member.membership])
                .unwrap()
                .requires_update()
        );
    }
}

#[test]
fn detached_fields_cannot_turn_additions_into_causal_restrictions_or_back() {
    let base = text_only_general().invite(&key(41), account(2)).unwrap();
    let addition = control(&base, false, "generalNotes");
    for critical in [false, true] {
        let restriction = causal(&base, critical);
        for (original, other) in [(&addition, &restriction), (&restriction, &addition)] {
            let peer = base.append(&proof(original.clone())).unwrap();
            for field in ["parents", "conversation", "scope", "effect", "payload"] {
                let mut altered = serde_json::to_value(original).unwrap();
                let alternate = serde_json::to_value(other).unwrap();
                if field == "parents" {
                    altered[field] = alternate[field].clone();
                } else {
                    altered["action"]["Control"][field] =
                        alternate["action"]["Control"][field].clone();
                }
                let bytes = serde_json::to_vec(&serde_json::json!({"Change": altered})).unwrap();
                for reader in [&base, &peer] {
                    assert_eq!(
                        reader.append(&bytes).unwrap_err(),
                        Error::InvalidProof,
                        "{field}"
                    );
                }
            }
        }
    }
}

#[test]
#[cfg(feature = "chat")]
fn critical_control_suspends_an_otherwise_valid_voice_invitation() {
    use crate::voice::{
        Call,
        pair::{Access, Link},
        room::{Audience, Evidence, Peer, Room, Verifier},
    };
    let joined = genesis().1.invite(&key(41), account(2)).unwrap();
    let reader = joined.stable_account(&live(&joined, 1).account).unwrap();
    let caller = joined.stable_account(&live(&joined, 2).account).unwrap();
    let evidence = Evidence::start(
        &joined,
        endpoint(2),
        &key(42),
        Audience::Direct { recipient: reader },
        [7; 32],
        [8; 32],
    )
    .unwrap();
    let root = evidence.root().unwrap();
    let link = Link::new([6; 32], endpoint(1), endpoint(2), 1200);
    let access = Access {
        call: &Call::default(),
        roster: &joined,
        blocked: &BTreeSet::new(),
        unrestricted: true,
    };
    assert_eq!(root.caller(access, &link), Some(caller));
    let paused = joined.append(&proof(causal(&joined, true))).unwrap();
    assert!(paused.requires_update());
    let mut issuer = Room::new(evidence.clone(), endpoint(2)).unwrap();
    issuer.refresh(&paused);
    assert!(issuer.members(&paused).is_empty());
    issuer.refresh(&joined);
    // A pause does not change the bookkeeper or the first proposal label.
    let mut fresh = Room::new(evidence.clone(), endpoint(2)).unwrap();
    let mut reader = Room::new(evidence.clone(), endpoint(1)).unwrap();
    let now = std::time::Duration::ZERO;
    let req = reader.request(&joined, &key(41), [9; 32], now).unwrap();
    let reverse = Link::new([6; 32], endpoint(2), endpoint(1), 1200);
    let peer = Peer {
        access,
        link: &reverse,
        now,
    };
    let offer = |room: &mut Room| {
        room.propose(&mut Verifier::default(), peer, &key(42), &req)
            .unwrap()
            .wire
    };
    assert_eq!(offer(&mut issuer), offer(&mut fresh));
    assert_eq!(
        root.caller(
            Access {
                roster: &paused,
                ..access
            },
            &link
        ),
        None
    );
}

#[test]
fn critical_control_survives_relay_removal_merge_reopen_and_frontier_replay() {
    let base = text_only_general();
    let joined = base
        .invite(&key(41), account(2))
        .unwrap()
        .append(&proof(future(&base)))
        .unwrap();
    let member = live(&joined, 2);
    let change = causal(&joined, true);
    assert_eq!(change.parents.len(), 2);
    let id = change.id;
    let bytes = proof(change);
    assert_eq!(base.append(&bytes).unwrap_err(), Error::MissingParent);
    let restricted = joined.append(&bytes).unwrap();
    assert_eq!(restricted.history_frontier(), [id]);
    assert!(restricted.requires_update());
    assert_eq!(restricted.grants(), joined.grants());
    assert_eq!(
        joined
            .directory()
            .verify(&base.pin(), restricted.tip())
            .unwrap_err(),
        Error::Stale
    );
    let removed = restricted.remove(&key(1), member.account, &[]).unwrap();
    let added = base.enable_general_files(&key(1)).unwrap();
    let merged = removed.merge(added.directory()).unwrap();
    assert!(merged.requires_update() && merged.general_files());
    assert!(!merged.history_frontier().contains(&id));
    let mut relay = base.clone();
    for control in merged.relay_order() {
        relay = relay.append(&merged.control(control).unwrap()).unwrap();
    }
    let reversed: Vec<_> = merged
        .relay_order()
        .iter()
        .rev()
        .map(|id| merged.control(id).unwrap())
        .collect();
    let batch = base.append_all(reversed.iter().map(Vec::as_slice)).unwrap();
    assert_eq!(batch.tip(), relay.tip());
    assert!(batch.requires_update() && batch.general_files() && !batch.general_notes());
    let saved = serde_json::to_vec(relay.directory()).unwrap();
    let directory: Directory = serde_json::from_slice(&saved).unwrap();
    let current = directory.verify(&base.pin(), merged.tip()).unwrap();
    assert!(current.requires_update());
    assert_eq!(current.control(&id), Some(bytes));
    assert!(current.active(&endpoint(2)).is_none());
    assert!(!current.retains(&member, 1));
    assert!(!current.permits_general(&live(&current, 1)));

    let parent = current
        .history_view(&restricted.history_frontier())
        .unwrap();
    assert_eq!(parent.tip(), restricted.tip());
    assert!(parent.requires_update());
    assert_eq!(live(&parent, 2), member);
    assert!(!parent.permits_general(&member));
    let prior = current.history_view(&joined.history_frontier()).unwrap();
    assert_eq!(prior.tip(), joined.tip());
    assert!(!prior.requires_update());
    assert!(prior.permits_general(&member));
    assert_eq!(
        joined
            .directory()
            .verify_extending(&base.pin(), restricted.controls())
            .unwrap_err(),
        Error::Stale
    );
}

#[test]
fn critical_preserves_pinned_grants_for_history_but_stops_new_signatures() {
    use crate::history::channel::{FileObject, General};
    let (_, base) = genesis();
    let author = live(&base, 1);
    let room = General::open(&base).unwrap();
    let post = crate::Envelope {
        chat: crate::GENERAL_CHAT.into(),
        id: "one".into(),
        text: "photo.jpg".into(),
        ts: Some(1),
        reply: None,
        extensions: BTreeMap::new(),
    };
    let file = FileObject {
        ciphertext: [3; 32],
        size: 8,
        key: [4; 32],
    };
    let wire = room
        .compose_file(&base, &author, &key(41), &post, file.clone())
        .unwrap();
    let current = base
        .append(&proof(control(&base, true, "generalNotes")))
        .unwrap();
    assert_eq!(live(&current, 1), author);
    let names = CurrentNames::default();
    assert_eq!(
        names.set(&current, author.account, &key(1), "Changed"),
        Err(Error::Unauthorized)
    );
    assert_eq!(
        names.carry(&current, author.account, &key(1), "Changed"),
        Err(Error::Unauthorized)
    );
    assert_eq!(current.general_conversation(), base.general_conversation());
    assert!(current.general_files() && current.general_notes() && current.general_calendar());
    assert!(current.general_reactions() && current.general_replies() && current.general_watch());
    assert!(current.general_folders() && current.general_channels());
    assert_eq!(
        current.enable_general_channels(&key(1)).unwrap_err(),
        Error::Unsupported
    );
    assert_eq!(
        current.enable_general_folders(&key(1)).unwrap_err(),
        Error::Unsupported
    );
    assert_eq!(
        current.enable_general_watch(&key(1)).unwrap_err(),
        Error::Unsupported
    );
    assert_eq!(
        current.enable_general_replies(&key(1)).unwrap_err(),
        Error::Unsupported
    );
    assert_eq!(
        current.enable_general_reactions(&key(1)).unwrap_err(),
        Error::Unsupported
    );
    assert!(matches!(
        room.compose(&current, &author, &key(41), &post),
        Err(crate::history::Error::Unauthorized)
    ));
    assert!(matches!(
        room.compose_file(&current, &author, &key(41), &post, file.clone()),
        Err(crate::history::Error::Unauthorized)
    ));
    let mut replay = General::open(&current).unwrap();
    let restored = replay.restore(&wire, 1).unwrap();
    let event = restored.id();
    restored.install();
    replay.recheck(&current).unwrap();
    assert!(replay.file(&event) == Some(file));
}

#[test]
fn unknown_scopes_or_effects_require_update_even_without_the_critical_bit() {
    let old = text_only_general();
    for name in ["future", "generalNotes"] {
        for (scope, effect, critical) in [
            ("membership", "add", true),
            ("generalFeature", "revoke", true),
            ("membership", "add", false),
            ("generalFeature", "revoke", false),
        ] {
            let mut change = future(&old);
            change.action = Action::Control {
                conversation: old.general_conversation().unwrap(),
                scope: scope.into(),
                effect: effect.into(),
                critical,
                feature: name.into(),
                payload: signed::encode(&policy("#general", &["edit"])).unwrap(),
            };
            sign(&mut change, 1);
            let id = change.id;
            let bytes = proof(change);
            let restricted = old.append(&bytes).unwrap();
            assert!(restricted.requires_update() && !restricted.general_notes());
            assert!(!restricted.permits_general(&live(&old, 1)));
            assert_eq!(restricted.control(&id), Some(bytes));
        }
    }
}

#[test]
fn critical_does_not_relax_the_empty_requirements_check() {
    let old = text_only_general();
    for (critical, requirement) in [
        (false, "channel-roles"),
        (false, "future"),
        (true, "future"),
    ] {
        let mut change = control(&old, critical, "generalNotes");
        change.wire = resign(&change.wire, 1, |fields| {
            fields[9] = Array(vec![Text(requirement.into())])
        });
        change.id = signed::verify(&change.wire, &[old.pin().initial_key], &[])
            .unwrap()
            .id();
        assert_eq!(old.append(&proof(change)).unwrap_err(), Error::Unsupported);
    }
}

#[test]
fn only_known_additions_decode_payloads_and_require_exact_grants() {
    let old = text_only_general();
    let append = |critical: bool, name: &str, data: Vec<u8>| {
        let mut change = control(&old, critical, name);
        let Action::Control { payload, .. } = &mut change.action else {
            panic!()
        };
        *payload = data;
        sign(&mut change, 1);
        old.append(&proof(change))
    };
    for value in [
        Null,
        policy("#other", &["edit"]),
        policy("#general", &["edit", "invite"]),
    ] {
        let data = signed::encode(&value).unwrap();
        assert_eq!(
            append(false, "generalNotes", data.clone()).unwrap_err(),
            Error::Unsupported
        );
        let opaque = append(true, "generalNotes", data).unwrap();
        assert!(opaque.requires_update() && !opaque.general_notes());
    }
    for payload in [vec![], vec![0x18, 1], vec![0, 0]] {
        assert_eq!(
            append(false, "generalNotes", payload.clone()).unwrap_err(),
            Error::Record(signed::Error::InvalidCbor)
        );
        assert!(
            !append(false, "future", payload.clone())
                .unwrap()
                .requires_update()
        );
        assert!(
            append(true, "generalNotes", payload)
                .unwrap()
                .requires_update()
        );
    }
    for critical in [false, true] {
        let data = |size: usize| vec![0xff; size];
        let boundary = append(critical, &"x".repeat(64), data(256 * 1024)).unwrap();
        assert_eq!(boundary.requires_update(), critical);
        assert!(
            !boundary.general_calendar() && !boundary.general_files() && !boundary.general_notes()
        );
        assert_eq!(
            append(critical, "", data(32)).unwrap_err(),
            Error::InvalidProof
        );
        for result in [
            append(critical, &"x".repeat(65), data(32)),
            append(critical, "future", data(256 * 1024 + 1)),
        ] {
            assert_eq!(result.unwrap_err(), Error::Record(signed::Error::Limit));
        }
    }
}

#[test]
fn detached_parents_and_both_payload_copies_must_fit_one_relay_proof() {
    let base = text_only_general();
    let mut change = causal(&base, true);
    let Action::Control { payload, .. } = &mut change.action else {
        panic!()
    };
    *payload = vec![0xff; 256 * 1024];
    let founder = base.founder(&key(1)).unwrap();
    // Use synthetic frontiers to exercise the wire budget without issuing
    // thousands of unrelated controls. Even paged roots use requires = [].
    let check = |change: &Change| {
        Statement::control(
            NET,
            &change.parents,
            &change.issuers,
            founder,
            &change.action,
        )?
        .verify(&change.wire, &[base.pin().initial_key])
    };
    change.parents = (0..257).map(numbered).collect();
    sign(&mut change, 1);
    assert_eq!(check(&change).unwrap(), change.id);
    // 17k parents leave room for just one copy; 25k not even that.
    for count in [17_000, 25_000] {
        change.parents = (0..count).map(numbered).collect();
        sign(&mut change, 1);
        assert_eq!(check(&change), Err(Error::Record(signed::Error::Limit)));
    }
}
