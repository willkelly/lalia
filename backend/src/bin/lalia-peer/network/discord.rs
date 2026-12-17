//! A General author can carry a bridge claim, but cannot speak for the
//! bridge. Check the scoped founder grant and page signature on every reader.
use super::*;
use lalia::{
    network_archive::packed,
    network_discord::{ChannelId, Cursor, MAX_SCOPE, Mirror},
};
use lalia_core::{GENERAL_CHAT, discord, history::channel::channel_name_key, roster::Roster};
use serde_json::{Value, json};

#[cfg(feature = "storage-trial")]
#[path = "storage_trial.rs"]
pub(in crate::network) mod trial;

const MAX_TITLE_SKEW_MS: u64 = 5 * 60 * 1000;
const INVALID: &str = "Cannot verify the Discord page and its authorization.";
const LIMIT: &str = "Discord page too large. Split the batch before signing.";
const OVERLAP: &str = "Discord page partly imported. Split the batch before signing.";
const FUTURE_TITLE: &str = "Discord channel observation is too far in the future.";
const STALE: &str = "Discord history changed. Refresh the conversation.";
const INVALID_CHANNELS: &str = "Expected at most 32 Discord channel IDs.";
const WINDOW: usize = 100;

pub(in crate::network) fn discord_error_kind(error: &str) -> Option<&'static str> {
    match error {
        LIMIT | OVERLAP => Some("discord_split"),
        FUTURE_TITLE => Some("discord_future_title"),
        _ => None,
    }
}

pub(super) struct Projection {
    tip: Id,
    last: Option<Id>,
    carriers: BTreeSet<Id>,
    mirror: Mirror,
    rejected: bool,
    aggregate: Pagination,
}

// Local UI state outlives a rebuild of the verified projection. None is
// the legacy aggregate view; an empty set requests only the channel list.
#[derive(Default)]
pub(in crate::network) struct DiscordView {
    visible: Option<BTreeSet<ChannelId>>,
    positions: BTreeMap<ChannelId, Pagination>,
}

#[derive(Default)]
struct Pagination {
    window: Window,
    older: Option<Cursor>,
    newer: Option<Cursor>,
}

#[derive(Default)]
enum Window {
    #[default]
    Latest,
    Before(Cursor),
    After(Cursor),
}

fn cursor(row: &Value) -> Cursor {
    // These are canonical decimal strings from the verified projection.
    let number = |v: &Value| v.as_str().unwrap().parse::<u64>().unwrap();
    (
        number(&row["message_id"]),
        number(&row["origin"]["guild"]),
        number(&row["origin"]["channel"]),
    )
}

fn token((id, guild, channel): Cursor) -> String {
    format!("{id:016x}{guild:016x}{channel:016x}")
}

fn chat_id(source: ChannelId) -> String {
    format!("#discord-{}-{}", source.guild, source.channel)
}

fn source(chat: &Value) -> Option<ChannelId> {
    let chat = chat.as_str()?;
    let (guild, channel) = chat.strip_prefix("#discord-")?.split_once('-')?;
    let id = ChannelId {
        guild: guild.parse().ok()?,
        channel: channel.parse().ok()?,
    };
    (id.guild != 0 && id.channel != 0 && chat_id(id) == chat).then_some(id)
}

impl Pagination {
    fn advance(&mut self, command: &Value) -> Result<()> {
        let checked = |edge: Option<Cursor>| {
            edge.filter(|&bound| command["cursor"] == token(bound))
                .ok_or(STALE)
        };
        self.window = match command["direction"].as_str() {
            Some("latest") if command.get("cursor").is_none() => Window::Latest,
            Some("older") => Window::Before(checked(self.older)?),
            Some("newer") => Window::After(checked(self.newer)?),
            _ => return Err(STALE.into()),
        };
        Ok(())
    }

