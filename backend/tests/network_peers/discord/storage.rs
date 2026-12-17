//! Reproducible, wholly synthetic sizing run. See doc/storage.md.
use super::*;
use std::os::unix::fs::MetadataExt;

fn message(i: u64) -> Value {
    // A permutation of 100 percentiles, not runs of similarly sized messages.
    let length = match i * 37 % 100 {
        n @ 0..=48 => 8 + n,
        49..=50 => 60,
        n @ 51..=89 => 60 + 3 * (n - 50),
        90..=96 => 320,
        97..=98 => 768,
        _ => 2000,
    };
    let mut random = blake3::Hasher::new()
        .update(&i.to_be_bytes())
        .finalize_xof();
    let mut bytes = [0; 2000];
    random.fill(&mut bytes);
    let author = bytes[0] % 32;
    let alphabet = b"etaoinshrdlucmfwypvbgkjqxz   ., ";
    let text: String = bytes
        .iter()
        .take(length as usize)
        .map(|b| char::from(alphabet[usize::from(*b) % alphabet.len()]))
        .collect();
    let time = |t: u64| {
        format!(
            "2026-01-{:02}T{:02}:{:02}:{:02}.123456Z",
            1 + t / 86400,
            t / 3600 % 24,
            t / 60 % 60,
            t % 60,
        )
    };
    let id = 1_200_000_000_000_000_000 + (i << 22);
    let reply = i % 100 == 41;
    let mut row = json!({
        "guild_id":"987654321","channel_id":"123","message_id":id.to_string(),
        "author_id":(700_000_000_000_000_000_u64 + u64::from(author)).to_string(),
        "author_name":format!("Writer {author}"), "content":text, "timestamp":time(i),
        "edited_timestamp":(i % 100 == 23).then(|| time(i + 5)),
        "reference_id":reply.then(|| (id - (1 << 22)).to_string()),
        "type":if reply {19} else {0}, "flags":0, "deleted":false, "attachments":[],
    });
    if i % 50 == 13 {
        row["reactions"] = json!([{"emoji":"👍","count":1}]);
    }
    row
}

// Stream the generator itself, independently of either projection, signature
// decoding, pagination, or search implementation. Keep private sizing data
// in the caller's scratch directory, never in test output.
#[test]
#[ignore = "generate expected literal search results for tool/linux-storage.py"]
fn synthetic_search_oracle() {
    use std::os::unix::fs::OpenOptionsExt;
    let path = env::var_os("LALIA_STORAGE_ORACLE").unwrap();
    let mut output = json!({});
    let mut targets = vec![("million", 1_000_000)];
    if env::var_os("LALIA_STORAGE_SMOKE").is_some() {
        targets = vec![("smoke", 1000)];
    } else if let Ok(value) = env::var("LALIA_STORAGE_INTERMEDIATE") {
        let count = value.parse::<u64>().unwrap();
        assert!((100_001..1_000_000).contains(&count));
        targets.push(("intermediate", count));
    }
    for (name, count) in targets {
        let mut hits = 0;
        let mut ids = blake3::Hasher::new();
        let mut bytes = 0;
        for index in (0..count).rev() {
            let row = message(index);
            let body = row["content"].as_str().unwrap();
            bytes += body.len();
            assert!(!body.contains('!'));
            if body.contains("the") {
                hits += 1;
                let id = row["message_id"].as_str().unwrap().parse::<u64>().unwrap();
                ids.update(&id.to_be_bytes());
            }
        }
        output[name] = json!({
            "hit": [ids.finalize().to_hex().as_str(), hits, bytes],
            "miss": [blake3::hash(&[]).to_hex().as_str(), 0, bytes],
        });
    }
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    serde_json::to_writer(file, &output).unwrap();
}

// Sum regular-file lengths and filesystem block charges, including hidden files.
fn measure(dir: &Path) -> (u64, u64) {
    let mut size = (0, 0);
    for file in fs::read_dir(dir).unwrap() {
        let file = file.unwrap();
        let meta = file.metadata().unwrap();
        let (bytes, disk) = if meta.is_dir() {
            measure(&file.path())
        } else {
            assert!(meta.is_file());
            (meta.len(), meta.blocks() * 512)
        };
        size.0 += bytes;
        size.1 += disk;
    }
    size
}

