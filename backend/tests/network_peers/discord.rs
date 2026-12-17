//! Synthetic private scopes only. No Discord account or token is needed.
use super::*;
use lalia_core::signed::SigningKey;

#[cfg(unix)]
#[path = "discord/storage.rs"]
mod storage;

const CHANNEL: &str = "#discord-987654321-123";

fn authorize(
    profile: &Profile,
    key: &SigningKey,
    channels: &[&str],
    stale: bool,
) -> std::process::Output {
    authorize_in(profile, key, "987654321", channels, stale)
}

fn authorize_in(
    profile: &Profile,
    key: &SigningKey,
    guild: &str,
    channels: &[&str],
    stale: bool,
) -> std::process::Output {
    let scope = json!({
        "bridge": hex::encode(key.verifying_key().as_bytes()),
        "guild": guild, "channels": channels,
    });
    let view: Value = serde_json::from_slice(&profile.network(&["devices"])).unwrap();
    let tip = if stale {
        "old"
    } else {
        view["tip"].as_str().unwrap()
    };
    let (reader, mut input) = io::pipe().unwrap();
    writeln!(input, "{scope}").unwrap();
    drop(input);
    profile
        .command()
        .args(["network", "authorize-discord", tip])
        .stdin(reader)
        .output()
        .unwrap()
}

#[test]
fn only_the_current_founder_can_issue_a_detached_scope() {
    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(dir.path(), &binary, ["alice", "bob"]);
    let key = SigningKey::from_bytes(&[76; 32]);
    let directory = || fs::read(alice.dir.join("network.json")).unwrap();
    let original = directory();
    for result in [
        authorize(&bob, &key, &["123"], false),
        authorize(&alice, &key, &["123"], true),
        authorize(&alice, &key, &["123", "123"], false),
        authorize(&alice, &key, &[], false),
        authorize(&alice, &key, &["01"], false),
    ] {
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("987654321"));
    }
    let result = authorize(&alice, &key, &["123", "456"], false);
    assert!(result.status.success());
    let issued: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(issued["authorization"].is_string());
    assert_eq!(directory(), original);
}

#[test]
fn revocation_requires_the_reviewed_founder_and_reaches_a_live_reader() {
    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(dir.path(), &binary, ["alice", "bob"]);
    let key = SigningKey::from_bytes(&[65; 32]);
    let public = hex::encode(key.verifying_key().as_bytes());
    let tip = |p: &Profile| {
        let view: Value = serde_json::from_slice(&p.network(&["devices"])).unwrap();
        view["tip"].as_str().unwrap().to_owned()
    };
    let revoke = |p: &Profile, expected: &str, target: &str| {
        let (reader, mut input) = io::pipe().unwrap();
        writeln!(input, "{target}").unwrap();
        drop(input);
        let out = p
            .command()
            .args(["network", "revoke-discord", expected])
            .stdin(reader)
            .output()
            .unwrap();
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains(target));
        out.status.success()
    };
    let original = tip(&alice);
    assert!(!revoke(&bob, &tip(&bob), &public));
    assert!(!revoke(&alice, "stale", &public));
    assert!(!revoke(&alice, &original, &public.to_uppercase()));
    assert_eq!(tip(&alice), original);
    let compromised = importer(&alice, 65);
    let revoked_only = importer_for(&alice, 65, "987654321", "456");
    let trusted = importer(&alice, 66);
    let claim =
        |id| json!({"guild_id":"987654321","channel_id":"123","message_id":id,"deleted":true});
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        b.send(compromised(claim("12")));
        b.send(trusted(claim("13")));
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 2);
        let other = "#discord-987654321-456";
        b.send(json!({"op":"snapshot","discord_channels":[CHANNEL, other]}));
        let mut extra = claim("15");
        extra["channel_id"] = "456".into();
        b.send(revoked_only(extra));
        assert_eq!(b.view["discord_channels"][other]["loaded"], true);
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 3);
        assert!(revoke(&alice, &original, &public));
        assert_ne!(tip(&alice), original);
        assert!(!authorize(&alice, &key, &["123"], false).status.success());
        let a = alice.start(scope);
        b.until(|v| v["rows"].as_array().is_some_and(|r| r.len() == 1));
        assert_eq!(b.view["rows"][0]["message_id"], "13");
        assert_eq!(b.view["rows"][0]["chat"], CHANNEL);
        assert_eq!(b.view["discord_channels"][CHANNEL]["count"], 1);
        assert_eq!(b.view["discord_channels"][CHANNEL]["loaded"], true);
        assert!(b.view["discord_channels"].get(other).is_none());
        assert!(
            b.view["chats"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["id"] != other)
        );
        assert!(b.view["network_read_only"].is_null());
        a.stop();
        b.stop();
        let mut b = bob.start(scope);
        assert!(b.view.get("discord_channels").is_none());
        assert_eq!(b.view["rows"][0]["chat"], "#general");
        assert!(b.view["discord_history"].is_object());
        assert!(
            ordinary::refused_offline(&mut b, compromised(claim("14"))).contains("Cannot verify")
        );
        b.send(json!({"op":"snapshot","discord_channels":[other, CHANNEL]}));
        b.send(trusted(claim("14")));
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 2);
        assert_eq!(b.view["discord_channels"].as_object().unwrap().len(), 1);
        b.stop();
    });
}