    fn rows(&mut self, mirror: &Mirror, source: Option<ChannelId>) -> Vec<Value> {
        let page = |before: Option<Cursor>, limit| match source {
            Some(id) => mirror.channel_page(id, before.map(|c| c.0), limit),
            None => mirror.page(before, limit),
        };
        let after = |bound: Cursor, limit| match source {
            Some(id) => mirror.channel_after(id, bound.0, limit),
            None => mirror.after(bound, limit),
        };
        let rows = match self.window {
            Window::Latest => page(None, WINDOW),
            Window::Before(bound) => page(Some(bound), WINDOW),
            Window::After(bound) => after(bound, WINDOW),
        };
        self.older = rows
            .first()
            .map(cursor)
            .filter(|&bound| !page(Some(bound), 1).is_empty());
        self.newer = rows
            .last()
            .map(cursor)
            .filter(|&bound| !after(bound, 1).is_empty());
        if self.newer.is_none() && !matches!(self.window, Window::Latest) {
            self.window = Window::Latest;
            return self.rows(mirror, source);
        }
        rows
    }
}

impl Chat {
    pub(in crate::network) fn discord_history(
        &mut self,
        command: &Value,
        view: &mut DiscordView,
    ) -> Result<()> {
        let projection = self.discord.as_mut().ok_or(STALE)?;
        if command.as_object().is_none_or(|v| {
            v.keys()
                .any(|k| !matches!(k.as_str(), "op" | "chat" | "seq" | "direction" | "cursor"))
        }) {
            return Err(STALE.into());
        }
        let position = match &view.visible {
            None if command["chat"] == GENERAL_CHAT => &mut projection.aggregate,
            Some(visible) => {
                let id = source(&command["chat"])
                    .filter(|id| visible.contains(id))
                    .ok_or(STALE)?;
                view.positions.get_mut(&id).ok_or(STALE)?
            }
            None => return Err(STALE.into()),
        };
        position.advance(command)
    }

    pub(in crate::network) fn import_discord(
        &mut self,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        command: &Value,
    ) -> Result<()> {
        if self.position.is_none() {
            return Err(super::super::PAUSED.into());
        }
        if command["chat"] != GENERAL_CHAT
            || command.as_object().is_none_or(|v| {
                v.keys().any(|k| {
                    !matches!(
                        k.as_str(),
                        "op" | "chat" | "seq" | "authorization" | "signed"
                    )
                })
            })
        {
            return Err(INVALID.into());
        }
        let grant = directory
            .local_grant(history.local)
            .ok_or("No permission to post")?;
        let read = |name: &str, max| {
            let text = command[name]
                .as_str()
                .filter(|s| s.len() <= max)
                .ok_or(INVALID)?;
            hex::decode(text).map(Zeroizing::new).map_err(|_| INVALID)
        };
        let scope = read("authorization", MAX_SCOPE * 2)?;
        let page = read("signed", discord::MAX_BYTES * 2)?;
        let counts = self
            .project_discord(&directory.roster)?
            .mirror
            .page_counts(&directory.roster, &scope, &page)
            .map_err(|_| INVALID)?;
        if counts.known == counts.total {
            return Ok(());
        }
        if counts.known != 0 {
            return Err(OVERLAP.into());
        }
        // Bound how long a fast collector can pin a name. Only new writes
        // consult the clock: retries and replay must agree across readers.
        let received = now();
        if let Some(at) = counts.title_observed_ms
            && at > u64::try_from(received)? + MAX_TITLE_SKEW_MS
        {
            return Err(FUTURE_TITLE.into());
        }
        let mut raw = Zeroizing::new(u16::try_from(scope.len())?.to_be_bytes().to_vec());
        raw.extend_from_slice(&scope);
        raw.extend_from_slice(&page);
        let payload = packed::encode(&raw).map_err(|_| LIMIT)?;
        if payload.len() > history::channel::MAX_DISCORD_CARRIER {
            return Err(LIMIT.into());
        }
        let message = Envelope {
            id: blake3::hash(&payload).to_hex().to_string(),
            chat: GENERAL_CHAT.into(),
            text: "discordMirror".into(),
            reply: None,
            ts: Some(received),
            extensions: Default::default(),
        };
        let inner = Zeroizing::new(
            self.channel
                .compose_discord_carrier(&directory.roster, &grant, key, &message, payload)
                .map_err(|_| "Cannot import this page into General.")?,
        );
        self.commit_local(history, directory, key, &inner, received)
    }

