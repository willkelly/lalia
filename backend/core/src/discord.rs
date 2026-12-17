//! One importer's claim about one Discord channel, destined for #general.
//! Authentication establishes who made the claim, not permission to import.

use crate::{
    GENERAL_CHAT,
    history::Id,
    signed::{self, SigningKey, Value, Value::*},
};
use serde_json::{Value as Json, json};
pub use signed::Error;
use signed::Error::{InvalidRecord as Invalid, Limit};

const KIND: &str = "discordPage";
const CHANNEL_KIND: &str = "discordChannel";
pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_ROWS: usize = 64;

/// Later observations win, with the exact name breaking ties.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Title {
    pub observed_ms: u64,
    pub name: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub signer: Id,
    pub guild: u64,
    pub channel: u64,
    pub rows: Vec<Json>,
    pub title: Option<Title>,
}

fn id(value: &Json) -> Result<u64, Error> {
    let s = value.as_str().ok_or(Invalid)?;
    if s.len() > 20 || s.starts_with(['0', '+']) {
        return Err(Invalid);
    }
    s.parse().map_err(|_| Invalid)
}

// Discord sends ISO timestamps with a zone. Preserve the original precision
// and offset, including on edits.
fn timestamp(s: &str) -> Result<(), Error> {
    fn number(s: &str, width: usize) -> Result<u32, Error> {
        if s.len() != width || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Invalid);
        }
        s.parse().map_err(|_| Invalid)
    }
    fn clock(s: &str) -> Result<(), Error> {
        let (hour, minute) = s.split_once(':').ok_or(Invalid)?;
        if number(hour, 2)? >= 24 || number(minute, 2)? >= 60 {
            return Err(Invalid);
        }
        Ok(())
    }
    if s.len() > 35 {
        return Err(Invalid);
    }
    let (date, time) = s.split_once('T').ok_or(Invalid)?;
    let (year, rest) = date.split_once('-').ok_or(Invalid)?;
    let (month, day) = rest.split_once('-').ok_or(Invalid)?;
    let year = number(year, 4)?;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match number(month, 2)? {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u32::from(leap),
        _ => return Err(Invalid),
    };
    if year == 0 || !(1..=days).contains(&number(day, 2)?) {
        return Err(Invalid);
    }
    let time = if let Some(utc) = time.strip_suffix('Z') {
        utc
    } else {
        let (local, offset) = time.split_once(['+', '-']).ok_or(Invalid)?;
        clock(offset)?;
        local
    };
    let (hm, seconds) = time.rsplit_once(':').ok_or(Invalid)?;
    clock(hm)?;
    let seconds = if let Some((whole, fraction)) = seconds.split_once('.') {
        if !(1..=9).contains(&fraction.len()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Invalid);
        }
        whole
    } else {
        seconds
    };
    if number(seconds, 2)? >= 60 {
        return Err(Invalid);
    }
    Ok(())
}

// Fixed positional tuples. Null in the last four columns means absent;
// nullable fields in the spool (including reference_id) must be present.
const BODY: &[&str] = &[
    "content",
    "timestamp",
    "edited_timestamp",
    "reference_id",
    "type",
    "flags",
    "attachments",
    "pinned",
    "message_count",
    "member_count",
    "reactions",
];
const ATTACHMENT: &[&str] = &["id", "filename", "size", "content_type"];
const REACTION: &[&str] = &["emoji", "count"];

fn optional(name: &str) -> bool {
    matches!(
        name,
        "pinned" | "message_count" | "member_count" | "reactions"
    )
}

fn list_columns(name: &str, len: usize) -> Result<&'static [&'static str], Error> {
    match name {
        "attachments" if len <= 10 => Ok(ATTACHMENT),
        "reactions" if len <= 64 => Ok(REACTION),
        "attachments" | "reactions" => Err(Limit),
        _ => Err(Invalid),
    }
}