fn importer(alice: &Profile, seed: u8) -> impl Fn(Value) -> Value + use<> {
    importer_for(alice, seed, "987654321", "123")
}

fn importer_for(
    alice: &Profile,
    seed: u8,
    guild: &str,
    channel: &str,
) -> impl Fn(Value) -> Value + use<> {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let grant = authorize_in(alice, &key, guild, &[channel], false);
    let issued: Value = serde_json::from_slice(&grant.stdout).unwrap();
    let mut genesis = [0; 32];
    hex::decode_to_slice(issued["genesis"].as_str().unwrap(), &mut genesis).unwrap();
    move |row| {
        let signed = match row {
            Value::Array(rows) => lalia_core::discord::sign(&key, genesis, &rows),
            row if row.get("channel_name").is_some() => {
                lalia_core::discord::sign_title(&key, genesis, &row)
            }
            single => lalia_core::discord::sign(&key, genesis, &[single]),
        }
        .unwrap();
        json!({"op":"discord", "chat":"#general", "authorization":issued["authorization"], "signed":hex::encode(signed)})
    }
}

#[test]
fn independent_collectors_converge_through_encrypted_general_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(dir.path(), &binary, ["alice", "bob"]);
    let first = importer(&alice, 67);
    let second = importer(&alice, 68);
    let original = json!({
        "guild_id":"987654321","channel_id":"123","message_id":"9007199254740995",
        "author_id":"64","author_name":"Mallow","content":"blueberry-and-mint",
        "timestamp":"2026-01-01T00:00:00.123456Z","edited_timestamp":null,
        "reference_id":null,"type":0,"flags":0,"deleted":false,
        "attachments":[{"id":"333","filename":"letter.txt","size":52,"content_type":"text/plain"}]
    });
    let mut edit = original.clone();
    edit["content"] = "corrected message".into();
    edit["edited_timestamp"] = "2026-01-02T00:00:00Z".into();
    let delete = json!({"guild_id":"987654321","channel_id":"123","message_id":original["message_id"],"deleted":true});
    let check = |v: &Value, text: &str| {
        let rows = v["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["text"], text);
        assert_eq!(row["chat"], "#general");
        assert_eq!(row["id"], "discord:987654321:123:9007199254740995");
        assert_eq!(row["author"], "discord:64");
        assert_eq!(row["origin"]["author_name"], "Mallow");
        assert!(row["event_id"].is_null());
        assert!(row["file"].is_null());
        assert!(v["network_warning"].is_null());
    };
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let mut wrong = first(original.clone());
        wrong["authorization"] = second(original.clone())["authorization"].take();
        assert!(ordinary::refused_offline(&mut a, wrong).contains("Cannot verify"));
        let mut safe = first(original.clone());
        safe["chat"] = SAFE.into();
        assert!(ordinary::refused_offline(&mut a, safe).contains("Cannot verify"));
        a.send(first(original.clone()));
        assert_eq!(a.view["discord_pending"], true);
        let journal = || fs::read(alice.dir.join("network.journal")).unwrap();
        let committed = journal();
        a.send(first(original.clone()));
        a.send(second(original.clone()));
        let mut another = original.clone();
        another["message_id"] = "9007199254740996".into();
        let partial = second(json!([original, another]));
        assert!(ordinary::refused_offline(&mut a, partial).contains("partly imported"));
        assert_eq!(journal(), committed);
        assert_eq!(a.view["discord_pending"], true);
        check(&a.view, "blueberry-and-mint");
        assert_eq!(a.view["rows"][0]["attachments"], original["attachments"]);
        let mut b = bob.start(scope);
        b.until(|v| v["rows"][0]["text"] == "blueberry-and-mint");
        a.until(|v| v["discord_pending"] == false);
        assert_eq!(b.view["discord_pending"], false);
        check(&b.view, "blueberry-and-mint");
        b.send(second(original.clone()));
        b.send(second(edit));
        a.until(|v| v["rows"][0]["edited"] == true);
        check(&a.view, "corrected message");
        a.send(first(delete));
        b.until(|v| v["rows"][0]["deleted"] == true);
        check(&b.view, "deleted on Discord");
        assert_eq!(b.view["rows"][0]["attachments"], json!([]));
        a.stop();
        b.stop();
        let mut b = bob.start(scope);
        check(&b.view, "deleted on Discord");
        b.send(first(original));
        check(&b.view, "deleted on Discord");
        b.stop();
    });
    for profile in [alice, bob] {
        for file in ["network.journal", "network.general.stream"] {
            let bytes = fs::read(profile.dir.join(file)).unwrap();
            for field in [
                "blueberry-and-mint",
                "Mallow",
                "letter.txt",
                "corrected message",
            ] {
                assert!(
                    !bytes
                        .windows(field.len())
                        .any(|part| part == field.as_bytes())
                );
            }
        }
    }
}

