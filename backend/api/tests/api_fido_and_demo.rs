//! Integration tests for F1..F9 (`lalia-api` FIDO2 enroll/recover, total device loss re-admission,
//! second-launch README demo, and 0700/0600 file permissions).

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use lalia_api::api::*;
use lalia_node::HmacSecretOutput;
use lalia_node::fido2::{Fido2Provider, ProviderError};
use lalia_proto::sender_keys::PersistedKeyBook;

static NEXT_DIR: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("lalia_api_{tag}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn sub(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn found(dir: String) -> SessionOpenDto {
    create_profile(dir, "will".into(), true).unwrap()
}

/// Admit a new device while the founder is open, and connect the two.
fn joined(
    founder: &SessionOpenDto,
    dir: String,
    name: &str,
    member: Option<String>,
) -> SessionOpenDto {
    let network = export_join(founder.session_id).unwrap();
    let request = prepare_join(dir.clone(), name.into(), member, network).unwrap();
    let join = admit_member_device(founder.session_id, request).unwrap();
    let session = open_joined_session(dir, join, true).unwrap();
    connect_sessions(founder.session_id, session.session_id).unwrap();
    session
}

fn mode_of(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

struct MockKey {
    enrolled_user_ids: Mutex<Vec<[u8; 32]>>,
    enrolled_secrets: Mutex<Vec<[u8; 32]>>,
    decoy_secret: [u8; 32],
}

impl MockKey {
    fn new() -> Self {
        Self {
            enrolled_user_ids: Mutex::new(Vec::new()),
            enrolled_secrets: Mutex::new(Vec::new()),
            decoy_secret: [0xde; 32],
        }
    }

    fn eval(secret: &[u8; 32], rp_id: &str, salt: &[u8; 32]) -> HmacSecretOutput {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret);
        let mut ctx = ring::hmac::Context::with_key(&key);
        ctx.update(rp_id.as_bytes());
        ctx.update(salt);
        let mut out = [0u8; 32];
        out.copy_from_slice(&ctx.sign().as_ref()[..32]);
        HmacSecretOutput::from_bytes(out)
    }
}

impl Fido2Provider for MockKey {
    fn enroll_resident_hmac_secret(
        &self,
        rp_id: &str,
        user_id: &[u8; 32],
        salt: &[u8; 32],
        pin: &str,
    ) -> Result<HmacSecretOutput, ProviderError> {
        if pin.is_empty() {
            return Err(ProviderError::PinRequired);
        }
        self.enrolled_user_ids.lock().unwrap().push(*user_id);
        let cred_secret = lalia_node::blake3_hash(user_id);
        self.enrolled_secrets.lock().unwrap().push(cred_secret);
        Ok(Self::eval(&cred_secret, rp_id, salt))
    }

    fn assert_resident_hmac_secrets(
        &self,
        rp_id: &str,
        salt: &[u8; 32],
        pin: &str,
    ) -> Result<Vec<HmacSecretOutput>, ProviderError> {
        if pin.is_empty() {
            return Err(ProviderError::PinRequired);
        }
        // Return unrelated decoy FIRST to prove multi-credential selection (F3)!
        let mut outs = vec![Self::eval(&self.decoy_secret, rp_id, salt)];
        for sec in self.enrolled_secrets.lock().unwrap().iter() {
            outs.push(Self::eval(sec, rp_id, salt));
        }
        Ok(outs)
    }
}

#[test]
fn founder_name_limit_precedes_profile_creation() {
    let r = TempDir::new("founder");
    let name = "é".repeat(64);
    assert_eq!(name.len(), 128);
    let Err(reason) = create_profile(r.sub("profile"), format!("{name}x"), true) else {
        panic!("accepted a 129-byte founder name")
    };
    assert_eq!(
        reason,
        ApiError::Rejected(lalia_node::roster::RosterError::LimitExceeded)
    );
    assert!(!r.path("profile").try_exists().unwrap());

    let first = create_profile(r.sub("profile"), name, true).unwrap();
    close_session(first.session_id).unwrap();
    let reopened = open_local_session(r.sub("profile"), true).unwrap();
    assert_eq!(reopened.member_id_hex, first.member_id_hex);
    assert_eq!(reopened.device_id_hex, first.device_id_hex);
    assert_eq!(reopened.default_chat_id_hex, first.default_chat_id_hex);
    close_session(reopened.session_id).unwrap();
}