    fn project_discord(&mut self, roster: &Roster) -> io::Result<&mut Projection> {
        let tip = roster.tip();
        let last = self.feed.ids().next_back().copied();
        if self
            .discord
            .as_ref()
            .is_none_or(|p| p.tip != tip || p.last != last)
        {
            let empty = BTreeSet::new();
            let cached = self
                .discord
                .as_ref()
                .filter(|p| p.tip == tip)
                .map(|p| &p.carriers);
            let (reset, pages) = self
                .channel
                .discord_changes(roster, cached.unwrap_or(&empty))
                .map_err(invalid)?;
            // Rebuild if authority changed or previously visible positions
            // disappeared. Otherwise only new pages need decompression.
            if reset || cached.is_none() {
                self.discord = Some(Projection {
                    tip,
                    last,
                    carriers: BTreeSet::new(),
                    mirror: Mirror::default(),
                    rejected: false,
                    aggregate: Pagination::default(),
                });
            }
            let projection = self.discord.as_mut().unwrap();
            for (id, payload) in pages {
                if projection.carriers.insert(id) {
                    projection.rejected |=
                        projection.mirror.insert_packed(roster, &payload).is_err();
                }
            }
            projection.last = last;
        }
        Ok(self.discord.as_mut().unwrap())
    }
}

fn decorate_row(mut row: Value, chat: &str) -> Value {
    let author = row["origin"]["author_id"].as_str().unwrap_or("unknown");
    let (id, guild, channel) = cursor(&row);
    let fields = json!({
        "chat": chat, "id": format!("discord:{guild}:{channel}:{id}"),
        "author": format!("discord:{author}"), "status":"received",
        "reply":null, "reason":null, "attempt":0, "reactions":{},
        "peer":false, "history":false, "device":false,
    });
    let Value::Object(fields) = fields else {
        unreachable!()
    };
    row.as_object_mut().unwrap().extend(fields);
    row
}

fn channel_names(mirror: &Mirror, native: &[Value]) -> BTreeMap<ChannelId, String> {
    let mut names = BTreeMap::new();
    let mut counts = BTreeMap::new();
    // /join accepts a channel's name or ID, with or without a leading #.
    // A Discord rename must not make General or Safe mode ambiguous.
    for chat in native {
        for field in ["id", "name"] {
            if let Some(label) = chat[field].as_str() {
                counts.insert(
                    format!("#{}", channel_name_key(label.trim_start_matches('#'))),
                    1,
                );
            }
        }
    }
    for id in mirror.channels() {
        let title = mirror.channel_title(id).map(|s| s.trim_start_matches('#'));
        let name = match title {
            Some(title) if !title.trim().is_empty() => format!("#{title}"),
            _ => format!("#discord-{}", id.channel),
        };
        *counts.entry(chat_id(id)).or_default() += 1;
        *counts.entry(channel_name_key(&name)).or_insert(0usize) += 1;
        names.insert(id, name);
    }
    // Compare displayed names, including collisions between a title and
    // a fallback. Channel numbers alone need not be unique across guilds.
    for (&id, name) in &mut names {
        if counts[&channel_name_key(name)] > 1 {
            let suffix = if mirror.channel_title(id).is_some() {
                format!(" ({}-{})", id.guild, id.channel)
            } else {
                format!(" ({})", id.guild)
            };
            name.push_str(&suffix);
            // Another title may already include this literal suffix.
            while counts.contains_key(&channel_name_key(name)) {
                name.push_str(&suffix);
            }
        }
    }
    names
}