#[test]
fn writer_checks_title_scope_and_allows_only_modest_clock_skew() {
    use std::time::SystemTime;

    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice] = chain(dir.path(), &binary, ["alice"]);
    let sign = importer(&alice, 75);
    let title = |channel: &str, at: u64, name: &str| {
        sign(json!({
            "guild_id":"987654321", "channel_id":channel,
            "observed_ms":at, "channel_name":name,
        }))
    };
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        a.send(json!({"op":"snapshot","discord_channels":[CHANNEL]}));
        a.send(title("123", 100, "archive"));
        let journal = || fs::read(alice.dir.join("network.journal")).unwrap();
        let before = journal();
        // The same bridge signs both titles, but its grant covers only 123.
        let outside = title("456", 101, "outside");
        assert!(ordinary::refused_offline(&mut a, outside).contains("Cannot verify"));
        let now: u64 = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            .try_into()
            .unwrap();
        for at in [now + 60 * 60 * 1000, u64::MAX] {
            let future = title("123", at, "pinned");
            assert!(ordinary::refused_offline(&mut a, future).contains("future"));
        }
        assert_eq!(journal(), before);
        a.send(title("123", now + 60_000, "lobby"));
        assert_eq!(a.view["discord_channels"].as_object().unwrap().len(), 1);
        let chats = a.view["chats"].as_array().unwrap();
        assert!(
            chats
                .iter()
                .any(|c| c["id"] == CHANNEL && c["name"] == "#lobby")
        );
        a.stop();
    });
}