fn pack(obj: &Json, columns: &[&str], mut count: usize) -> Result<Vec<Value>, Error> {
    let mut tuple = Vec::with_capacity(columns.len());
    for &name in columns {
        let Some(v) = obj.get(name) else {
            if !optional(name) {
                return Err(Invalid);
            }
            tuple.push(Null);
            continue;
        };
        count += 1;
        tuple.push(match (name, v) {
            ("edited_timestamp" | "reference_id" | "content_type", Json::Null) => Null,
            ("id" | "reference_id", _) => Unsigned(id(v)?),
            ("pinned", Json::Bool(b)) => Bool(*b),
            ("type" | "flags" | "message_count" | "member_count" | "size" | "count", _) => {
                Unsigned(v.as_u64().ok_or(Invalid)?)
            }
            (_, Json::Array(items)) => {
                let fields = list_columns(name, items.len())?;
                Array(
                    items
                        .iter()
                        .map(|item| pack(item, fields, 0).map(Array))
                        .collect::<Result<_, _>>()?,
                )
            }
            ("content", Json::String(s)) => Text(s.clone()),
            ("timestamp" | "edited_timestamp", Json::String(s)) => {
                timestamp(s)?;
                Text(s.clone())
            }
            ("filename", Json::String(s))
                if crate::publication_label(s, 1024) && !s.contains(['/', '\\']) =>
            {
                Text(s.clone())
            }
            ("content_type", Json::String(s))
                if crate::publication_label(s, 256) && !s.contains("://") =>
            {
                Text(s.clone())
            }
            ("emoji", Json::String(s)) if s.len() <= 256 && !s.contains(char::is_control) => {
                Text(s.clone())
            }
            _ => return Err(Invalid),
        });
    }
    if obj.as_object().ok_or(Invalid)?.len() != count {
        return Err(Invalid);
    }
    Ok(tuple)
}

fn claim(genesis: Id, rows: &[Json]) -> Result<Vec<Value>, Error> {
    if !(1..=MAX_ROWS).contains(&rows.len()) {
        return Err(Limit);
    }
    let guild = id(&rows[0]["guild_id"])?;
    let channel = id(&rows[0]["channel_id"])?;
    let mut authors = Vec::new();
    let mut entries = Vec::new();
    let mut previous = 0;
    let mut remaining = MAX_BYTES;
    for row in rows {
        let message = id(&row["message_id"])?;
        if message <= previous
            || id(&row["guild_id"])? != guild
            || id(&row["channel_id"])? != channel
        {
            return Err(Invalid);
        }
        previous = message;
        if row["deleted"].as_bool().ok_or(Invalid)? {
            if row.as_object().ok_or(Invalid)?.len() != 4 {
                return Err(Invalid);
            }
            entries.push(Array(vec![Unsigned(message)]));
            continue;
        }
        let name = row["author_name"].as_str().ok_or(Invalid)?;
        if !crate::publication_label(name, 256) {
            return Err(Invalid);
        }
        // First use of each pair, since a display name can change.
        let author = Array(vec![Unsigned(id(&row["author_id"])?), Text(name.into())]);
        let index = authors
            .iter()
            .position(|a| a == &author)
            .unwrap_or_else(|| {
                authors.push(author);
                authors.len() - 1
            });
        let content = row["content"].as_str().ok_or(Invalid)?;
        remaining = remaining.checked_sub(content.len()).ok_or(Limit)?;
        let mut entry = vec![Unsigned(message), Unsigned(index as u64)];
        entry.extend(pack(row, BODY, 6)?);
        entries.push(Array(entry));
    }
    Ok(vec![
        Bytes(genesis.to_vec()),
        Text(GENERAL_CHAT.into()),
        Text("discord".into()),
        Unsigned(guild),
        Unsigned(channel),
        Array(authors),
        Array(entries),
        Array(vec![]),
        Map(vec![]),
    ])
}

/// Supply normalized spool rows in strictly increasing numeric message ID order.
pub fn sign(key: &SigningKey, genesis: Id, rows: &[Json]) -> Result<Vec<u8>, Error> {
    let bytes = signed::sign(KIND, &claim(genesis, rows)?, &[key])?;
    if bytes.len() > MAX_BYTES {
        return Err(Limit);
    }
    Ok(bytes)
}

