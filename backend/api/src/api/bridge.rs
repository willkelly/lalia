//! The Discord bridge's own device, for doc/design/bridge.md, step 2. It only
//! writes to throw-away profiles: posts have no signed origin yet, so the
//! Discord name stands in the text.
use super::*;
use lalia_node::{
    ChatAuthorId, ChatItemData, DeviceKind, DeviceRecord, EventId, ItemRowView, ItemStatus,
    TypedRosterRequest, WindowCursor, WindowRow, blake3_hash, decode_cbor, derive_channel_id,
};
use std::collections::BTreeSet;

/// The Lalia channel of a Discord channel. Whoever knows both ids finds it.
fn mirrored(network: NetworkId, discord: u64) -> AudienceId {
    let name = [b"lalia/discord-channel/v1/", &discord.to_be_bytes()[..]].concat();
    derive_channel_id(network, blake3_hash(&name))
}

/// Make a throw-away network in `dir` for the person `name`. `service` signs
/// its members and channels in place of the real service, `person` is for the
/// app, and `bridge` writes. Can be repeated when it was interrupted.
#[frb(ignore)]
pub fn found_trial(dir: &str, name: &str) -> Result<(), ApiError> {
    let path = |part: &str| format!("{dir}/{part}");
    let service = create_profile(path("service"), name.to_owned(), true)?;
    let done = || {
        let join = export_join(service.session_id)?;
        let member = Some(service.member_id_hex.clone());
        let request = prepare_join(path("person"), name.to_owned(), member, join.clone())?;
        let person = admit_member_device(service.session_id, request)?;
        let request = prepare_join(path("bridge"), "Discord".to_owned(), None, join)?;
        let bridge = admit_bridge(service.session_id, &request)?;
        for (part, join) in [("person", person), ("bridge", bridge)] {
            close_session(open_joined_session(path(part), join, true)?.session_id)?;
        }
        Ok(())
    };
    let result = done();
    close_session(service.session_id)?;
    result
}

/// It may write only in mirrored channels, and has none yet.
#[frb(ignore)]
pub fn admit_bridge(session_id: u64, request: &JoinRequest) -> Result<Join, ApiError> {
    let rt = get_session(session_id)?;
    let device = DeviceRecord {
        device_id: DeviceId::from_bytes(parse_hex32("device_id", &request.device_id_hex)?),
        kind: DeviceKind::BridgeDevice {
            enc_key: X25519Public::from_bytes(parse_hex32("enc_pub", &request.enc_pub_hex)?),
        },
        active: true,
    };
    let request = TypedRosterRequest::AddDevice {
        device,
        enrollment_proof: None,
    };
    let roster =
        runtime().block_on(rt.administer(Admin::Wish(Box::new(Wish::Request(request)))))?;
    Ok(rt.join_offer(roster)?)
}

/// A Discord message as it is now. The newest state replaces earlier ones.
#[frb(ignore)]
#[derive(Clone, Debug)]
pub struct Mirrored {
    pub channel: u64,
    pub message: u64,
    pub state: MirroredState,
}

#[frb(ignore)]
#[derive(Clone, Debug)]
pub enum MirroredState {
    Gone,
    There {
        author: String,
        text: String,
        reply_to: Option<u64>,
        /// Discord's time of the last edit.
        edited_ms: Option<i64>,
    },
}

#[frb(ignore)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirroredRow {
    pub time_ms: i64,
    /// The time of the message that this one answers, if it names one.
    pub reply_ms: Option<i64>,
    pub text: String,
    pub edited: bool,
    pub deleted: bool,
}

/// Discord's ids carry the time of sending in their upper 42 bits.
fn sent_ms(message: u64) -> i64 {
    (message >> 22) as i64 + 1_420_070_400_000
}

enum Written {
    Now,
    /// This id was written before, perhaps with other content.
    Before,
    /// The message to change or to answer is not in Lalia.
    Missing,
    /// Lalia never takes this content. Other messages are not concerned.
    Odd,
    Refused(String),
}

/// Stands in Lalia for a message that it cannot take.
const ODD: &str = "[a message that Lalia cannot show]";

#[frb(ignore)]
pub struct Mirror {
    session_id: u64,
    service: u64,
    rt: Arc<SessionRuntime>,
    events: [u8; 32],
}

impl Mirror {
    /// Open the bridge of a trial, and the service that belongs to it.
    pub fn open(dir: &str) -> Result<Self, ApiError> {
        let profile = Profile::inspect(format!("{dir}/bridge").into())?;
        let events = profile.bridge_key().ok_or(ApiError::ProfileNotJoined)?;
        let service = Profile::inspect(format!("{dir}/service").into())?;
        let session_id = profile.reopen(true)?.session_id;
        let service = service.reopen_alone().map(|s| s.session_id);
        if service.is_err() {
            close_session(session_id)?;
        }
        Ok(Self {
            session_id,
            service: service?,
            rt: get_session(session_id)?,
            events,
        })
    }