// Save only a fresh synthetic member after its last correlated response.
// Each timing run uses a private copy.
fn snapshot(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for item in fs::read_dir(from).unwrap() {
        let item = item.unwrap();
        let target = to.join(item.file_name());
        let kind = item.file_type().unwrap();
        if kind.is_dir() {
            snapshot(&item.path(), &target);
        } else {
            assert!(kind.is_file());
            fs::copy(item.path(), target).unwrap();
        }
    }
}

#[test]
#[ignore = "synthetic storage measurement; run explicitly in release mode"]
fn synthetic_storage() {
    let fixtures = env::var_os("LALIA_STORAGE_FIXTURES").map(PathBuf::from);
    let mut targets = vec![0, 1000, 10_000, 100_000];
    let smoke = env::var_os("LALIA_STORAGE_SMOKE").is_some();
    let mut intermediate = None;
    if let Some(dir) = &fixtures {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
        if smoke {
            targets.truncate(2);
        } else {
            if let Ok(value) = env::var("LALIA_STORAGE_INTERMEDIATE") {
                let count = value.parse::<u64>().unwrap();
                assert!((100_001..1_000_000).contains(&count));
                intermediate = Some(count);
                targets.push(count);
            }
            targets.push(1_000_000);
        }
    }
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    let [member] = chain(root.path(), &binary, ["Writer"]);
    let sign = importer(&member, 77);
    thread::scope(|scope| {
        let mut peer = member.start(scope);
        peer.send(json!({"op":"snapshot","discord_channels":[]}));
        let mut pages = 0;
        let mut rows = 0;
        let mut import = Duration::ZERO;
        let mut content = 0;
        let mut signed = 0;
        for target in targets {
            let start = Instant::now();
            while rows < target {
                let end = target.min(rows + 64);
                let page: Vec<_> = (rows..end).map(message).collect();
                content += page
                    .iter()
                    .map(|r| r["content"].as_str().unwrap().len())
                    .sum::<usize>();
                let command = sign(Value::Array(page));
                signed += command["signed"].as_str().unwrap().len() / 2;
                peer.send(command);
                pages += 1;
                rows = end;
            }
            import += start.elapsed();
            if rows > 0 {
                assert_eq!(peer.view["discord_channels"][CHANNEL]["count"], rows);
            }
            if let Some(dir) = &fixtures {
                if Some(rows) == intermediate {
                    snapshot(&member.dir, &dir.join("intermediate"));
                    println!("intermediate synthetic profile ready");
                    continue;
                }
                if rows == 1_000_000 {
                    snapshot(&member.dir, &dir.join("million"));
                } else if smoke && rows == 1000 {
                    snapshot(&member.dir, &dir.join("smoke"));
                }
            }
            let journal = match fs::metadata(member.dir.join("network.journal")) {
                Ok(meta) => meta.len(),
                Err(e) if rows == 0 && e.kind() == io::ErrorKind::NotFound => 0,
                Err(e) => panic!("{e}"),
            };
            println!(
                "rows={rows} pages={pages} content={content} signed={signed} import={import:?} member={:?} journal={journal}",
                measure(&member.dir),
            );
        }
        peer.stop();
    });
}

#[cfg(feature = "storage-trial")]
#[test]
fn lazy_windows_match_replay_and_reject_damage() {
    use hegel::generators as gs;
    let root = tempfile::tempdir().unwrap();
    let binary = current_peer();
    // Provision keys and authorize the bridge once. Every generated
    // history starts from its own copy of the empty member.
    let [empty] = chain(root.path(), &binary, ["Writer"]);
    let sign = importer(&empty, 77);
    hegel::Hegel::new(|tc| {
        let size = || tc.draw(gs::integers::<u64>().min_value(1).max_value(64));
        check_windows(&empty, &sign, [64, size(), 64, 64, size(), size()]);
    })
    .settings(hegel::Settings::new().test_cases(12))
    .run();
}