// Reject links with an authority, a www prefix, or a scheme without
// slashes (e.g. mailto:). A colon followed by a space is plain punctuation.
fn contains_url(name: &str) -> bool {
    name.contains("//")
        || name.to_ascii_lowercase().contains("www.")
        || name.match_indices(':').any(|(i, _)| {
            let scheme = name[..i]
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '-' | '.'))
                .next()
                .unwrap_or_default();
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && name[i + 1..].starts_with(|c: char| !c.is_whitespace())
        })
}

fn title_claim(
    genesis: Id,
    guild: u64,
    channel: u64,
    observed_ms: u64,
    name: &str,
) -> Result<Vec<Value>, Error> {
    if guild == 0
        || channel == 0
        || observed_ms == 0
        || !crate::publication_label(name, 400)
        || name.chars().count() > 100
        || contains_url(name)
    {
        return Err(Invalid);
    }
    Ok(vec![
        Bytes(genesis.to_vec()),
        Text(GENERAL_CHAT.into()),
        Text("discord".into()),
        Unsigned(guild),
        Unsigned(channel),
        Unsigned(observed_ms),
        Text(name.into()),
        Array(vec![]),
        Map(vec![]),
    ])
}

/// Sign a single channel observation, independent of message history.
pub fn sign_title(key: &SigningKey, genesis: Id, row: &Json) -> Result<Vec<u8>, Error> {
    if row.as_object().ok_or(Invalid)?.len() != 4 {
        return Err(Invalid);
    }
    let fields = title_claim(
        genesis,
        id(&row["guild_id"])?,
        id(&row["channel_id"])?,
        row["observed_ms"].as_u64().ok_or(Invalid)?,
        row["channel_name"].as_str().ok_or(Invalid)?,
    )?;
    signed::sign(CHANNEL_KIND, &fields, &[key])
}

fn unpack(obj: &mut Json, columns: &[&str], tuple: &[Value]) -> Result<(), Error> {
    if columns.len() != tuple.len() {
        return Err(Invalid);
    }
    for (&name, value) in columns.iter().zip(tuple) {
        obj[name] = match value {
            Null if optional(name) => continue,
            Null => Json::Null,
            Unsigned(n) if matches!(name, "id" | "reference_id") => Json::String(n.to_string()),
            Unsigned(n) => (*n).into(),
            Bool(b) => (*b).into(),
            Text(s) => Json::String(s.clone()),
            Array(items) => {
                let fields = list_columns(name, items.len())?;
                let mut list = Vec::new();
                for item in items {
                    let Array(values) = item else {
                        return Err(Invalid);
                    };
                    let mut object = json!({});
                    unpack(&mut object, fields, values)?;
                    list.push(object);
                }
                Json::Array(list)
            }
            _ => return Err(Invalid),
        };
    }
    Ok(())
}