impl Projection {
    fn decorate_aggregate(&mut self, snapshot: &mut Value) {
        let recent = self.aggregate.rows(&self.mirror, None);
        if recent.is_empty() {
            return;
        }
        snapshot["discord_history"] = json!({
            "older": self.aggregate.older.map(token), "newer": self.aggregate.newer.map(token),
        });
        // Preserve native causal order, including gaps and clock skew.
        let rows = snapshot["rows"].as_array_mut().unwrap();
        let mut native = std::mem::take(rows).into_iter().peekable();
        for row in recent {
            while let Some(r) = native
                .next_if(|r| r["chat"] != GENERAL_CHAT || r["ts"].as_i64() <= row["ts"].as_i64())
            {
                rows.push(r);
            }
            rows.push(decorate_row(row, GENERAL_CHAT));
        }
        rows.extend(native);
    }
}

impl DiscordView {
    pub(in crate::network) fn subscribe(&mut self, channels: &Value) -> Result<()> {
        let channels = channels
            .as_array()
            .filter(|v| v.len() <= 32)
            .ok_or(INVALID_CHANNELS)?;
        let visible = channels
            .iter()
            .map(source)
            .collect::<Option<_>>()
            .ok_or(INVALID_CHANNELS)?;
        self.visible = Some(visible);
        Ok(())
    }

    pub(in crate::network) fn decorate(
        &mut self,
        snapshot: &mut Value,
        chat: Option<&mut Chat>,
        directory: &Directory,
    ) -> io::Result<()> {
        if self.visible.is_some() {
            snapshot["discord_channels"] = json!({});
        }
        let Some(chat) = chat else {
            return Ok(());
        };
        if directory.roster.requires_update() {
            chat.discord = None;
            return Ok(());
        }
        let projection = chat.project_discord(&directory.roster)?;
        if projection.rejected && snapshot["network_warning"].is_null() {
            snapshot["network_warning"] =
                "Some Discord pages could not be verified and are hidden.".into();
        }
        let mirror = &projection.mirror;
        if let Some(visible) = &self.visible {
            // Keep a hidden channel's scroll position, but discard revoked sources.
            let names = channel_names(mirror, snapshot["chats"].as_array().unwrap());
            self.positions.retain(|id, _| names.contains_key(id));
            for (id, name) in names {
                let chat = chat_id(id);
                snapshot["chats"].as_array_mut().unwrap().push(json!({
                    "id":chat, "name":name, "kind":"channel", "encrypted":true,
                }));
                let loaded = visible.contains(&id);
                let (older, newer) = if loaded {
                    let position = self.positions.entry(id).or_default();
                    let rows = position.rows(mirror, Some(id));
                    snapshot["rows"]
                        .as_array_mut()
                        .unwrap()
                        .extend(rows.into_iter().map(|row| decorate_row(row, &chat)));
                    (position.older.map(token), position.newer.map(token))
                } else {
                    (None, None)
                };
                snapshot["discord_channels"][&chat] = json!({
                    "count":mirror.channel_count(id), "older":older, "newer":newer, "loaded":loaded,
                });
            }
        } else {
            projection.decorate_aggregate(snapshot);
        }
        // A standalone channel observation has a carrier but no history rows.
        if projection.mirror.channels().len() == 0 {
            return Ok(());
        }
        // A local append alone is not a collector receipt. A page can be
        // covered by several edits and tombstones across carrier boundaries.
        // For the single pilot writer, wait for all visible local carriers.
        snapshot["discord_pending"] = chat
            .discord
            .as_ref()
            .unwrap()
            .carriers
            .iter()
            .any(|id| chat.unsent(id))
            .into();
        Ok(())
    }
}