#[test]
fn standalone_channel_titles_get_receipts_and_rename_without_moving_history() {
    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(dir.path(), &binary, ["alice", "bob"]);
    let first = importer(&alice, 72);
    let second = importer_for(&alice, 73, "987654321", "456");
    let third = importer_for(&alice, 74, "987654322", "123");
    let other = "#discord-987654321-456";
    let across = "#discord-987654322-123";
    let subscribe = json!({"op":"snapshot","discord_channels":[CHANNEL, other, across]});
    let title = |guild: &str, channel: &str, at: u64, name: &str| json!({"guild_id":guild, "channel_id":channel, "observed_ms":at, "channel_name":name});
    let lobby = first(title("987654321", "123", 100, "lobby"));
    let name = |v: &Value, chat: &str| {
        v["chats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == chat)
            .map(|c| c["name"].clone())
            .unwrap_or_default()
    };
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let chats = a.view["chats"].clone();
        a.send(lobby.clone());
        assert_eq!(a.view["discord_pending"], true);
        assert_eq!(a.view["chats"], chats);
        assert_eq!(a.view["rows"], json!([]));
        assert!(a.view.get("discord_history").is_none());
        let mut b = bob.start(scope);
        b.send(subscribe.clone());
        b.until(|v| name(v, CHANNEL) == "#lobby");
        a.until(|v| v["discord_pending"] == false);
        assert_eq!(a.view["rows"], json!([]));
        assert!(a.view.get("discord_history").is_none());
        assert_eq!(b.view["rows"], json!([]));
        let empty = json!({"count":0, "loaded":true, "older":null, "newer":null});
        assert_eq!(b.view["discord_channels"][CHANNEL], empty);

        a.send(first(json!({
            "guild_id":"987654321","channel_id":"123","message_id":"9007199254740995",
            "author_id":"64","author_name":"Mallow","content":"welcome",
            "timestamp":"2026-01-01T00:00:00Z","edited_timestamp":null,
            "reference_id":null,"type":0,"flags":0,"deleted":false,"attachments":[]
        })));
        b.until(|v| v["rows"][0]["text"] == "welcome");
        let rows = b.view["rows"].clone();
        assert_eq!(rows[0]["chat"], CHANNEL);
        assert_eq!(rows[0]["id"], "discord:987654321:123:9007199254740995");
        a.send(second(title("987654321", "456", 101, "#lobby")));
        a.send(third(title("987654322", "123", 102, "lobby")));
        b.until(|v| v["discord_channels"].as_object().unwrap().len() == 3);
        assert_eq!(name(&b.view, CHANNEL), "#lobby (987654321-123)");
        assert_eq!(name(&b.view, other), "#lobby (987654321-456)");
        assert_eq!(name(&b.view, across), "#lobby (987654322-123)");
        assert_eq!(b.view["discord_channels"][other], empty);
        assert_eq!(b.view["discord_channels"][across], empty);
        a.send(first(title("987654321", "123", 150, "gEnErAl")));
        b.until(|v| name(v, CHANNEL) == "#gEnErAl (987654321-123)");
        a.send(first(title("987654321", "123", 160, "Ｇeneral")));
        b.until(|v| name(v, CHANNEL) == "#Ｇeneral (987654321-123)");
        a.send(first(title("987654321", "123", 200, "#parlor")));
        b.until(|v| name(v, CHANNEL) == "#parlor");
        assert_eq!(b.view["rows"], rows);
        a.until(|v| v["discord_pending"] == false);
        assert_eq!(a.view["rows"][0]["chat"], "#general");
        a.stop();
        b.stop();

        let mut b = bob.start(scope);
        b.send(subscribe);
        assert_eq!(name(&b.view, CHANNEL), "#parlor");
        assert_eq!(b.view["discord_channels"][across], empty);
        let journal = || fs::read(bob.dir.join("network.journal")).unwrap();
        let before = journal();
        b.send(lobby);
        assert_eq!(journal(), before);
        assert_eq!(b.view["discord_pending"], false);
        assert_eq!(name(&b.view, CHANNEL), "#parlor");
        assert_eq!(b.view["rows"], rows);
        b.stop();
    });
}

