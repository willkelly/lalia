//! One display row per source and snowflake. A bridge attests to an external
//! origin; neither it nor the named Discord user is a Lalia author.

use crate::network_archive::packed;
use chrono::{DateTime, Utc};
use lalia_core::{discord, roster::Roster};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    io,
    num::NonZeroU64,
    ops::{
        Bound::{Excluded, Unbounded},
        RangeBounds,
    },
};
use zeroize::{Zeroize, Zeroizing};

mod origin;
#[cfg(target_os = "linux")]
pub(crate) mod projection;

const MAX_PAGE: usize = 100;
pub const MAX_SCOPE: usize = 40 * 1024;

/// The Linux release stamp rejects this dispatch marker in shipped binaries.
#[cfg(feature = "storage-trial")]
pub const STORAGE_TRIAL: &str = "LALIA_STORAGE_TRIAL";

/// Exclusive pagination key: (message ID, guild ID, channel ID).
pub type Cursor = (u64, u64, u64);

/// A Discord source, independent of display names and the attesting bridge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ChannelId {
    pub guild: u64,
    pub channel: u64,
}

impl ChannelId {
    fn cursor(self, id: u64) -> Cursor {
        (id, self.guild, self.channel)
    }
}

/// Rebuild from signed pages when the roster's import authority changes.
#[derive(Default)]
pub struct Mirror {
    messages: BTreeMap<Cursor, Message>,
    // Index only snowflakes. Edits and tombstones keep their original keys.
    by_channel: BTreeMap<ChannelId, Channel>,
}

#[derive(Default)]
struct Channel {
    messages: BTreeSet<u64>,
    title: Option<discord::Title>,
}

#[derive(Clone, PartialEq)]
struct Message<B = Body> {
    origin: Origin,
    body: Option<B>, // None is an absorbing deletion.
    identity_disputed: bool,
    text_disputed: bool,
}

// Field order breaks ties, independently of signer, page grouping and arrival.
// Any known author beats an unattributed tombstone. Compare edit instants at
// full precision; only the displayed creation time is in milliseconds.
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct Origin {
    edit: Option<DateTime<Utc>>,
    author_id: Option<NonZeroU64>,
    ts: i64,
    author_name: Option<Box<str>>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Ord, PartialOrd)]
struct Body {
    content: Box<str>,
    attachments: Box<[Attachment]>,
}

#[derive(Clone, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
struct Attachment {
    id: Box<str>,
    filename: Box<str>,
    #[serde(serialize_with = "size_in_view")]
    size: u64,
    content_type: Option<Box<str>>,
}

// In particular, eager replay holds the winning bodies until the last
// observation. Scrub both displaced and retained strings on every exit.
impl Drop for Body {
    fn drop(&mut self) {
        self.content.zeroize();
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        self.id.zeroize();
        self.filename.zeroize();
        if let Some(kind) = &mut self.content_type {
            kind.zeroize();
        }
    }
}

// Keep the signed metadata and tie-break numeric even beyond JS precision.
fn size_in_view<S: serde::Serializer>(size: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    if *size >= 1 << 53 {
        serializer.collect_str(size)
    } else {
        serializer.serialize_u64(*size)
    }
}

// Core checks label length and controls. Don't present markup or links as
// names, filenames or media types. Message content itself is plain text.
fn label(s: &str) -> bool {
    !s.contains(['<', '>', ':', '\\'])
        && !s.contains("//")
        && !s.to_ascii_lowercase().contains("www.")
}

fn string(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .ok_or_else(|| io::Error::other("invalid Discord field"))
}

fn timestamp(value: &Value) -> io::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(string(value)?)
        .map(|time| time.to_utc())
        .map_err(|_| io::Error::other("invalid Discord timestamp"))
}

impl Message {
    fn project(row: Value) -> io::Result<(u64, Self)> {
        let id: u64 = string(&row["message_id"])?
            .parse()
            .map_err(io::Error::other)?;
        // A bare delete has no timestamp. The high 42 bits of a snowflake
        // count milliseconds since Discord's epoch (2015-01-01 UTC).
        let mut origin = Origin {
            edit: None,
            author_id: None,
            ts: 1_420_070_400_000 + i64::try_from(id >> 22).map_err(io::Error::other)?,
            author_name: None,
        };
        let body = if row["deleted"] == true {
            None
        } else {
            origin.author_id = Some(
                string(&row["author_id"])?
                    .parse()
                    .map_err(io::Error::other)?,
            );
            let name = string(&row["author_name"])?;
            origin.author_name = label(name).then(|| name.into());
            origin.ts = timestamp(&row["timestamp"])?.timestamp_millis();
            if !row["edited_timestamp"].is_null() {
                origin.edit = Some(timestamp(&row["edited_timestamp"])?);
            }
            let mut body: Body = serde_json::from_value(row)?;
            for file in &mut body.attachments {
                if !label(&file.filename) {
                    file.filename.zeroize();
                    file.filename = "attachment".into();
                }
                if let Some(kind) = &mut file.content_type
                    && !label(kind)
                {
                    kind.zeroize();
                    file.content_type = None;
                }
            }
            Some(body)
        };
        Ok((
            id,
            Self {
                origin,
                body,
                identity_disputed: false,
                text_disputed: false,
            },
        ))
    }

    fn observe(&mut self, next: Self) -> io::Result<bool> {
        self.merge(next, |old, new| Ok(old.compare(new)))
    }
}

