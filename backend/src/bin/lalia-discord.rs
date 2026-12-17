//! Offline Discord page and title signer. Only the public key and successful
//! replies may contain data derived from the private key file or the input stream.

use lalia_core::{discord, signed::SigningKey};
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::{
    env,
    ffi::OsString,
    fmt,
    io::{self, BufRead, Read, Write},
    path::Path,
};

const MAX_LINE: usize = 2 * 1024 * 1024;

#[cfg(unix)]
fn key(path: &Path, init: bool) -> io::Result<SigningKey> {
    use ring::rand::{SecureRandom, SystemRandom};
    use rustix::fs::{Mode, OFlags, open};
    use std::{
        fs::{File, Permissions},
        os::unix::fs::{MetadataExt, PermissionsExt},
    };
    use zeroize::Zeroizing;

    // POSIX geteuid has no preconditions; rustix's process feature is off.
    unsafe extern "C" {
        safe fn geteuid() -> std::ffi::c_uint;
    }

    let mut seed = Zeroizing::new([0; 32]);
    if init {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = open(
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged
            .as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
        SystemRandom::new()
            .fill(&mut *seed)
            .map_err(|_| io::Error::other("randomness unavailable"))?;
        staged.write_all(&seed[..])?;
        staged.as_file().sync_all()?;
        staged.persist_noclobber(path)?;
        File::from(dir).sync_all()?;
    } else {
        // Check the descriptor we actually read. NONBLOCK avoids waiting
        // for a writer if a FIFO is substituted for the key.
        let flags =
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
        let mut file = File::from(open(path, flags, Mode::empty())?);
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.uid() != geteuid()
            || meta.nlink() != 1
            || meta.mode() & 0o7777 != 0o600
            || meta.len() != 32
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        file.read_exact(&mut *seed)?;
    }
    Ok(SigningKey::from_bytes(&seed))
}

#[cfg(not(unix))]
fn key(_: &Path, _: bool) -> io::Result<SigningKey> {
    Err(io::ErrorKind::Unsupported.into())
}

// Value alone silently keeps the last occurrence of each key. Require
// unique fields throughout, including within attachments and reactions.
struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        input.deserialize_any(Fields).map(Self)
    }
}

struct Fields;

impl<'de> Visitor<'de> for Fields {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a spool value")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
        let mut fields = Map::new();
        while let Some((name, Unique(value))) = map.next_entry::<String, Unique>()? {
            if fields.insert(name, value).is_some() {
                return Err(M::Error::custom("duplicate field"));
            }
        }
        Ok(Value::Object(fields))
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Value, S::Error> {
        let mut items = Vec::new();
        while let Some(Unique(value)) = seq.next_element()? {
            items.push(value);
        }
        Ok(Value::Array(items))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(s.into())
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(b.into())
    }

    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(n.into())
    }
}

fn sign(key: &SigningKey, line: &[u8]) -> Result<Vec<u8>, discord::Error> {
    use discord::Error::InvalidRecord as Invalid;

    let Unique(request) = serde_json::from_slice(line).map_err(|_| Invalid)?;
    if request.as_object().ok_or(Invalid)?.len() != 2 {
        return Err(Invalid);
    }
    let genesis = request["genesis"].as_str().ok_or(Invalid)?;
    let rows = request["rows"].as_array().ok_or(Invalid)?;
    if genesis.bytes().any(|b| b.is_ascii_uppercase()) || rows.is_empty() {
        return Err(Invalid);
    }
    let mut id = [0; 32];
    hex::decode_to_slice(genesis, &mut id).map_err(|_| Invalid)?;
    match rows.as_slice() {
        [row] if row.get("channel_name").is_some() => discord::sign_title(key, id, row),
        _ => discord::sign(key, id, rows),
    }
}