#[test]
fn visible_channels_have_independent_windows_and_source_bound_cursors() {
    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(dir.path(), &binary, ["alice", "bob"]);
    let other = "#discord-18446744073709551615-123";
    let first = importer(&alice, 70);
    let second = importer_for(&alice, 71, "18446744073709551615", "123");
    let start = 1u64 << 53;
    let batch = |guild: u64, range: std::ops::RangeInclusive<u64>| {
        Value::Array(range.map(|offset| json!({
            "guild_id":guild.to_string(), "channel_id":"123", "message_id":(start + offset).to_string(),
            "author_id":"64","author_name":"Mallow","content":format!("archive {offset}"),
            "timestamp":"2019-01-01T00:00:00Z","edited_timestamp":null,
            "reference_id":null,"type":0,"flags":0,"deleted":false,"attachments":[]
        })).collect())
    };
    let subscribe = |ids: &[&str]| json!({"op":"snapshot","discord_channels":ids});
    let history = |chat: &str, direction: &str, cursor: &Value| json!({"op":"discord-history","chat":chat,"direction":direction,"cursor":cursor});
    let latest = |chat: &str| json!({"op":"discord-history","chat":chat,"direction":"latest"});
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        b.send(json!({"op":"submit","chat":"#general","id":"one","text":"native"}));
        let native = b.view["rows"].clone();
        b.send(subscribe(&[CHANNEL]));
        assert_eq!(b.view["discord_channels"], json!({}));
        for range in [51..=101, 1..=50] {
            b.send(first(batch(987654321, range)));
        }
        assert_eq!(
            b.view["chats"].as_array().unwrap().last().unwrap(),
            &json!({
                "id":CHANNEL, "name":"#discord-123", "kind":"channel", "encrypted":true,
            })
        );
        for range in [1..=50, 51..=101] {
            b.send(second(batch(u64::MAX, range)));
        }
        b.send(json!({"op":"snapshot"}));
        assert!(b.view.get("discord_history").is_none());
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 101);
        assert_eq!(b.view["rows"][0], native[0]);
        assert_eq!(
            b.view["rows"][1]["id"],
            "discord:987654321:123:9007199254740994"
        );
        assert_eq!(b.view["rows"][1]["disputed"], true);
        assert!(
            b.view["rows"].as_array().unwrap()[1..]
                .iter()
                .all(|row| row["chat"] == CHANNEL)
        );
        let hidden = json!({"count":101, "loaded":false, "older":null, "newer":null});
        assert_eq!(b.view["discord_channels"][other], hidden);
        for (chat, guild) in [(CHANNEL, "987654321"), (other, "18446744073709551615")] {
            let info = b.view["chats"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == chat)
                .unwrap();
            assert!(info["name"].as_str().unwrap().contains(guild));
        }
        b.send(subscribe(&[]));
        assert_eq!(b.view["rows"], native);
        assert_eq!(b.view["discord_channels"][CHANNEL], hidden);
        assert_eq!(b.view["discord_channels"][other], hidden);
        assert!(ordinary::refused_offline(&mut b, latest(CHANNEL)).contains("changed"));
        assert!(ordinary::refused_offline(&mut b, latest("#general")).contains("changed"));

        b.send(subscribe(&[CHANNEL, other]));
        let recent = b.view["rows"].clone();
        assert_eq!(recent.as_array().unwrap().len(), 201);
        let edge = |guild: u64| json!(format!("{:016x}{guild:016x}{:016x}", start + 2, 123));
        let older = edge(987654321);
        let other_older = edge(u64::MAX);
        assert_eq!(b.view["discord_channels"][CHANNEL]["older"], older);
        assert_eq!(b.view["discord_channels"][other]["older"], other_older);
        assert!(
            ordinary::refused_offline(&mut b, history(other, "older", &older)).contains("changed")
        );
        b.send(history(CHANNEL, "older", &older));
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 102);
        assert_eq!(b.view["rows"][1]["text"], "archive 1");
        assert_eq!(b.view["discord_channels"][other]["older"], other_older);
        assert!(
            ordinary::refused_offline(&mut b, history(CHANNEL, "older", &older))
                .contains("changed")
        );
        let newer = b.view["discord_channels"][CHANNEL]["newer"].clone();
        b.send(subscribe(&[other]));
        assert_eq!(b.view["discord_channels"][CHANNEL], hidden);
        assert!(
            ordinary::refused_offline(&mut b, history(CHANNEL, "newer", &newer))
                .contains("changed")
        );
        b.send(history(other, "older", &other_older));
        b.send(subscribe(&[CHANNEL, other]));
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 3);
        assert_eq!(b.view["rows"][1]["chat"], CHANNEL);
        assert_eq!(b.view["rows"][2]["chat"], other);
        b.send(history(CHANNEL, "newer", &newer));
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 102);
        b.send(latest(other));
        assert_eq!(b.view["rows"], recent);
        b.stop();
    });
}