impl<B: std::borrow::Borrow<Body>> Message<B> {
    fn view(&self, (id, guild, channel): Cursor, collision: bool) -> Value {
        let origin = &self.origin;
        let (text, attachments) = match &self.body {
            Some(body) => {
                let body = body.borrow();
                (body.content.as_ref(), body.attachments.as_ref())
            }
            None => ("deleted on Discord", &[][..]),
        };
        json!({
            "origin": {
                "source": "discord", "guild": guild.to_string(),
                "channel": channel.to_string(),
                "author_id": origin.author_id.map(|id| id.to_string()),
                "author_name": origin.author_name.as_deref().unwrap_or("unknown"),
            },
            "message_id": id.to_string(), "ts": origin.ts, "text": text,
            "edited": self.body.is_some() && origin.edit.is_some(),
            "deleted": self.body.is_none(), "attachments": attachments,
            "disputed": collision || self.identity_disputed || self.text_disputed,
        })
    }
}

impl Body {
    fn compare(&self, next: &Self) -> (bool, Ordering) {
        (self.content != next.content, next.cmp(self))
    }
}

impl<B> Message<B> {
    // A cold locator is not a tie-breaker. Resolve exact bodies only when
    // both observations are live and have the same edit instant.
    fn merge(
        &mut self,
        next: Self,
        compare: impl FnOnce(&B, &B) -> io::Result<(bool, Ordering)>,
    ) -> io::Result<bool> {
        let (a, b) = (&self.origin, &next.origin);
        let conflict = matches!((a.author_id, b.author_id), (Some(x), Some(y)) if x != y);
        let winner = if let (Some(old), Some(new)) = (&self.body, &next.body) {
            match b.edit.cmp(&a.edit) {
                Ordering::Less => false,
                Ordering::Equal => {
                    let (disputed, order) = compare(old, new)?;
                    self.text_disputed |= disputed;
                    b.cmp(a).then(order).is_gt()
                }
                Ordering::Greater => {
                    self.text_disputed = false;
                    true
                }
            }
        } else {
            self.body = None;
            self.text_disputed = false;
            b > a
        };
        self.identity_disputed |= conflict;
        if winner {
            self.origin = next.origin;
            if self.body.is_some() {
                self.body = next.body;
            }
        }
        Ok(winner)
    }
}

pub(crate) struct VerifiedPage {
    pub(crate) channel: ChannelId,
    pub(crate) title: Option<discord::Title>,
    rows: Vec<(u64, Message)>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Discord carrier")
}

// The original charge cannot depend on present-day bridge authority.
// A signed claim supplies a count, never permission to reveal a row.
struct Claim {
    bytes: Zeroizing<Vec<u8>>,
    scope: std::ops::Range<usize>,
    page: discord::Page,
}

impl Claim {
    fn units(&self) -> usize {
        self.page.rows.len().max(1)
    }

    fn verify(self, roster: &Roster) -> io::Result<VerifiedPage> {
        authorized_rows(roster, &self.bytes[self.scope], self.page)
    }
}

/// Charge the offered payload even if its event was duplicated, withdrawn
/// or never authorized to import. Grant verification is a separate gate.
pub fn units(genesis: [u8; 32], payload: &[u8]) -> io::Result<usize> {
    if payload.len() > lalia_core::history::channel::MAX_DISCORD_CARRIER {
        return Err(invalid());
    }
    Ok(claim(genesis, payload).map_or(1, |page| page.units()))
}

fn claim(genesis: [u8; 32], payload: &[u8]) -> io::Result<Claim> {
    let bytes = Zeroizing::new(packed::decode_bounded(
        payload,
        2 + MAX_SCOPE + discord::MAX_BYTES,
    )?);
    let (len, rest) = bytes.split_first_chunk::<2>().ok_or_else(invalid)?;
    let len = usize::from(u16::from_be_bytes(*len));
    let (_, page) = rest
        .split_at_checked(len)
        .filter(|_| len <= MAX_SCOPE)
        .ok_or_else(invalid)?;
    let page = discord::verify(genesis, page).map_err(|_| invalid())?;
    Ok(Claim {
        bytes,
        scope: 2..2 + len,
        page,
    })
}

/// Writer-only receipt evidence from the verified, authorized page.
pub struct PageCounts {
    pub known: usize,
    pub total: usize,
    pub title_observed_ms: Option<u64>,
}

fn verified_rows(roster: &Roster, authorization: &[u8], signed: &[u8]) -> io::Result<VerifiedPage> {
    let page = discord::verify(roster.pin().genesis, signed)
        .map_err(|_| io::Error::other("invalid Discord page"))?;
    authorized_rows(roster, authorization, page)
}

fn authorized_rows(
    roster: &Roster,
    authorization: &[u8],
    page: discord::Page,
) -> io::Result<VerifiedPage> {
    roster
        .verify_discord(authorization, page.signer, page.guild, page.channel)
        .map_err(|_| io::Error::other("unauthorized Discord page"))?;
    Ok(VerifiedPage {
        channel: ChannelId {
            guild: page.guild,
            channel: page.channel,
        },
        title: page.title,
        rows: page
            .rows
            .into_iter()
            .map(Message::project)
            .collect::<io::Result<_>>()?,
    })
}

fn latest(rows: impl DoubleEndedIterator<Item = Value>, limit: usize) -> Vec<Value> {
    let mut rows: Vec<_> = rows.rev().take(limit.min(MAX_PAGE)).collect();
    rows.reverse();
    rows
}