fn serve(key: &SigningKey, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut bounded = input.by_ref().take((MAX_LINE + 1) as u64);
        if bounded.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let result = if line.len() > MAX_LINE && !line.ends_with(b"\n") {
            // Drain just this request without allocating for its tail.
            input.skip_until(b'\n')?;
            Err(discord::Error::Limit)
        } else {
            sign(key, &line)
        };
        match result {
            Ok(bytes) => writeln!(output, r#"{{"signed":"{}"}}"#, hex::encode(bytes))?,
            Err(discord::Error::Limit) => output.write_all(b"{\"error\":\"limit\"}\n")?,
            Err(_) => output.write_all(b"{\"error\":\"invalid\"}\n")?,
        }
        output.flush()?;
    }
}

fn run(args: &[OsString], input: impl BufRead, mut output: impl Write) -> Result<(), &'static str> {
    const USAGE: &str = "usage: lalia-discord KEYFILE init|public|sign";
    let [path, command] = args else {
        return Err(USAGE);
    };
    if !matches!(command.to_str(), Some("init" | "public" | "sign")) {
        return Err(USAGE);
    }
    let key = key(Path::new(path), command == "init").map_err(|_| "key file unavailable")?;
    if command == "sign" {
        serve(&key, input, output)
    } else {
        writeln!(output, "{}", hex::encode(key.verifying_key().to_bytes()))
            .and_then(|_| output.flush())
    }
    .map_err(|_| "stream error")
}