/// F1:
/// Supplying `existing_member_id_hex` binds a fresh replacement device keypair to the same member
/// identity while minting a brand-new Ed25519/X25519 device keypair!
#[test]
fn fresh_device_re_admits_with_existing_member_id() {
    let r = TempDir::new("member");
    let will = found(r.sub("will"));
    let network = export_join(will.session_id).unwrap();
    close_session(will.session_id).unwrap();
    let old = prepare_join(r.sub("old"), "bob".into(), None, network.clone()).unwrap();
    let member = Some(old.member_id_hex.clone());
    let replacement = prepare_join(r.sub("new"), "bob".into(), member, network).unwrap();
    assert_eq!(replacement.member_id_hex, old.member_id_hex);
    assert_ne!(replacement.device_id_hex, old.device_id_hex);
    assert_ne!(replacement.enc_pub_hex, old.enc_pub_hex);
}

/// F7 + F8:
/// - Profile directories are `0700` and their identities `0600`.
/// - Both reopen after a restart without the other, and `do_create_dm` still succeeds.
#[test]
fn readme_second_launch_rejoins_creates_dm_and_enforces_private_perms() {
    let r = TempDir::new("relaunch");
    let will = found(r.sub("will"));
    assert_eq!(mode_of(&r.path("will")), 0o700);
    assert_eq!(mode_of(&r.path("will/identity.cbor")), 0o600);

    let bob = joined(&will, r.sub("bob"), "bob", None);
    assert_eq!(mode_of(&r.path("bob")), 0o700);
    assert_eq!(mode_of(&r.path("bob/identity.cbor")), 0o600);

    close_session(bob.session_id).unwrap();
    close_session(will.session_id).unwrap();

    // Second launch: nobody has to admit Bob again.
    let will2 = open_local_session(r.sub("will"), true).unwrap();
    let bob2 = open_local_session(r.sub("bob"), true).unwrap();
    assert_eq!(bob2.member_id_hex, bob.member_id_hex);
    let dm = do_create_dm(will2.session_id, vec![bob2.member_id_hex.clone()]).unwrap();
    assert!(!dm.reused);

    close_session(bob2.session_id).unwrap();
    close_session(will2.session_id).unwrap();
}