impl Mirror {
    /// Borrow live bodies in reverse display order for the offline benchmark.
    #[cfg(feature = "storage-trial")]
    pub fn trial_bodies(&self) -> impl Iterator<Item = (u64, &str)> {
        self.messages
            .iter()
            .rev()
            .filter_map(|(key, message)| Some((key.0, message.body.as_ref()?.content.as_ref())))
    }

    /// Verify the entire page and count previously observed rows for a
    /// single writer deciding what to append. Compare merge state, including
    /// attribution on tombstones and disputes masked by a source collision.
    pub fn page_counts(
        &self,
        roster: &Roster,
        authorization: &[u8],
        signed: &[u8],
    ) -> io::Result<PageCounts> {
        let VerifiedPage {
            channel,
            rows,
            title,
        } = verified_rows(roster, authorization, signed)?;
        // A standalone observation also needs a receipt. A stale title
        // already superseded by another collector requires no new carrier.
        if let Some(title) = title {
            let known = self
                .by_channel
                .get(&channel)
                .and_then(|source| source.title.as_ref())
                .is_some_and(|current| current >= &title);
            return Ok(PageCounts {
                known: usize::from(known),
                total: 1,
                title_observed_ms: Some(title.observed_ms),
            });
        }
        let total = rows.len();
        let mut observed = 0;
        for (id, message) in rows {
            if let Some(current) = self.messages.get(&channel.cursor(id)) {
                let mut merged = current.clone();
                merged.observe(message)?;
                if merged == *current {
                    observed += 1;
                }
            }
        }
        Ok(PageCounts {
            known: observed,
            total,
            title_observed_ms: None,
        })
    }

    pub fn insert(
        &mut self,
        roster: &Roster,
        authorization: &[u8],
        signed: &[u8],
    ) -> io::Result<()> {
        self.apply(verified_rows(roster, authorization, signed)?)
    }

    pub fn insert_packed(&mut self, roster: &Roster, payload: &[u8]) -> io::Result<usize> {
        let page = claim(roster.pin().genesis, payload)?;
        let bytes = page.bytes.len();
        self.apply(page.verify(roster)?)?;
        Ok(bytes)
    }

    fn apply(&mut self, page: VerifiedPage) -> io::Result<()> {
        self.apply_indexed(page, |_, _, _, _| {})
    }

    fn apply_indexed(
        &mut self,
        page: VerifiedPage,
        mut observe: impl FnMut(Cursor, i64, bool, bool),
    ) -> io::Result<()> {
        let VerifiedPage {
            channel,
            rows,
            title,
        } = page;
        let source = self.by_channel.entry(channel).or_default();
        if title > source.title {
            source.title = title;
        }
        for (row, (id, message)) in (0i64..).zip(rows) {
            let key = channel.cursor(id);
            let (winner, replaced) = match self.messages.entry(key) {
                Entry::Vacant(entry) => {
                    source.messages.insert(id);
                    (entry.insert(message), true)
                }
                Entry::Occupied(entry) => {
                    let current = entry.into_mut();
                    let replaced = current.observe(message)?;
                    (current, replaced)
                }
            };
            observe(key, row, winner.body.is_some(), replaced);
        }
        Ok(())
    }

    /// Up to 100 rows, oldest first, strictly before the given snowflake.
    pub fn recent(&self, before: Option<u64>, limit: usize) -> Vec<Value> {
        self.page(before.map(|id| (id, 0, 0)), limit)
    }

    fn view(&self, key: Cursor, message: &Message) -> Value {
        // Check outside the page too. A collision is a display warning,
        // never permission to merge another source's edits or deletes.
        let collision = self
            .messages
            .range((key.0, 0, 0)..=(key.0, u64::MAX, u64::MAX))
            .nth(1)
            .is_some();
        message.view(key, collision)
    }

    /// As [`Self::recent`], but resume between sources claiming the same ID.
    pub fn page(&self, before: Option<Cursor>, limit: usize) -> Vec<Value> {
        let end = before.map_or(Unbounded, Excluded);
        let rows = self
            .messages
            .range((Unbounded, end))
            .map(|(&key, message)| self.view(key, message));
        latest(rows, limit)
    }

    /// The first `limit` rows strictly after the cursor, oldest first, at most 100.
    pub fn after(&self, cursor: Cursor, limit: usize) -> Vec<Value> {
        self.messages
            .range((Excluded(cursor), Unbounded))
            .take(limit.min(MAX_PAGE))
            .map(|(&key, message)| self.view(key, message))
            .collect()
    }