fn main() -> Result<(), &'static str> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    run(&args, io::stdin().lock(), io::stdout().lock())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    const GENESIS: [u8; 32] = [0xab; 32];

    fn invoke(path: &Path, command: &str, input: &[u8]) -> Result<String, &'static str> {
        let mut output = Vec::new();
        let result = run(&[path.into(), command.into()], input, &mut output);
        if result.is_err() {
            assert!(output.is_empty());
        }
        result.map(|_| String::from_utf8(output).unwrap())
    }

    fn request() -> Value {
        json!({"genesis":hex::encode(GENESIS), "rows":[
            {
                "guild_id":"111", "channel_id":"222", "message_id":"9", "deleted":false,
                "author_id":"333", "author_name":"Private Name", "content":"private\nbody",
                "timestamp":"2026-01-01T00:00:00Z", "edited_timestamp":null,
                "reference_id":null, "type":0, "flags":0, "attachments":[],
                "reactions":[{"emoji":"🙂", "count":1}]
            },
            {"guild_id":"111", "channel_id":"222", "message_id":"10", "deleted":true}
        ]})
    }

    #[test]
    fn private_key_round_trip_and_verified_batch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let public = invoke(&path, "init", b"").unwrap();
        assert_eq!(
            path.metadata().unwrap().permissions().mode() & 0o7777,
            0o600
        );
        assert_eq!(path.metadata().unwrap().len(), 32);
        assert!(invoke(&path, "init", b"").is_err());
        assert_eq!(invoke(&path, "public", b"").unwrap(), public);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        let request = request();
        let input = format!("{request}\n{request}\n");
        let output = invoke(&path, "sign", input.as_bytes()).unwrap();
        let reply: Value = serde_json::from_str(output.lines().next().unwrap()).unwrap();
        let bytes = hex::decode(reply["signed"].as_str().unwrap()).unwrap();
        let page = discord::verify(GENESIS, &bytes).unwrap();
        assert_eq!(public, format!("{}\n", hex::encode(page.signer)));
        assert_eq!(json!(page.rows), request["rows"]);
        assert!(discord::verify([0; 32], &bytes).is_err());
        let line = format!("{}\n", json!({"signed":hex::encode(bytes)}));
        assert_eq!(output, line.repeat(2));
    }

    #[test]
    fn sign_accepts_only_a_standalone_title() {
        let key = SigningKey::from_bytes(&[42; 32]);
        let row = json!({
            "guild_id":"111", "channel_id":"222", "observed_ms":42, "channel_name":"café"
        });
        let batch = |rows: Value| json!({"genesis":hex::encode(GENESIS), "rows":rows}).to_string();
        let valid = batch(json!([row]));
        let message = &request()["rows"][0];
        let bad = [
            batch(json!([row, row])),
            batch(json!([row, message])),
            batch(json!([message, row])),
            valid.replace(":42", ":42.0"),
            valid.replace(":42", r#":1,"observed_ms":42"#),
            valid.replace(":42", r#":42,"message_id":null"#),
            valid.replace(":42", r##":42,"chat":"#other""##),
        ];
        let input = format!("{}\n{valid}\n", bad.join("\n"));
        let mut output = Vec::new();
        serve(&key, input.as_bytes(), &mut output).unwrap();
        let reply = output
            .strip_prefix(b"{\"error\":\"invalid\"}\n".repeat(bad.len()).as_slice())
            .unwrap();
        let reply: Value = serde_json::from_slice(reply).unwrap();
        let bytes = hex::decode(reply["signed"].as_str().unwrap()).unwrap();
        let page = discord::verify(GENESIS, &bytes).unwrap();
        assert_eq!((page.guild, page.channel), (111, 222));
        assert!(page.rows.is_empty());
        assert_eq!(
            page.title,
            Some(discord::Title {
                observed_ms: 42,
                name: "café".into(),
            })
        );
    }

    #[test]
    fn rejects_unsafe_or_malformed_keys_without_disclosing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private-name");
        let reject = |p: &Path| {
            for command in ["public", "sign"] {
                assert_eq!(
                    invoke(p, command, b"private body\n"),
                    Err("key file unavailable")
                );
            }
        };
        reject(&path);
        reject(dir.path());
        invoke(&path, "init", b"").unwrap();
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        reject(&link);
        assert!(invoke(&link, "init", b"").is_err());
        fs::remove_file(&link).unwrap();
        fs::hard_link(&path, &link).unwrap();
        reject(&path);
        fs::remove_file(&link).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        reject(&path);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        for len in [31, 33] {
            fs::write(&path, vec![42; len]).unwrap();
            reject(&path);
        }
    }

    #[test]
    fn malformed_batches_have_only_fixed_errors() {
        let request = request();
        let text = request.to_string();
        let mut reversed = request.clone();
        reversed["rows"].as_array_mut().unwrap().reverse();
        let mut mixed = request.clone();
        mixed["rows"][1]["channel_id"] = "444".into();
        let bad = [
            String::new(),
            format!("{text} private body"),
            format!("[{},{}]", request["genesis"], request["rows"]),
            text.replace("ab", "AB"),
            text.replace(&hex::encode(GENESIS), "ab"),
            text.replacen('{', r#"{"secret":null,"#, 1),
            text.replacen('{', r#"{"rows":[],"#, 1),
            text.replace(r#""deleted":false"#, r#""deleted":true,"deleted":false"#),
            text.replace(r#""count":1"#, r#""cou\u006et":0,"count":1"#),
            text.replace(r#""count":1"#, r#""count":1,"secret":"private token""#),
            reversed.to_string(),
            mixed.to_string(),
        ];
        let mut input = bad.join("\n").into_bytes();
        input.extend_from_slice(b"\n\xff\n");
        let mut output = Vec::new();
        serve(&SigningKey::from_bytes(&[42; 32]), &input[..], &mut output).unwrap();
        assert_eq!(output, b"{\"error\":\"invalid\"}\n".repeat(bad.len() + 1));
    }

    #[test]
    fn oversized_lines_and_pages_are_not_split_and_next_line_survives() {
        let mut page = request();
        page["rows"][0]["content"] = "x".repeat(discord::MAX_BYTES).into();
        let mut input = format!("{page}\n").into_bytes();
        input.extend(std::iter::repeat_n(b' ', MAX_LINE + 1));
        let valid = request().to_string();
        writeln!(input, "{valid}").unwrap();
        input.extend(std::iter::repeat_n(b' ', MAX_LINE - valid.len()));
        writeln!(input, "{valid}").unwrap();
        let mut output = Vec::new();
        serve(&SigningKey::from_bytes(&[42; 32]), &input[..], &mut output).unwrap();
        let rest = output
            .strip_prefix(b"{\"error\":\"limit\"}\n{\"error\":\"limit\"}\n")
            .unwrap();
        let reply: Value = serde_json::from_slice(rest).unwrap();
        assert!(reply["signed"].is_string());
    }
}