/// End-to-end F1/F2/F3/F4/F6/F9 through `lalia-api`:
/// 1. Enrollment rejects empty PIN and missing roster signer BEFORE touching hardware key.
/// 2. Founder enrolls a YubiKey twice -> each enrollment gets a distinct random `user_id` (F2).
/// 3. Founder creates a DM with Bob and posts a secret message.
/// 4. A fresh device of the same member joins (F1). It has no key for that message.
/// 5. Recovery with a multi-credential mock (decoy first, F3) installs the key once the wrap has
///    arrived, the message becomes readable, and a second run finds nothing left to install (F6).
#[test]
fn end_to_end_fido2_enroll_device_loss_and_recover_through_api() {
    let r = TempDir::new("fido_e2e");
    let key = MockKey::new();

    let will = found(r.sub("will"));
    let bob = joined(&will, r.sub("bob"), "bob", None);

    // F2: Bob (no dev_roster_signer) is rejected BEFORE touching the hardware key!
    assert!(
        do_enroll_fido2_reader_with_provider(bob.session_id, None, "1234".into(), &key).is_err()
    );
    assert!(key.enrolled_user_ids.lock().unwrap().is_empty());

    // F4: Empty PIN is rejected BEFORE touching the hardware key!
    assert!(
        do_enroll_fido2_reader_with_provider(will.session_id, None, String::new(), &key).is_err()
    );
    assert!(key.enrolled_user_ids.lock().unwrap().is_empty());

    // F2: Two enrollments on the same key receive DISTINCT random 32-byte user_ids!
    let e1 =
        do_enroll_fido2_reader_with_provider(will.session_id, None, "1234".into(), &key).unwrap();
    let e2 =
        do_enroll_fido2_reader_with_provider(will.session_id, None, "1234".into(), &key).unwrap();
    assert_ne!(e1.reader_device_hex, e2.reader_device_hex);
    {
        let ids = key.enrolled_user_ids.lock().unwrap();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    // Create 1:1 DM between Will & Bob; Will posts a secret message wrapped to his enrolled
    // Fido2Reader (synchronously persisted in Will's DM replica before replacement joins).
    let dm = do_create_dm(will.session_id, vec![bob.member_id_hex.clone()]).unwrap();
    close_session(bob.session_id).unwrap();
    let _msg_commit = do_send_post(
        will.session_id,
        dm.dm_id_hex.clone(),
        "will-dm-1".into(),
        "top secret dm before device loss".into(),
        "top secret dm before device loss".into(),
        None,
        Vec::new(),
    )
    .unwrap();

    // A brand-new replacement device, which has no sender keys at all.
    let will_new = joined(
        &will,
        r.sub("will_replacement"),
        "will",
        Some(will.member_id_hex.clone()),
    );
    assert_eq!(will_new.member_id_hex, will.member_id_hex);
    assert_ne!(will_new.device_id_hex, will.device_id_hex);

    // Bob is gone, so only the new device can confirm the message. By then it
    // has the wrap too, but no key until the security key opens it.
    let mut frames = App::open(will.session_id);
    loop {
        let frame = frames.next().unwrap();
        let mut chats = frame.channels.channels.iter();
        if chats.any(|c| c.id_hex == dm.dm_id_hex && c.unconfirmed == 0) {
            break;
        }
    }
    let recover =
        || do_recover_dms_with_provider(will_new.session_id, None, "1234".into(), &key).unwrap();
    // This device has a key of its own by then, which recovery must keep.
    let post = do_send_post(
        will_new.session_id,
        will_new.default_chat_id_hex.clone(),
        "own".into(),
        "from the new device".into(),
        "from the new device".into(),
        None,
        Vec::new(),
    );
    assert_eq!(post.unwrap().refusal, None);
    let before = saved_keys(&r.path("will_replacement/lalia.sqlite3"));
    assert!(!before.is_empty());
    let rec = recover();
    let after = saved_keys(&r.path("will_replacement/lalia.sqlite3"));
    assert!(before.is_subset(&after) && before.len() < after.len());
    assert!(rec.installed >= 1, "rec={rec:?}");
    assert_eq!(rec.unavailable, 0, "rec={rec:?}");

    // The key makes the secret message readable.
    let mut frames = App::open(will_new.session_id);
    let window = WindowRequestDto {
        chat_id_hex: dm.dm_id_hex.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 50,
        at: None,
    };
    show_windows(will_new.session_id, 1, vec![window], vec![]).unwrap();
    loop {
        let frame = frames.next().unwrap();
        let mut rows = frame.windows.iter().flat_map(rows);
        if rows.any(|row| body(row).text == "top secret dm before device loss") {
            break;
        }
    }

    // Re-running recovery reports `installed: 0`, `already_present >= 1`, `unavailable: 0`.
    let rerun = recover();
    assert_eq!(rerun.installed, 0);
    assert!(rerun.already_present >= 1);
    assert_eq!(rerun.unavailable, 0);

    close_session(will_new.session_id).unwrap();
    close_session(will.session_id).unwrap();
}

fn saved_keys(database: &Path) -> BTreeSet<Vec<u8>> {
    let book: PersistedKeyBook = rusqlite::Connection::open(database)
        .unwrap()
        .query_row("SELECT payload FROM sender_keys_store", [], |r| {
            r.get::<_, Vec<u8>>(0)
        })
        .map(|raw| lalia_node::decode_cbor(&raw).unwrap())
        .unwrap();
    (book.keys.iter())
        .map(|k| [&k.key_id.as_bytes()[..], &k.key_bytes[..]].concat())
        .collect()
}

fn body(row: &ItemRowDto) -> &ChatBodyDto {
    row.body.chat.as_ref().unwrap()
}

/// V1 + V2 + V3 + R9 frame invariants, with resizes in a quiet chat:
/// - Each of 10 resizes in a quiet chat gets its frame, with one cached window.
/// - Older `show(5)` arriving AFTER `show(10)` is ignored.
/// - Leaving/hiding a chat drops it from the visible map and its `R9` signature cache.
/// - Closing the session ends the reading loop.
/// - `do_mark_read` takes the place of a row and nothing else.
#[test]
fn v1_v2_v3_quiet_resizes_stale_show_ignored_hide_drops_cache_and_close_ends_the_loop() {
    let r = TempDir::new("v1_one_task");
    let will = found(r.sub("will"));
    let bob = joined(&will, r.sub("bob"), "bob", None);
    let dm = do_create_dm(will.session_id, vec![bob.member_id_hex.clone()]).unwrap();

    let mut rx = App::open(will.session_id);
    // The first frame does not wait for a `show` (show_number = 0).
    let init = rx.next().unwrap();
    assert_eq!(init.show_number, 0);
    assert_eq!(cached_windows(will.session_id).unwrap(), 0);

    // Resize 10 times in a completely quiet chat: each acknowledged with its `show_number`,
    // and strictly ONE cached chat!
    for n in 1u64..=10 {
        show_windows(
            will.session_id,
            n,
            vec![WindowRequestDto {
                chat_id_hex: will.default_chat_id_hex.clone(),
                feature: FeatureDto::Chat,
                item: None,
                limit: (n as u32) * 10,
                at: None,
            }],
            vec![],
        )
        .unwrap();
        let frame = loop {
            let f = rx.next().unwrap();
            assert!(
                f.show_number <= n,
                "intervening frame must not exceed requested show_number {n}, got {}",
                f.show_number
            );
            if f.show_number == n {
                break f;
            }
        };
        assert_eq!(frame.windows.len(), 1);
        assert_eq!(frame.windows[0].limit, (n as u32) * 10);
        assert_eq!(cached_windows(will.session_id).unwrap(), 1);
    }

    // Late older `show(5)` MUST be ignored (no overwrite of show_number=10 / limit=100)!
    show_windows(
        will.session_id,
        5,
        vec![WindowRequestDto {
            chat_id_hex: will.default_chat_id_hex.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 50,
            at: None,
        }],
        vec![],
    )
    .unwrap();
    let post = do_send_post(
        will.session_id,
        will.default_chat_id_hex.clone(),
        "quiet-post-1".into(),
        "hello quiet".into(),
        "hello quiet".into(),
        None,
        Vec::new(),
    )
    .unwrap();
    let mut place = None;
    while place.is_none() {
        let f = rx.next().unwrap();
        assert_eq!(
            f.show_number, 10,
            "late show(5) must NOT downgrade show(10)"
        );
        assert_eq!(f.windows[0].limit, 100);
        if f.state_rev >= post.state_rev {
            assert_eq!(rows(&f.windows[0]).len(), 1);
            assert_eq!(Some(&rows(&f.windows[0])[0].id), post.item.as_ref());
            place = Some(rows(&f.windows[0])[0].at.clone());
        }
    }

    let place = place.unwrap();

    // V3: `do_mark_read` takes the place of a row and nothing else.
    assert!(
        do_mark_read(
            will.session_id,
            init.channels.personal_chat_id_hex.clone(),
            will.default_chat_id_hex.clone(),
            "read-alias".into(),
            "quiet-post-1".into(),
            i64::MAX,
        )
        .is_err()
    );
    assert!(
        do_mark_read(
            will.session_id,
            init.channels.personal_chat_id_hex.clone(),
            will.default_chat_id_hex.clone(),
            "read-id".into(),
            post.item.unwrap(),
            i64::MAX,
        )
        .is_err()
    );
    let read = do_mark_read(
        will.session_id,
        init.channels.personal_chat_id_hex.clone(),
        will.default_chat_id_hex.clone(),
        "read-post".into(),
        place,
        i64::MAX,
    )
    .unwrap();
    assert_eq!(read.refusal, None);
    assert!(read.state_rev >= post.state_rev);

    // V1(b): Show 2 chats -> sig_cache_chats == 2; hide DM -> sig_cache_chats drops back to 1!
    show_windows(
        will.session_id,
        11,
        vec![
            WindowRequestDto {
                chat_id_hex: will.default_chat_id_hex.clone(),
                feature: FeatureDto::Chat,
                item: None,
                limit: 100,
                at: None,
            },
            WindowRequestDto {
                chat_id_hex: dm.dm_id_hex.clone(),
                feature: FeatureDto::Chat,
                item: None,
                limit: 50,
                at: None,
            },
        ],
        vec![],
    )
    .unwrap();
    loop {
        let f = rx.next().unwrap();
        if f.show_number == 11 {
            assert_eq!(f.windows.len(), 2);
            break;
        }
    }
    assert_eq!(cached_windows(will.session_id).unwrap(), 2);

    show_windows(
        will.session_id,
        12,
        vec![WindowRequestDto {
            chat_id_hex: will.default_chat_id_hex.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 100,
            at: None,
        }],
        vec![],
    )
    .unwrap();
    loop {
        let f = rx.next().unwrap();
        if f.show_number == 12 {
            assert_eq!(f.windows.len(), 1);
            break;
        }
    }
    assert_eq!(cached_windows(will.session_id).unwrap(), 1);

    close_session(bob.session_id).unwrap();
    close_session(will.session_id).unwrap();
    assert!(rx.next().is_none());
}

/// W2 + W4 + W5:
/// - W4: Restarting a persistent session keeps ONE revision counter (`state_tx` via `send_modify`),
///   so startup commits before the first `next_frame` are NEVER lost (initial frame `state_rev`
///   already reflects startup state, and resending an existing post never hangs).
/// - W5: 24 commits to a HIDDEN DM (not in `show_windows`) each emit a frame advancing `state_rev`
///   without re-reading or polluting the visible `#general` cache.
/// - W2: Passing bad chat IDs (`"#old-channel"`, `"x"`) in `show_windows` succeeds, isolates their
///   errors to their own `WindowDto` entries, and never blocks valid chats or later `show()`s.
#[test]
fn w2_w4_w5_restart_resend_hidden_chat_commits_and_bad_chat_isolation() {
    let r = TempDir::new("w2_w4_w5");
    let will_dir = r.sub("will");
    let bob_dir = r.sub("bob");

    // W4 phase 1: open persistent session, post `"one"`, create a hidden DM with Bob, then close.
    let will1 = found(will_dir.clone());
    let bob = joined(&will1, bob_dir, "bob", None);
    let dm = do_create_dm(will1.session_id, vec![bob.member_id_hex.clone()]).unwrap();
    let post1 = do_send_post(
        will1.session_id,
        will1.default_chat_id_hex.clone(),
        "11".repeat(16),
        "one".into(),
        "one".into(),
        None,
        Vec::new(),
    )
    .unwrap();
    assert!(post1.state_rev > 0);
    close_session(bob.session_id).unwrap();
    close_session(will1.session_id).unwrap();

    // W4 phase 2: reopen persistent session (any startup commit happens before subscribe).
    let will2 = open_local_session(will_dir, true).unwrap();
    let mut rx = App::open(will2.session_id);
    let init = rx.next().unwrap();
    assert_eq!(init.show_number, 0);
    show_windows(
        will2.session_id,
        1,
        vec![WindowRequestDto {
            chat_id_hex: will2.default_chat_id_hex.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 50,
            at: None,
        }],
        vec![],
    )
    .unwrap();
    let f1 = loop {
        let f = rx.next().unwrap();
        if f.show_number == 1 {
            break f;
        }
    };
    assert_eq!(f1.windows.len(), 1);
    assert_eq!(rows(&f1.windows[0]).len(), 1);
    assert_eq!(body(&rows(&f1.windows[0])[0]).text, "one");

    // Re-send the exact same post (`client_id = "11"*16`) after restart: commit.state_rev MUST
    // already be <= f1.state_rev (or quickly reached by the next frame), NEVER hanging!
    let resend = do_send_post(
        will2.session_id,
        will2.default_chat_id_hex.clone(),
        "11".repeat(16),
        "one".into(),
        "one".into(),
        None,
        Vec::new(),
    )
    .unwrap();
    assert!(
        f1.state_rev >= resend.state_rev,
        "W4: initial post-restart state_rev {} must already cover idempotent resend rev {}",
        f1.state_rev,
        resend.state_rev
    );

    // W5: DM is HIDDEN (only `#general` is shown). 24 commits to hidden DM MUST each advance
    // `state_rev` and emit a frame on the single watch stream without caching the hidden DM.
    let mut last_rev = f1.state_rev;
    for i in 0..24u32 {
        let words = format!("hidden msg {i}");
        let c = do_send_post(
            will2.session_id,
            dm.dm_id_hex.clone(),
            format!("hidden-dm-{i}"),
            words.clone(),
            words,
            None,
            Vec::new(),
        )
        .unwrap();
        assert!(c.state_rev > last_rev);
        loop {
            let f = rx.next().unwrap();
            last_rev = last_rev.max(f.state_rev);
            if f.state_rev >= c.state_rev {
                assert_eq!(f.windows.len(), 1);
                assert_eq!(f.windows[0].chat_id_hex, will2.default_chat_id_hex);
                break;
            }
        }
    }
    assert_eq!(cached_windows(will2.session_id).unwrap(), 1);

    // W2: Bad chat IDs mixed with `#general` MUST succeed in `show_windows`, isolate errors per
    // window, keep `#general` live & writable, and allow subsequent `show_windows` updates.
    show_windows(
        will2.session_id,
        2,
        vec![
            WindowRequestDto {
                chat_id_hex: will2.default_chat_id_hex.clone(),
                feature: FeatureDto::Chat,
                item: None,
                limit: 50,
                at: None,
            },
            WindowRequestDto {
                chat_id_hex: "#old-channel".into(),
                feature: FeatureDto::Chat,
                item: None,
                limit: 50,
                at: None,
            },
            WindowRequestDto {
                chat_id_hex: "x".into(),
                feature: FeatureDto::Chat,
                item: None,
                limit: 50,
                at: None,
            },
        ],
        vec![],
    )
    .unwrap();
    let f2 = loop {
        let f = rx.next().unwrap();
        if f.show_number == 2 {
            break f;
        }
    };
    assert_eq!(f2.windows.len(), 3);
    let gen_w = f2
        .windows
        .iter()
        .find(|w| w.chat_id_hex == will2.default_chat_id_hex)
        .unwrap();
    let old_w = f2
        .windows
        .iter()
        .find(|w| w.chat_id_hex == "#old-channel")
        .unwrap();
    let x_w = f2.windows.iter().find(|w| w.chat_id_hex == "x").unwrap();
    assert_eq!(gen_w.status.state, StateDto::Ready);
    assert_eq!(rows(gen_w).len(), 1);
    assert_eq!(old_w.status.state, StateDto::Failed);
    assert!(old_w.status.text.is_some());
    assert!(rows(old_w).is_empty());
    assert_eq!(x_w.status.state, StateDto::Failed);
    assert!(x_w.status.text.is_some());
    assert!(rows(x_w).is_empty());
    assert_eq!(cached_windows(will2.session_id).unwrap(), 1);

    let post2 = do_send_post(
        will2.session_id,
        will2.default_chat_id_hex.clone(),
        "post-two".into(),
        "two".into(),
        "two".into(),
        None,
        Vec::new(),
    )
    .unwrap();
    let f_post2 = loop {
        let f = rx.next().unwrap();
        if f.state_rev >= post2.state_rev {
            break f;
        }
    };
    let gen_after = f_post2
        .windows
        .iter()
        .find(|w| w.chat_id_hex == will2.default_chat_id_hex)
        .unwrap();
    assert_eq!(gen_after.status.state, StateDto::Ready);
    assert_eq!(
        rows(gen_after)
            .iter()
            .map(|row| body(row).text.as_str())
            .collect::<Vec<_>>(),
        vec!["one", "two"]
    );

    // Subsequent show_windows removing bad chats works cleanly.
    show_windows(
        will2.session_id,
        3,
        vec![WindowRequestDto {
            chat_id_hex: will2.default_chat_id_hex.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 50,
            at: None,
        }],
        vec![],
    )
    .unwrap();
    let f3 = loop {
        let f = rx.next().unwrap();
        if f.show_number == 3 {
            break f;
        }
    };
    assert_eq!(f3.windows.len(), 1);
    assert_eq!(f3.windows[0].status.state, StateDto::Ready);

    close_session(will2.session_id).unwrap();
    assert!(rx.next().is_none());
}

/// A damaged receipt never becomes readable, so waiting would not help.
#[test]
fn a_damaged_receipt_is_a_conflict_without_an_item() {
    let r = TempDir::new("damaged_receipt");
    let will = found(r.sub("will"));
    let chat = will.default_chat_id_hex.clone();
    let send = |id| {
        do_send_post(
            id,
            chat.clone(),
            "one".into(),
            "text".into(),
            "text".into(),
            None,
            Vec::new(),
        )
    };
    assert_eq!(send(will.session_id).unwrap().refusal, None);
    close_session(will.session_id).unwrap();
    rusqlite::Connection::open(r.path("will/lalia.sqlite3"))
        .unwrap()
        .execute("UPDATE sent SET device=x'00'", [])
        .unwrap();
    let will = open_local_session(r.sub("will"), true).unwrap();
    let answer = send(will.session_id).unwrap();
    assert_eq!(answer.refusal, Some(RefusalKindDto::Conflict));
    assert_eq!(answer.item, None);
}

/// The app reads through a page: what came after it was not on the screen.
#[test]
fn a_read_covers_the_page_that_was_shown() {
    let r = TempDir::new("read_page");
    let will = found(r.sub("will"));
    let bob = joined(&will, r.sub("bob"), "bob", None);
    let chat = will.default_chat_id_hex.clone();
    let mut app = App::open(will.session_id);
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(will.session_id, 1, vec![window], vec![]).unwrap();
    let mut unread = |n: u32| loop {
        let frame = app.next().unwrap();
        let mut chats = frame.channels.channels.iter();
        let count = chats.find(|c| c.id_hex == chat).unwrap().unread_count;
        if frame.show_number == 1 && count == Some(n) {
            return (frame.channels.personal_chat_id_hex, frame.windows);
        }
    };
    let post = |n: u8| {
        let (id, text) = (format!("post-{n}"), format!("text {n}"));
        let sent = do_send_post(
            bob.session_id,
            chat.clone(),
            id,
            text.clone(),
            text,
            None,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(sent.refusal, None);
    };
    let read = |personal: &str, page: &WindowDto, row: &ItemRowDto| {
        let (id, target) = (will.session_id, row.at.clone());
        let action = format!("read-{}-{}", page.arrival, row.id);
        do_mark_read(
            id,
            personal.into(),
            chat.clone(),
            action,
            target,
            page.arrival,
        )
        .unwrap()
    };
    post(1);
    post(2);
    let (personal, old) = unread(2);
    post(3);
    let (_, new) = unread(3);
    let newest = rows(&new[0]).last().unwrap();
    // The person saw the newest row in a page that had only two messages.
    assert!(read(&personal, &old[0], newest).item.is_some());
    unread(1);
    assert!(read(&personal, &new[0], newest).item.is_some());
    unread(0);
    // Nothing new was seen, so nothing is written.
    assert!(read(&personal, &new[0], newest).item.is_none());
}