    /// Verified sources, even empty ones, in numeric guild/channel order.
    pub fn channels(&self) -> impl ExactSizeIterator<Item = ChannelId> + '_ {
        self.by_channel.keys().copied()
    }

    /// Count positions, including deleted messages, without projecting bodies.
    pub fn channel_count(&self, channel: ChannelId) -> usize {
        self.by_channel
            .get(&channel)
            .map_or(0, |c| c.messages.len())
    }

    /// Current display label, never used for addressing or authorization.
    pub fn channel_title(&self, channel: ChannelId) -> Option<&str> {
        Some(&self.by_channel.get(&channel)?.title.as_ref()?.name)
    }

    fn channel_range(
        &self,
        channel: ChannelId,
        bounds: impl RangeBounds<u64>,
    ) -> impl DoubleEndedIterator<Item = Value> {
        self.by_channel
            .get(&channel)
            .map(|source| source.messages.range(bounds))
            .into_iter()
            .flatten()
            .map(move |&id| {
                let key = channel.cursor(id);
                self.view(key, &self.messages[&key])
            })
    }

    /// As [`Self::recent`], using only the selected channel's message IDs.
    pub fn channel_page(
        &self,
        channel: ChannelId,
        before: Option<u64>,
        limit: usize,
    ) -> Vec<Value> {
        let end = before.map_or(Unbounded, Excluded);
        latest(self.channel_range(channel, (Unbounded, end)), limit)
    }

    /// As [`Self::after`], with an exclusive message ID within the selected channel.
    pub fn channel_after(&self, channel: ChannelId, cursor: u64, limit: usize) -> Vec<Value> {
        self.channel_range(channel, (Excluded(cursor), Unbounded))
            .take(limit.min(MAX_PAGE))
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use lalia_core::{
        Envelope, GENERAL_CHAT,
        history::channel::General,
        roster::{Account, Device, Directory},
        signed::SigningKey,
    };

    pub(crate) fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    pub(crate) fn roster() -> Roster {
        let device = Device {
            incarnation: [2; 32],
            endpoint: &key(3),
            signing_key: &key(4),
        };
        let account = Account::certify([5; 32], &key(1), &[device]).unwrap();
        let (pin, directory) = Directory::genesis([5; 32], [6; 32], &key(1), account).unwrap();
        directory.verify(&pin, pin.genesis).unwrap()
    }

    pub(crate) fn message(id: u64) -> Value {
        json!({
            "guild_id": "7", "channel_id": "8", "message_id": id.to_string(),
            "author_id": "9007199254740993", "author_name": "Ada", "content": "first",
            "timestamp": "2026-01-01T00:00:00.123456Z", "edited_timestamp": null,
            "reference_id": null, "type": 0, "flags": 0, "attachments": [],
            "deleted": false,
        })
    }

    pub(crate) fn deleted(id: u64) -> Value {
        json!({"guild_id": "7", "channel_id": "8", "message_id": id.to_string(), "deleted": true})
    }

    pub(crate) fn edit(n: u64, text: &str, instant: &str) -> Value {
        let mut row = message(n);
        row["content"] = text.into();
        row["edited_timestamp"] = instant.into();
        row
    }

    pub(crate) fn observations(roster: &Roster) -> [Page; 9] {
        let mut other = message(9);
        other["channel_id"] = "11".into();
        let instant = "2026-01-01T01:00:00.123456789Z";
        let mut older = edit(9, "earlier", "2026-01-01T01:00:00.123456788Z");
        older["author_id"] = "42".into();
        let (grant, _) = page(roster, 10, &[message(9)]);
        let title = |name: &str| {
            let row =
                json!({"guild_id":"7", "channel_id":"8", "observed_ms":42, "channel_name":name});
            (
                grant.clone(),
                discord::sign_title(&key(10), roster.pin().genesis, &row).unwrap(),
            )
        };
        [
            page(roster, 10, &[message(9), message(10), message(12)]),
            page(roster, 11, &[edit(9, "newest", instant)]),
            page(roster, 12, &[edit(9, "tie", instant)]),
            page(roster, 11, &[older]),
            page(roster, 10, &[other]),
            page(roster, 12, &[deleted(10)]),
            title("lobby"),
            title("music"),
            page(roster, 10, &[message(9), message(10), message(12)]),
        ]
    }

    pub(crate) type Page = (Vec<u8>, Vec<u8>);

    pub(crate) fn page(roster: &Roster, seed: u8, rows: &[Value]) -> Page {
        let signer = key(seed);
        let guild = rows[0]["guild_id"].as_str().unwrap().parse().unwrap();
        let channel = rows[0]["channel_id"].as_str().unwrap().parse().unwrap();
        let grant = roster
            .authorize_discord(
                &key(1),
                signer.verifying_key().to_bytes(),
                guild,
                &[channel],
            )
            .unwrap();
        let signed = discord::sign(&signer, roster.pin().genesis, rows).unwrap();
        (grant, signed)
    }

    pub(crate) fn pack((grant, signed): Page) -> Vec<u8> {
        let mut raw = u16::try_from(grant.len()).unwrap().to_be_bytes().to_vec();
        raw.extend(grant);
        raw.extend(signed);
        packed::encode(&raw).unwrap()
    }

    pub(crate) fn carrier(
        room: &General,
        roster: &Roster,
        signer: u8,
        n: u64,
        payload: Vec<u8>,
    ) -> Vec<u8> {
        let grant = roster
            .active(&key(signer - 1).verifying_key().to_bytes())
            .unwrap();
        room.compose_discord_carrier(
            roster,
            &grant,
            &key(signer),
            &Envelope {
                id: format!("carrier-{n}"),
                chat: GENERAL_CHAT.into(),
                text: "discordMirror".into(),
                reply: None,
                ts: Some(10),
                extensions: Default::default(),
            },
            payload,
        )
        .unwrap()
    }

    pub(crate) fn alternatives(roster: &Roster) -> Vec<Vec<u8>> {
        use lalia_core::signed::Value::{Array, Bytes, Unsigned};
        let mut room = General::open(roster).unwrap();
        let first = carrier(&room, roster, 4, 1, pack(page(roster, 10, &[message(1)])));
        let parent = room.inspect(&first).unwrap().event;
        room.restore(&first, 11).unwrap().install();
        let second = carrier(&room, roster, 4, 2, pack(page(roster, 10, &[message(2)])));
        let lie = crate::network_log::general_fixture::resign(&second, 4, |fields| {
            fields[6] = Array(vec![Bytes(parent.to_vec()), Unsigned(7)]);
            fields[8] = Unsigned(8);
        });
        let invalid_page = carrier(&room, roster, 4, 3, vec![1]);
        let deletion = carrier(&room, roster, 4, 4, pack(page(roster, 10, &[deleted(1)])));
        vec![lie, first, second.clone(), invalid_page, deletion, second]
    }
}