#[test]
fn discord_subscriptions_require_at_most_32_canonical_chat_ids() {
    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice] = chain(dir.path(), &binary, ["alice"]);
    thread::scope(|scope| {
        let mut a = alice.start(scope);
        let ids: Vec<_> = (1..=33).map(|n| format!("#discord-1-{n}")).collect();
        for channels in [
            Value::Null,
            json!(CHANNEL),
            json!([CHANNEL, 1]),
            json!(["#general"]),
            json!(["#discord-1-0"]),
            json!(["#discord-01-2"]),
            json!(["#discord-1-+2"]),
            json!(["#discord-18446744073709551616-1"]),
            json!(ids),
        ] {
            let command = json!({"op":"snapshot","discord_channels":channels});
            assert!(ordinary::refused_offline(&mut a, command).contains("Discord"));
        }
        a.send(json!({"op":"snapshot"}));
        assert!(a.view.get("discord_channels").is_none());
        a.send(json!({"op":"snapshot","discord_channels":&ids[..32]}));
        assert_eq!(a.view["discord_channels"], json!({}));
        a.stop();
    });
}

#[test]
fn backfill_pages_keep_native_order_and_recheck_authority_without_new_posts() {
    let dir = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [alice, bob] = chain(dir.path(), &binary, ["alice", "bob"]);
    let sign = importer(&alice, 69);
    let batch =
        |start: u64, end: u64| {
            sign(Value::Array((start..=end).map(|id| json!({
            "guild_id":"987654321", "channel_id":"123", "message_id":id.to_string(),
            "author_id":"64","author_name":"Mallow","content":format!("archived {id}"),
            "timestamp":"2019-01-01T00:00:00Z","edited_timestamp":null,
            "reference_id":null,"type":0,"flags":0,"deleted":false,"attachments":[]
        })).collect()))
        };
    let navigate = |view: &Value, direction: &str| {
        json!({
            "op":"discord-history","chat":"#general","direction":direction,
            "cursor":view["discord_history"][direction]
        })
    };
    thread::scope(|scope| {
        let mut b = bob.start(scope);
        b.send(json!({"op":"submit","chat":"#general","id":"one","text":"native one"}));
        b.send(batch(51, 101));
        b.send(json!({"op":"submit","chat":"#general","id":"two","text":"native two"}));
        b.send(batch(1, 50));
        let recent = b.view["rows"].clone();
        assert_eq!(recent.as_array().unwrap().len(), 102);
        assert_eq!(recent[0]["text"], "archived 2");
        assert_eq!(recent[99]["text"], "archived 101");
        assert_eq!(recent[100]["text"], "native one");
        assert_eq!(recent[101]["text"], "native two");
        assert!(b.view["discord_history"]["newer"].is_null());
        let older = navigate(&b.view, "older");
        b.send(older.clone());
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 3);
        assert_eq!(b.view["rows"][0]["text"], "archived 1");
        assert!(b.view["discord_history"]["older"].is_null());
        assert!(ordinary::refused_offline(&mut b, older.clone()).contains("changed"));
        b.send(navigate(&b.view, "newer"));
        assert_eq!(b.view["rows"], recent);
        b.send(older);
        b.send(json!({"op":"discord-history","chat":"#general","direction":"latest"}));
        assert_eq!(b.view["rows"], recent);

        // No new General posts. A new founder root invalidates both grants
        // even on a reader which already cached the old projection.
        alice.network(&["rotate-root"]);
        let a = alice.start(scope);
        b.until(|v| {
            v["discord_history"].is_null()
                && v["network_warning"]
                    .as_str()
                    .is_some_and(|w| w.contains("Discord"))
        });
        assert_eq!(b.view["rows"].as_array().unwrap().len(), 2);
        a.stop();
        b.stop();
    });
}