/// Authenticate the claim. The caller must separately authorize `signer`
/// for this network, destination and source before applying rows or a title.
pub fn verify(genesis: Id, bytes: &[u8]) -> Result<Page, Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Limit);
    }
    let Array(envelope) = signed::decode(bytes)? else {
        return Err(Invalid);
    };
    let [_, Array(keys), _, _, _] = envelope.as_slice() else {
        return Err(Invalid);
    };
    let [Bytes(key)] = keys.as_slice() else {
        return Err(Invalid);
    };
    let signer = key.as_slice().try_into().map_err(|_| Invalid)?;
    let record = signed::verify(bytes, &[signer], &[])?;
    let fields = record.fields().ok_or(Invalid)?;
    let [
        _,
        _,
        _,
        Unsigned(guild),
        Unsigned(channel),
        first,
        second,
        _,
        _,
    ] = fields
    else {
        return Err(Invalid);
    };
    let (authors, entries) = match (record.kind(), first, second) {
        (CHANNEL_KIND, Unsigned(observed_ms), Text(name)) => {
            if title_claim(genesis, *guild, *channel, *observed_ms, name)? != fields {
                return Err(Invalid);
            }
            return Ok(Page {
                signer,
                guild: *guild,
                channel: *channel,
                rows: vec![],
                title: Some(Title {
                    observed_ms: *observed_ms,
                    name: name.clone(),
                }),
            });
        }
        (KIND, Array(authors), Array(entries)) => (authors, entries),
        _ => return Err(Invalid),
    };
    if entries.len() > MAX_ROWS || authors.len() > entries.len() {
        return Err(Invalid);
    }
    let mut rows = Vec::new();
    for entry in entries {
        let Array(values) = entry else {
            return Err(Invalid);
        };
        let [Unsigned(message), rest @ ..] = values.as_slice() else {
            return Err(Invalid);
        };
        let mut row = json!({
            "guild_id": guild.to_string(), "channel_id": channel.to_string(),
            "message_id": message.to_string(), "deleted": rest.is_empty(),
        });
        if !rest.is_empty() {
            let [Unsigned(index), body @ ..] = rest else {
                return Err(Invalid);
            };
            let index = usize::try_from(*index).map_err(|_| Invalid)?;
            let Some(Array(pair)) = authors.get(index) else {
                return Err(Invalid);
            };
            let [Unsigned(author), Text(name)] = pair.as_slice() else {
                return Err(Invalid);
            };
            if name.len() > 256 {
                return Err(Limit);
            }
            row["author_id"] = author.to_string().into();
            row["author_name"] = name.clone().into();
            unpack(&mut row, BODY, body)?;
        }
        rows.push(row);
    }
    // Reuse all spool validation and require the unique dictionary, destination,
    // source, network and empty extension slots, even for a valid signature.
    if claim(genesis, &rows)? != fields {
        return Err(Invalid);
    }
    Ok(Page {
        signer,
        guild: *guild,
        channel: *channel,
        rows,
        title: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORK: Id = [3; 32];

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[1; 32])
    }

    fn message(id: u64) -> Json {
        json!({
            "guild_id": "1", "channel_id": "2", "message_id": id.to_string(),
            "author_id": "4", "author_name": "Ada", "content": "é\ne\u{301} 🙂\t",
            "timestamp": "2026-01-01T00:00:00Z", "edited_timestamp": null,
            "reference_id": null, "type": 0, "flags": 0, "attachments": [], "deleted": false,
        })
    }

    fn deleted() -> Json {
        json!({"guild_id": "1", "channel_id": "2", "message_id": "12", "deleted": true})
    }

    fn title() -> Json {
        json!({"guild_id": "1", "channel_id": "2", "observed_ms": 42, "channel_name": "lobby"})
    }

    #[test]
    fn standalone_title_binds_network_source_and_observation() {
        let mut bytes = sign_title(&key(), NETWORK, &title()).unwrap();
        let fields = [
            Bytes(NETWORK.to_vec()),
            Text("#general".into()),
            Text("discord".into()),
            Unsigned(1),
            Unsigned(2),
            Unsigned(42),
            Text("lobby".into()),
            Array(vec![]),
            Map(vec![]),
        ];
        assert_eq!(
            bytes,
            signed::sign("discordChannel", &fields, &[&key()]).unwrap()
        );
        assert_eq!(
            verify(NETWORK, &bytes).unwrap(),
            Page {
                signer: key().verifying_key().to_bytes(),
                guild: 1,
                channel: 2,
                rows: vec![],
                title: Some(Title {
                    observed_ms: 42,
                    name: "lobby".into(),
                }),
            }
        );
        assert_eq!(verify([4; 32], &bytes), Err(Invalid));
        let i = bytes.windows(5).position(|b| b == b"lobby").unwrap();
        bytes[i] = b'b';
        assert_eq!(verify(NETWORK, &bytes), Err(Error::InvalidSignature));
    }

    #[test]
    fn title_accepts_full_width_ids_time_and_unicode() {
        let name = "🙂".repeat(100);
        let row = json!({
            "guild_id": u64::MAX.to_string(), "channel_id": u64::MAX.to_string(),
            "observed_ms": u64::MAX, "channel_name": name,
        });
        let bytes = sign_title(&key(), NETWORK, &row).unwrap();
        let page = verify(NETWORK, &bytes).unwrap();
        assert_eq!((page.guild, page.channel), (u64::MAX, u64::MAX));
        assert_eq!(
            page.title,
            Some(Title {
                observed_ms: u64::MAX,
                name,
            })
        );
    }

    #[test]
    fn rejects_invalid_title_rows_and_mixed_records() {
        for (field, value) in [
            ("guild_id", json!(1)),
            ("channel_id", json!("02")),
            ("channel_id", json!("18446744073709551616")),
            ("guild_id", json!("0")),
            ("observed_ms", json!("42")),
            ("observed_ms", json!(0)),
            ("observed_ms", json!(-1)),
            ("observed_ms", json!(1.5)),
            ("channel_name", Json::Null),
            ("channel_name", json!("")),
            ("channel_name", json!(" \u{3000}")),
            ("channel_name", json!("a\nb")),
            ("channel_name", json!("a\u{202e}b")),
            ("channel_name", json!("a\u{2067}b")),
            ("channel_name", json!("x".repeat(101))),
            ("channel_name", json!("🙂".repeat(101))),
            ("channel_name", json!("go https://example.invalid")),
            ("channel_name", json!("//example.invalid")),
            ("channel_name", json!("WWW.example.invalid")),
            ("channel_name", json!("<mailto:a@example.invalid>")),
            ("message_id", json!("9")),
            ("destination", json!("#other")),
        ] {
            let mut row = title();
            row[field] = value;
            assert_eq!(sign_title(&key(), NETWORK, &row), Err(Invalid), "{row}");
        }
        assert_eq!(sign(&key(), NETWORK, &[title()]), Err(Invalid));
        assert_eq!(sign_title(&key(), NETWORK, &deleted()), Err(Invalid));
        let mut mixed = message(9);
        mixed["channel_name"] = "lobby".into();
        assert_eq!(sign(&key(), NETWORK, &[mixed]), Err(Invalid));
    }

    #[test]
    fn valid_signature_cannot_override_title_schema() {
        let fields = title_claim(NETWORK, 1, 2, 42, "lobby").unwrap();
        let reject = |kind, values: &[Value]| {
            let bytes = signed::sign(kind, values, &[&key()]).unwrap();
            assert_eq!(verify(NETWORK, &bytes), Err(Invalid));
        };
        reject(KIND, &fields);
        reject(CHANNEL_KIND, &claim(NETWORK, &[deleted()]).unwrap());
        for (index, value) in [
            (1, Text("#other".into())),
            (2, Text("other".into())),
            (3, Unsigned(0)),
            (4, Unsigned(0)),
            (5, Unsigned(0)),
            (6, Text("bad\u{202e}".into())),
            (6, Text("https://example.invalid".into())),
            (8, Map(vec![("rows".into(), Array(vec![]))])),
        ] {
            let mut bad = fields.clone();
            bad[index] = value;
            reject(CHANNEL_KIND, &bad);
        }
    }

    #[test]
    fn edited_multi_author_page_and_tombstone() {
        let mut edit = message(10);
        edit["author_id"] = u64::MAX.to_string().into();
        edit["author_name"] = "李".into();
        edit["content"] = "".into();
        edit["edited_timestamp"] = "2026-01-01T01:00:00.001234+01:00".into();
        edit["reference_id"] = "9".into();
        edit["attachments"] = json!([
            {"id": "5", "filename": "note.txt", "size": 12, "content_type": "text/plain"},
            {"id": "6", "filename": "a", "size": 8, "content_type": null},
        ]);
        edit["reactions"] = json!([{"emoji": "👍", "count": 2}, {"emoji": "name:7", "count": 1}]);
        edit["pinned"] = false.into();
        edit["member_count"] = 1.into();
        edit["message_count"] = 0.into();
        let rows = vec![message(9), edit, message(11), deleted()];
        let bytes = sign(&key(), NETWORK, &rows).unwrap();
        let page = verify(NETWORK, &bytes).unwrap();
        assert_eq!(page.signer, key().verifying_key().to_bytes());
        assert_eq!((page.guild, page.channel), (1, 2));
        assert_eq!(page.rows, rows);
        assert_eq!(page.title, None);
        assert_eq!(sign(&key(), NETWORK, &page.rows).unwrap(), bytes);
    }

    #[test]
    fn binds_network_signer_and_body() {
        let bytes = sign(&key(), NETWORK, &[message(9)]).unwrap();
        assert!(verify([4; 32], &bytes).is_err());
        let Array(mut envelope) = signed::decode(&bytes).unwrap() else {
            unreachable!()
        };
        let other = SigningKey::from_bytes(&[2; 32]);
        envelope[1] = Array(vec![Bytes(other.verifying_key().to_bytes().to_vec())]);
        assert_eq!(
            verify(NETWORK, &signed::encode(&Array(envelope)).unwrap()),
            Err(Error::InvalidSignature)
        );
        let mut tampered = bytes;
        let i = tampered.windows(3).position(|b| b == b"Ada").unwrap();
        tampered[i] = b'E';
        assert_eq!(verify(NETWORK, &tampered), Err(Error::InvalidSignature));
    }

    #[test]
    fn rejects_signed_noncanonical_claims() {
        let fields = claim(NETWORK, &[message(9), message(10)]).unwrap();
        let reject = |index, value| {
            let mut bad = fields.clone();
            bad[index] = value;
            let bytes = signed::sign(KIND, &bad, &[&key()]).unwrap();
            assert!(verify(NETWORK, &bytes).is_err());
        };
        reject(1, Text("#other".into()));
        reject(2, Text("other".into()));
        let Array(authors) = &fields[5] else {
            unreachable!()
        };
        reject(5, Array(vec![authors[0].clone(); 2]));
        let Array(entries) = &fields[6] else {
            unreachable!()
        };
        reject(6, Array(vec![entries[0].clone(); 2]));
        reject(6, Array(vec![entries[1].clone(), entries[0].clone()]));
    }

    #[test]
    fn rejects_malformed_or_mixed_spool_rows() {
        for (field, value) in [
            ("guild_id", json!("2")),
            ("channel_id", json!("1")),
            ("message_id", json!("09")),
            ("author_id", json!(4)),
            ("reference_id", json!("18446744073709551616")),
            ("author_id", json!("0")),
            ("deleted", json!(true)),
            ("timestamp", json!("2026-02-29T00:00:00Z")),
            ("edited_timestamp", json!("2026-01-01T00:00:00")),
            ("flags", json!(-1)),
            ("pinned", Json::Null),
            ("reactions", json!([{"emoji": "a", "count": false}])),
            (
                "attachments",
                json!([{"id": "5", "filename": "a", "size": 1,
                                    "content_type": null, "url": "https://example.invalid"}]),
            ),
            ("unexpected", Json::Null),
        ] {
            let mut bad = message(10);
            bad[field] = value;
            assert!(
                sign(&key(), NETWORK, &[message(9), bad]).is_err(),
                "{field}"
            );
        }
        let mut missing = message(9);
        missing.as_object_mut().unwrap().remove("reference_id");
        assert!(sign(&key(), NETWORK, &[missing]).is_err());
        assert!(sign(&key(), NETWORK, &[deleted(), deleted()]).is_err());
        assert!(sign(&key(), NETWORK, &[deleted(), message(9)]).is_err());
    }

    #[test]
    fn limits_include_the_signature_and_metadata() {
        let mut rows: Vec<_> = (1..=64).map(message).collect();
        let bytes = sign(&key(), NETWORK, &rows).unwrap();
        assert_eq!(verify(NETWORK, &bytes).unwrap().rows, rows);
        rows.push(message(65));
        assert_eq!(sign(&key(), NETWORK, &rows), Err(Limit));
        assert!(sign(&key(), NETWORK, &[]).is_err());
        let mut large = message(1);
        large["reactions"] = Json::Array(vec![json!({"emoji":"x", "count":1}); 65]);
        assert_eq!(sign(&key(), NETWORK, &[large]), Err(Limit));
        let mut rows = [message(1)];
        rows[0]["content"] = "x".repeat(MAX_BYTES - 100).into();
        assert_eq!(sign(&key(), NETWORK, &rows), Err(Limit));
        let oversized = signed::sign(KIND, &claim(NETWORK, &rows).unwrap(), &[&key()]).unwrap();
        assert_eq!(verify(NETWORK, &oversized), Err(Limit));
        let excess = oversized.len() - MAX_BYTES;
        rows[0]["content"] = "x".repeat(MAX_BYTES - 100 - excess).into();
        let full = sign(&key(), NETWORK, &rows).unwrap();
        assert_eq!(full.len(), MAX_BYTES);
        assert_eq!(verify(NETWORK, &full).unwrap().rows, rows);
    }
}