#[cfg(test)]
mod tests {
    use super::{fixture::*, *};
    use hegel::{TestCase, generators as gs};

    fn replay(roster: &Roster, pages: &[Page]) -> Vec<Value> {
        let mut forward = Mirror::default();
        let mut reverse = Mirror::default();
        for (grant, signed) in pages {
            forward.insert(roster, grant, signed).unwrap();
        }
        for (grant, signed) in pages.iter().rev().cycle().take(2 * pages.len()) {
            reverse.insert(roster, grant, signed).unwrap();
        }
        let rows = forward.recent(None, 100);
        assert_eq!(rows, reverse.recent(None, 100));
        rows
    }

    #[test]
    fn titles_cover_empty_sources_and_converge_without_moving_messages() {
        let roster = roster();
        let channel = ChannelId {
            guild: 7,
            channel: 8,
        };
        let title = |seed, at, name: &str| {
            let grant = page(&roster, seed, &[message(9)]).0;
            let row = json!({"guild_id":"7","channel_id":"8","observed_ms":at,"channel_name":name});
            (
                grant,
                discord::sign_title(&key(seed), roster.pin().genesis, &row).unwrap(),
            )
        };
        let first = title(10, 1, "original");
        let second = title(11, 2, "lobby");
        let tied = title(10, 2, "music");
        let post = page(&roster, 11, &[message(9)]);
        let mut view = Mirror::default();
        let counts = |view: &Mirror, p: &Page| {
            let c = view.page_counts(&roster, &p.0, &p.1).unwrap();
            (c.known, c.total)
        };
        assert!(view.insert(&roster, &second.0, &first.1).is_err());
        assert_eq!(view.channels().len(), 0);
        assert_eq!(counts(&view, &first), (0, 1));
        view.insert(&roster, &first.0, &first.1).unwrap();
        assert_eq!(view.channels().collect::<Vec<_>>(), [channel]);
        assert_eq!(view.channel_count(channel), 0);
        assert_eq!(view.channel_title(channel), Some("original"));
        assert_eq!(counts(&view, &first), (1, 1));
        view.insert(&roster, &post.0, &post.1).unwrap();
        let before = view.channel_page(channel, None, 100);
        for p in [&second, &tied, &first] {
            view.insert(&roster, &p.0, &p.1).unwrap();
        }
        let mut reverse = Mirror::default();
        for p in [&tied, &first, &second, &post] {
            reverse.insert(&roster, &p.0, &p.1).unwrap();
        }
        for result in [&view, &reverse] {
            assert_eq!(result.channel_title(channel), Some("music"));
            assert_eq!(result.channel_page(channel, None, 100), before);
            assert_eq!(counts(result, &second), (1, 1));
        }
    }

    #[test]
    fn verify_the_entire_page_and_grant_before_any_change() {
        let roster = roster();
        let mut mirror = Mirror::default();
        let (grant, signed) = page(&roster, 10, &[message(9)]);
        mirror.insert(&roster, &grant, &signed).unwrap();
        let before = mirror.recent(None, 10);
        let (other, mut forged) = page(&roster, 11, &[deleted(9), message(10)]);
        assert!(mirror.insert(&roster, &grant, &forged).is_err());
        assert!(mirror.insert(&roster, &[], &forged).is_err());
        let wrong_network = discord::sign(&key(11), [0; 32], &[deleted(9)]).unwrap();
        assert!(mirror.insert(&roster, &other, &wrong_network).is_err());
        let mut outside = deleted(9);
        outside["channel_id"] = "10".into();
        let (_, outside) = page(&roster, 11, &[outside]);
        assert!(mirror.insert(&roster, &other, &outside).is_err());
        assert!(mirror.page_counts(&roster, &other, &outside).is_err());
        assert!(mirror.page_counts(&roster, &other, &signed).is_err());
        let i = forged.windows(5).position(|s| s == b"first").unwrap();
        forged[i] ^= 1;
        assert!(mirror.insert(&roster, &other, &forged).is_err());
        assert!(mirror.page_counts(&roster, &other, &forged).is_err());
        assert_eq!(mirror.recent(None, 10), before);
        assert_eq!(mirror.channels().len(), 1);
    }