#[cfg(feature = "storage-trial")]
fn check_windows(empty: &Profile, sign: &impl Fn(Value) -> Value, lengths: [u64; 6]) {
    let root = tempfile::tempdir().unwrap();
    let member = Profile {
        binary: empty.binary,
        dir: root.path().join("member"),
    };
    snapshot(&empty.dir, &member.dir);
    let copy = Profile {
        binary: empty.binary,
        dir: root.path().join("trial"),
    };
    let trial = |mode: &str| {
        let mut command = copy.command();
        command
            .env("LALIA_STORAGE_COPY", &copy.dir)
            .env(lalia::network_discord::STORAGE_TRIAL, mode);
        command
    };
    thread::scope(|scope| {
        let mut writer = member.start(scope);
        writer.send(json!({"op":"snapshot","discord_channels":[]}));
        let mut start = 0;
        for length in lengths {
            let rows = (start..start + length).map(message).collect();
            writer.send(sign(Value::Array(rows)));
            start += length;
        }
        writer.stop();
        snapshot(&member.dir, &copy.dir);
        let prepared = trial("prepare").output().unwrap();
        assert!(
            prepared.status.success(),
            "{}",
            String::from_utf8_lossy(&prepared.stderr)
        );
        let mut replay = member.start(scope);
        let mut lazy = copy.start_with(scope, trial("browse"));
        let mut walk = vec![];
        for direction in [
            "snapshot", "older", "older", "older", "newer", "newer", "latest",
        ] {
            let history = &replay.view["discord_channels"][CHANNEL];
            let command = if direction == "snapshot" {
                json!({"op":"snapshot","discord_channels":[CHANNEL]})
            } else if direction == "latest" || history[direction].is_null() {
                json!({"op":"discord-history", "chat":CHANNEL, "direction":"latest"})
            } else {
                json!({"op":"discord-history", "chat":CHANNEL, "direction":direction,
                       "cursor":history[direction]})
            };
            walk.push(command.clone());
            replay.send(command.clone());
            lazy.send(command);
            assert_eq!(lazy.view["rows"], replay.view["rows"]);
            assert_eq!(
                lazy.view["discord_channels"],
                replay.view["discord_channels"]
            );
        }
        replay.stop();
        lazy.stop();
        // Replay the same requests. Damage to an older page must fail
        // when reached even if a more recent window succeeded.
        let journal = fs::read(copy.dir.join("network.journal")).unwrap();
        let mut first_page = 0; // Signup and baseline; genesis is implicit.
        for _ in 0..2 {
            assert_eq!(journal[first_page + 8], 12);
            let size =
                u32::from_le_bytes(journal[first_page + 4..first_page + 8].try_into().unwrap());
            first_page += lalia::network_log::FRAME_OVERHEAD + usize::try_from(size).unwrap();
        }
        assert!(matches!(journal[first_page + 8], 8 | 10));
        for (name, offset) in [
            ("network.head", 20),
            ("network.direct-head", -1),
            ("network.trial", 0),
            ("network.trial", -5),
            ("network.journal", -1),
            ("network.journal", 100),
            ("network.journal", isize::try_from(first_page + 28).unwrap()),
        ] {
            let path = copy.dir.join(name);
            let original = fs::read(&path).unwrap();
            let mut damaged = original.clone();
            let i = if offset < 0 { damaged.len() } else { 0 };
            damaged[i.checked_add_signed(offset).unwrap()] ^= 1;
            fs::write(&path, damaged).unwrap();
            let (input, mut send) = io::pipe().unwrap();
            for request in &walk {
                writeln!(send, "{request}").unwrap();
            }
            drop(send);
            let result = trial("browse").stdin(input).output().unwrap();
            assert!(!result.status.success(), "accepted damaged {name}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("synthetic history")
                    || String::from_utf8_lossy(&result.stderr)
                        .contains("invalid encrypted General post")
            );
            fs::write(&path, original).unwrap();
        }
    });
}