    /// Have the channel in the signed roster, by this name. The real service
    /// will be asked for the same thing.
    pub fn channel(&self, channel: u64, name: &str) -> Result<(), ApiError> {
        let service = get_session(self.service)?;
        let audience_id = mirrored(self.rt.network_id, channel);
        let channels = service.node.channels(&[], |_| Default::default())?;
        let known = channels.list.channels;
        let initial_name = Some(name.to_owned());
        let request = if known.iter().any(|c| c.audience_id == audience_id) {
            TypedRosterRequest::UpdateChannel {
                audience_id,
                initial_name,
                archived: None,
                bridged: None,
            }
        } else {
            let directory = service.node.directory()?;
            let active = directory.devices().filter(|d| d.2).map(|d| d.1);
            TypedRosterRequest::CreateChannel {
                audience_id,
                initial_name,
                members: active.collect::<BTreeSet<_>>().into_iter().collect(),
                bridged: true,
            }
        };
        let roster = runtime()
            .block_on(service.administer(Admin::Wish(Box::new(Wish::Request(request)))))?;
        let roster = SignedEnvelope::from_bytes(&roster)?;
        runtime()
            .block_on(self.rt.node.apply_roster(roster))
            .map_err(|e| ApiError::Other(e.to_string()))?;
        Ok(())
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// The names of all channels, the network's first one too.
    pub fn names(&self) -> Result<Vec<String>, ApiError> {
        let list = self
            .rt
            .node
            .channels(&[], |_| Default::default())?
            .list
            .channels;
        Ok(list.into_iter().map(|c| c.name).collect())
    }

    pub fn close(self) -> Result<(), String> {
        close_session(self.session_id)?;
        close_session(self.service)
    }

    /// Never made from the text: the same message seen twice, before and after
    /// an edit too, must have one id. Keyed, so that a computer without the
    /// chat's key cannot test which Discord message it holds.
    fn event(&self, chat: AudienceId, kind: &str, message: u64, version: i64) -> EventId {
        let (message, version) = (message.to_be_bytes(), version.to_be_bytes());
        let parts = [&self.events[..], chat.as_bytes(), &message, &version];
        let hash = blake3_hash(&[&parts.concat()[..], kind.as_bytes()].concat());
        EventId::from_bytes(hash[..16].try_into().expect("16 of 32 bytes"))
    }

    fn message(&self, chat: AudienceId, message: u64) -> MessageRef {
        MessageRef {
            device: self.rt.node.device_id(),
            event_id: self.event(chat, "post", message, 0),
        }
    }

    fn command(
        &self,
        chat: AudienceId,
        event: EventId,
        command: ChatCommand,
    ) -> Result<Written, String> {
        let request = CommandRequest {
            chat,
            action_id: hex::encode(event.as_bytes()),
            base_nr: None,
            base_fingerprint: None,
            explicit_event_id: Some(event),
            command,
        };
        let mut state = self.rt.node.watch_state();
        runtime().block_on(async {
            loop {
                state.borrow_and_update();
                let done = self.rt.node.command::<ChatFeature>(request.clone()).await;
                return Ok(match done.map_err(|e| e.to_string())? {
                    CommandOutcome::Done {
                        replayed: false, ..
                    } => Written::Now,
                    CommandOutcome::Done { replayed: true, .. }
                    | CommandOutcome::Refused(CommandRefusal::Conflict(_)) => Written::Before,
                    CommandOutcome::Refused(CommandRefusal::NotFound) => Written::Missing,
                    // After a start the rows are still being read.
                    CommandOutcome::Refused(CommandRefusal::NotOpenYet { .. }) => {
                        state.changed().await.map_err(|e| e.to_string())?;
                        continue;
                    }
                    CommandOutcome::Refused(
                        CommandRefusal::RecordTooLarge(_) | CommandRefusal::Feature(_),
                    ) => Written::Odd,
                    CommandOutcome::Refused(reason) => Written::Refused(reason.to_string()),
                });
            }
        })
    }

    /// Make Lalia show the message as it is now. The same call may come again
    /// at any time, also after a crash at any point.
    pub fn write(&self, m: &Mirrored, now_ms: i64) -> Result<(), String> {
        let chat = mirrored(self.rt.network_id, m.channel);
        let target = self.message(chat, m.message);
        let (author, text, reply_to, edited_ms) = match &m.state {
            MirroredState::Gone => {
                let gone = self.event(chat, "gone", m.message, 0);
                return match self.command(chat, gone, ChatCommand::Delete { target })? {
                    // It was deleted on Discord before Lalia had it.
                    Written::Now | Written::Before | Written::Missing => Ok(()),
                    Written::Odd => Err("Lalia refuses to delete a message".into()),
                    Written::Refused(reason) => Err(reason),
                };
            }
            MirroredState::There {
                author,
                text,
                reply_to,
                edited_ms,
            } => (author, text, reply_to, edited_ms),
        };
        // The core would sign its own time for a message from the future, and
        // that stays for ever.
        let time = sent_ms(m.message);
        if time > now_ms + 60_000 {
            return Err("The clock of this computer is behind Discord's.".into());
        }
        let parent = reply_to.map(|parent| self.message(chat, parent));
        let edited = edited_ms.is_some();
        // One message that does not fit must not stop those after it. An older
        // text of it stays.
        if self.show(chat, m.message, author, text, parent, edited)?
            || self.row(chat, target)?.is_some()
            || self.show(chat, m.message, "Discord", ODD, parent, edited)?
        {
            return Ok(());
        }
        Err("Lalia refuses even the line in place of a message".into())
    }

    /// Write what is missing until Lalia shows this. False if it never can.
    fn show(
        &self,
        chat: AudienceId,
        message: u64,
        author: &str,
        text: &str,
        parent: Option<MessageRef>,
        edited: bool,
    ) -> Result<bool, String> {
        let target = self.message(chat, message);
        let text = format!("{author}: {text}");
        let post = |reply_to| ChatCommand::Post {
            text: text.clone(),
            reply_to,
            requested_ms: Some(sent_ms(message)),
            attachments: None,
            link_preview: None,
            mentioned_member_ids: None,
            bridge_author: Some(author.to_owned()),
        };
        let mut done = self.command(chat, target.event_id, post(parent))?;
        if parent.is_some() && matches!(done, Written::Missing) {
            done = self.command(chat, target.event_id, post(None))?;
        }
        match done {
            Written::Now | Written::Before => {}
            Written::Missing => return Err("the chat is not here".into()),
            Written::Odd => return Ok(false),
            Written::Refused(reason) => return Err(reason),
        }
        // Lalia may show another text, and only an edit says that there was
        // one, also if the message was edited before Lalia had it.
        let row = self.row(chat, target)?.ok_or("a message is damaged")?;
        if row.deleted || (row.text == text && (row.edited || !edited)) {
            return Ok(true);
        }
        // The same text can come back. Each time it needs an id of its own,
        // and a new store must find the same ones: take the first free one.
        let text_hash = hex::encode(blake3_hash(text.as_bytes()));
        let mut times = 0;
        loop {
            let event = self.event(chat, &format!("edit {text_hash}"), message, times);
            match self.command(chat, event, edit_command(target, text.clone()))? {
                Written::Now => return Ok(true),
                Written::Before => times += 1,
                Written::Missing => return Err("a message is damaged".into()),
                Written::Odd => return Ok(false),
                Written::Refused(reason) => return Err(reason),
            }
        }
    }

    /// One message as Lalia shows it, if it is there.
    fn row(&self, chat: AudienceId, target: MessageRef) -> Result<Option<MirroredRow>, String> {
        let key = chat_item_key(target);
        let window = self
            .rt
            .node
            .window_with_names::<ChatFeature>(chat, Some(&key), None, 1)
            .map_err(|e| e.to_string())?;
        match window.page.rows.into_iter().next() {
            None => Ok(None),
            Some(WindowRow::Item { place, view, .. }) => mirrored_row(place, &view).map(Some),
            Some(_) => Err("a message is damaged".into()),
        }
    }

    /// What Lalia shows of a mirrored channel, oldest first.
    pub fn rows(&self, channel: u64) -> Result<Vec<MirroredRow>, String> {
        let chat = mirrored(self.rt.network_id, channel);
        let node = &self.rt.node;
        let mut pages = Vec::new();
        let mut places = BTreeMap::new();
        let mut before: Option<WindowCursor> = None;
        loop {
            let page = node
                .window::<ChatFeature>(chat, before.as_ref(), MAX_WINDOW_PAGE_SIZE)
                .map_err(|e| e.to_string())?;
            let mut rows = Vec::new();
            for row in page.rows {
                let WindowRow::Item {
                    item_key,
                    view,
                    place,
                    author,
                    ..
                } = row
                else {
                    return Err("a damaged row".into());
                };
                places.insert(item_key, place);
                if matches!(author, Some(ChatAuthorId::Device(_))) {
                    rows.push((view.after.clone(), mirrored_row(place, &view)?));
                }
            }
            pages.push(rows);
            before = page.older_cursor;
            if !page.has_more {
                let rows = pages.into_iter().rev().flatten();
                return rows
                    .map(|(parent, row)| {
                        let place = |key| places.get(&key).copied().ok_or("a lost original");
                        let reply_ms = parent.map(place).transpose()?;
                        Ok(MirroredRow { reply_ms, ..row })
                    })
                    .collect();
            }
        }
    }
}

fn mirrored_row(place: i64, view: &ItemRowView) -> Result<MirroredRow, String> {
    let data: ChatItemData = decode_cbor(&view.data).map_err(|e| e.to_string())?;
    Ok(MirroredRow {
        time_ms: place,
        reply_ms: None,
        text: view.text.clone().unwrap_or_default(),
        edited: data.edited,
        deleted: view.status == ItemStatus::Deleted,
    })
}