    #[test]
    fn count_redundant_observations_without_applying_any() {
        let roster = roster();
        let mut mirror = Mirror::default();
        let counts = |mirror: &Mirror, (grant, signed): &Page| {
            let c = mirror.page_counts(&roster, grant, signed).unwrap();
            (c.known, c.total)
        };
        let original = page(&roster, 10, &[message(9)]);
        let mut edit = message(9);
        edit["edited_timestamp"] = "2026-01-01T01:00:00Z".into();
        edit["content"] = "second".into();
        let edited = page(&roster, 11, &[edit.clone()]);
        let duplicate = page(&roster, 10, &[edit.clone()]);
        let mixed = page(&roster, 10, &[edit.clone(), message(10)]);
        edit["content"] = "alternative".into();
        let conflict = page(&roster, 10, &[edit]);
        let delete = page(&roster, 11, &[deleted(9), deleted(10)]);
        assert_eq!(counts(&mirror, &original), (0, 1));
        assert!(mirror.page(None, 1).is_empty());
        assert_eq!(mirror.channels().len(), 0);
        mirror.insert(&roster, &edited.0, &edited.1).unwrap();
        assert_eq!(counts(&mirror, &duplicate), (1, 1));
        assert_eq!(counts(&mirror, &original), (1, 1));
        assert_eq!(counts(&mirror, &mixed), (1, 2));
        assert_eq!(counts(&mirror, &conflict), (0, 1));
        assert_eq!(mirror.page(None, 1)[0]["disputed"], false);
        mirror.insert(&roster, &conflict.0, &conflict.1).unwrap();
        assert_eq!(counts(&mirror, &conflict), (1, 1));
        assert_eq!(counts(&mirror, &delete), (0, 2));
        mirror.insert(&roster, &delete.0, &delete.1).unwrap();
        assert_eq!(counts(&mirror, &delete), (2, 2));
        assert_eq!(counts(&mirror, &original), (1, 1));
        assert_eq!(counts(&mirror, &edited), (1, 1));
        // Message 10's original adds attribution but cannot restore its body.
        assert_eq!(counts(&mirror, &mixed), (1, 2));
        mirror.insert(&roster, &mixed.0, &mixed.1).unwrap();
        assert_eq!(counts(&mirror, &mixed), (2, 2));
        let overlap = page(&roster, 11, &[message(8), deleted(9), message(10)]);
        assert_eq!(counts(&mirror, &overlap), (2, 3));
        let mut other_channel = deleted(9);
        other_channel["channel_id"] = "9".into();
        assert_eq!(
            counts(&mirror, &page(&roster, 12, &[other_channel])),
            (0, 1)
        );
        for row in mirror.page(None, 2) {
            assert_eq!(row["text"], "deleted on Discord");
            assert_eq!(row["origin"]["author_name"], "Ada");
        }
    }

    #[hegel::test(test_cases = 24)]
    fn covered_revisions_are_exactly_those_that_do_not_change_merge_state(tc: TestCase) {
        let roster = roster();
        let mut mirror = Mirror::default();
        let times = [
            None,
            Some("2026-01-01T01:00:00.000001Z"),
            Some("2026-01-01T01:00:00.000002Z"),
        ];
        for seed in [10, 11, 10, 11] {
            let mut rows = vec![];
            for id in 1..=3 {
                let mut row = message(id);
                row["edited_timestamp"] = json!(tc.draw(gs::sampled_from(&times)));
                row["content"] = tc.draw(gs::sampled_from(&["first", "alternate"])).into();
                rows.push(if tc.draw(gs::booleans()) {
                    deleted(id)
                } else {
                    row
                });
            }
            let (grant, signed) = page(&roster, seed, &rows);
            let before = mirror.messages.clone();
            let counts = mirror.page_counts(&roster, &grant, &signed).unwrap();
            mirror.insert(&roster, &grant, &signed).unwrap();
            let unchanged = mirror
                .messages
                .iter()
                .filter(|(key, value)| before.get(key) == Some(*value))
                .count();
            assert_eq!((counts.known, counts.total), (unchanged, rows.len()));
        }
    }

    #[hegel::test(test_cases = 24)]
    fn scoped_observations_commute_and_replays_are_idempotent(tc: TestCase) {
        let roster = roster();
        let id = tc.draw(gs::integers::<u64>().min_value(1));
        let (guild, channel) = tc.draw(gs::sampled_from(&[(7u64, 9u64), (8, 8), (8, 7)]));
        let mut edit = message(id);
        edit["edited_timestamp"] = "2026-01-01T01:00:00Z".into();
        edit["content"] = "channel A".into();
        edit["author_name"] = "Bea".into();
        let mut other = message(id);
        let mut delete = deleted(id);
        for row in [&mut other, &mut delete] {
            row["guild_id"] = guild.to_string().into();
            row["channel_id"] = channel.to_string().into();
        }
        other["edited_timestamp"] = "2026-01-01T02:00:00Z".into();
        other["content"] = "channel B".into();
        other["author_id"] = "42".into();
        other["author_name"] = "Bea".into();
        let pages = [
            page(&roster, 10, &[message(id)]),
            page(&roster, 11, &[edit]),
            page(&roster, 12, &[other]),
            page(&roster, 12, &[delete]),
        ];
        let mut mirror = Mirror::default();
        for i in tc.draw(gs::permutations(&[0usize, 1, 2, 3])) {
            let (grant, signed) = &pages[i];
            mirror.insert(&roster, grant, signed).unwrap();
        }
        let rows = mirror.page(None, 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["text"], "channel A");
        assert_eq!(rows[0]["origin"]["author_name"], "Bea");
        assert_eq!(rows[1]["text"], "deleted on Discord");
        assert_eq!(rows[1]["origin"]["author_name"], "Bea");
        assert!(rows.iter().all(|row| row["disputed"] == true));
        assert_eq!(mirror.page(None, 1), rows[1..]);
        assert_eq!(mirror.page(Some((id, guild, channel)), 1), rows[..1]);
        assert_eq!(mirror.after((id, 7, 8), 1), rows[1..]);
        assert!(mirror.after((id, guild, channel), 1).is_empty());
        assert!(mirror.recent(Some(id), 2).is_empty());

        let mut reference = Mirror::default();
        for (grant, signed) in &pages {
            reference.insert(&roster, grant, signed).unwrap();
            mirror.insert(&roster, grant, signed).unwrap();
        }
        assert_eq!(rows, reference.page(None, 2));
        assert_eq!(rows, mirror.page(None, 2));
        // An author rename and matching display names never change the source.
        // Both channels see the cross-source dispute.
        let a = ChannelId {
            guild: 7,
            channel: 8,
        };
        let b = ChannelId { guild, channel };
        assert_eq!(mirror.channels().collect::<Vec<_>>(), [a, b]);
        assert_eq!(mirror.channel_count(a), 1);
        assert_eq!(mirror.channel_count(b), 1);
        assert_eq!(mirror.channel_page(a, None, 2), rows[..1]);
        assert_eq!(mirror.channel_page(b, None, 2), rows[1..]);
    }

    #[test]
    fn independent_bridges_agree_despite_mutable_metadata() {
        let roster = roster();
        let mut renamed = message(9);
        renamed["author_name"] = "Bea".into();
        renamed["pinned"] = true.into();
        renamed["reactions"] = json!([{"emoji":"👍", "count":2}]);
        renamed["attachments"] = json!([
            {"id":"13", "filename":"note.txt", "size":25, "content_type":"text/plain"}
        ]);
        let mut text = message(10);
        text["content"] = "contradiction".into();
        let mut author = message(11);
        author["author_id"] = "12".into();
        author["edited_timestamp"] = "2026-01-02T00:00:00Z".into();
        let mut channel = message(12);
        channel["channel_id"] = "9".into();
        let rows = replay(
            &roster,
            &[
                page(
                    &roster,
                    10,
                    &[message(9), message(10), message(11), message(12)],
                ),
                page(&roster, 11, &[renamed, text, author]),
                page(&roster, 11, &[channel]),
            ],
        );
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0]["disputed"], false);
        assert!(rows[1..].iter().all(|row| row["disputed"] == true));
    }

    #[test]
    fn compare_edit_instants_before_rounding_and_dispute_only_the_latest_text() {
        let roster = roster();
        let edit = |id, time: &str, text: &str| {
            let mut row = message(id);
            row["content"] = text.into();
            row["edited_timestamp"] = time.into();
            row
        };
        let older = "2026-01-01T02:00:00.123456+01:00";
        let newer = "2026-01-01T01:00:00.123457Z";
        let same = "2026-01-01T00:00:00.123457-01:00";
        let rows = replay(
            &roster,
            &[
                page(&roster, 10, &[message(9), message(10)]),
                page(&roster, 11, &[edit(9, older, "old")]),
                page(
                    &roster,
                    10,
                    &[edit(9, older, "other"), edit(10, newer, "a")],
                ),
                page(
                    &roster,
                    11,
                    &[edit(9, newer, "latest"), edit(10, same, "b")],
                ),
            ],
        );
        assert_eq!(rows[0]["text"], "latest");
        assert_eq!(rows[0]["ts"], 1_767_225_600_123_i64);
        assert_eq!(rows[0]["edited"], true);
        assert_eq!(rows[0]["disputed"], false);
        assert_eq!(rows[1]["disputed"], true);
    }

    #[test]
    fn deletion_recovers_only_attribution_from_a_late_original() {
        let roster = roster();
        let mut original = message(9);
        original["attachments"] = json!([
            {"id":"13", "filename":"note.txt", "size":25, "content_type":"text/plain"}
        ]);
        let mut edited = original.clone();
        edited["edited_timestamp"] = "2026-01-01T01:00:00Z".into();
        edited["content"] = "second".into();
        let rows = replay(
            &roster,
            &[
                page(&roster, 10, &[original]),
                page(&roster, 10, &[edited]),
                page(&roster, 11, &[deleted(9), deleted(10)]),
            ],
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0]["origin"],
            json!({
                "source":"discord", "guild":"7", "channel":"8",
                "author_id":"9007199254740993", "author_name":"Ada"
            })
        );
        assert_eq!(rows[1]["origin"]["author_name"], "unknown");
        assert!(rows[1]["origin"]["author_id"].is_null());
        for row in rows {
            assert_eq!(row["text"], "deleted on Discord");
            assert_eq!(row["attachments"], json!([]));
            assert_eq!(row["deleted"], true);
            assert_eq!(row["disputed"], false);
            assert!(row.get("author").is_none());
        }
    }

    #[test]
    fn attachment_metadata_and_names_are_plain_labels() {
        let roster = roster();
        let mut row = message(9);
        row["author_name"] = "<a href='https://example.invalid'>Ada</a>".into();
        row["attachments"] = json!([
            {"id":"13", "filename":"note.txt", "size":25, "content_type":"text/plain"},
            {"id":"14", "filename":"<img src=x>", "size":7, "content_type":"data:text/html,xyz"}
        ]);
        let rows = replay(&roster, &[page(&roster, 10, &[row])]);
        assert_eq!(rows[0]["origin"]["author_name"], "unknown");
        assert_eq!(
            rows[0]["attachments"],
            json!([
                {"id":"13", "filename":"note.txt", "size":25, "content_type":"text/plain"},
                {"id":"14", "filename":"attachment", "size":7, "content_type":null}
            ])
        );
    }

    #[test]
    fn only_unsafe_js_sizes_become_decimal_strings() {
        let roster = roster();
        let mut row = message(9);
        row["attachments"] = json!([
            {"id":"1", "filename":"a", "size":(1u64 << 53) - 1, "content_type":null},
            {"id":"2", "filename":"b", "size":1u64 << 53, "content_type":null},
            {"id":"3", "filename":"c", "size":u64::MAX, "content_type":null}
        ]);
        let rows = replay(&roster, &[page(&roster, 10, &[row])]);
        let files = &rows[0]["attachments"];
        assert_eq!(files[0]["size"], (1u64 << 53) - 1);
        assert_eq!(files[1]["size"], "9007199254740992");
        assert_eq!(files[2]["size"], u64::MAX.to_string());
    }

    #[test]
    fn channel_cursors_skip_other_sources_even_at_a_shared_snowflake() {
        let roster = roster();
        let mut mirror = Mirror::default();
        let n = 1u64 << 53;
        let a = ChannelId {
            guild: n,
            channel: u64::MAX,
        };
        let b = ChannelId { guild: n + 1, ..a };
        let c = ChannelId {
            channel: u64::MAX - 1,
            ..a
        };
        for (source, mut rows) in [
            (b, vec![message(n), message(n + 1)]),
            (a, vec![message(n - 1), message(n + 1), message(u64::MAX)]),
            (c, vec![deleted(n + 2)]),
        ] {
            for row in &mut rows {
                row["guild_id"] = source.guild.to_string().into();
                row["channel_id"] = source.channel.to_string().into();
            }
            let (grant, signed) = page(&roster, 10, &rows);
            mirror.insert(&roster, &grant, &signed).unwrap();
        }
        assert_eq!(mirror.channels().collect::<Vec<_>>(), [c, a, b]);
        assert_eq!(mirror.channel_count(a), 3);
        assert_eq!(mirror.channel_count(c), 1);
        let all = mirror.page(None, 10);
        assert_eq!(all.len(), 6);
        assert_eq!(all[2]["message_id"], (n + 1).to_string());
        assert_eq!(all[2]["origin"]["guild"], n.to_string());
        assert_eq!(all[2]["origin"]["channel"], u64::MAX.to_string());
        assert_eq!(all[3]["origin"]["guild"], (n + 1).to_string());
        assert_eq!(mirror.page(Some((n + 1, b.guild, b.channel)), 3), all[..3]);
        assert_eq!(mirror.after((n + 1, a.guild, a.channel), 3), all[3..]);
        assert_eq!(mirror.recent(Some(n + 1), 10), all[..2]);

        assert_eq!(mirror.channel_page(a, Some(n + 1), 2), all[..1]);
        assert_eq!(mirror.channel_page(a, Some(n + 2), 1), all[2..3]);
        assert_eq!(mirror.channel_after(a, n - 1, 1), all[2..3]);
        assert_eq!(mirror.channel_after(a, n + 1, 2), all[5..]);
        assert_eq!(mirror.channel_page(b, None, 1), all[3..4]);
        assert_eq!(mirror.channel_after(b, n, 2), all[3..4]);
        assert!(mirror.channel_after(b, n + 1, 2).is_empty());
        assert_eq!(mirror.channel_page(c, None, 2), all[4..5]);
        let missing = ChannelId {
            guild: b.guild,
            channel: c.channel,
        };
        assert!(mirror.channel_page(missing, None, 10).is_empty());
        assert!(mirror.channel_after(missing, 0, 10).is_empty());
    }

    #[test]
    fn bounded_numeric_pagination_across_page_boundaries() {
        let roster = roster();
        let mut mirror = Mirror::default();
        let rows: Vec<_> = (1..=101).chain([u64::MAX]).map(message).collect();
        for chunk in rows.chunks(64).rev() {
            let (grant, signed) = page(&roster, 10, chunk);
            mirror.insert(&roster, &grant, &signed).unwrap();
        }
        let recent = mirror.recent(None, usize::MAX);
        assert_eq!(recent.len(), 100);
        assert_eq!(recent[0]["message_id"], "3");
        assert_eq!(recent[99]["message_id"], u64::MAX.to_string());
        let older = mirror.recent(Some(11), 2);
        assert_eq!(older[0]["message_id"], "9");
        assert_eq!(older[1]["message_id"], "10");
        assert_eq!(mirror.after((8, 7, 8), 2), older);
        let first = mirror.after((0, 0, 0), usize::MAX);
        assert_eq!(first.len(), 100);
        assert_eq!(first[0]["message_id"], "1");
        assert_eq!(first[99]["message_id"], "100");
        assert!(mirror.after((0, 0, 0), 0).is_empty());
        assert!(mirror.recent(None, 0).is_empty());
        assert!(mirror.recent(Some(1), 10).is_empty());
        let channel = ChannelId {
            guild: 7,
            channel: 8,
        };
        assert_eq!(mirror.channel_page(channel, None, usize::MAX), recent);
        assert_eq!(mirror.channel_after(channel, 0, usize::MAX), first);
        assert!(mirror.channel_page(channel, None, 0).is_empty());
        assert!(mirror.channel_after(channel, 0, 0).is_empty());
        assert!(mirror.channel_after(channel, u64::MAX, 10).is_empty());
    }
}
