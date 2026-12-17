//! A public channel shares General's encryption and writer sequence.
//! Its identity is the signed creation event, never the chosen name.

use super::*;

pub fn native_chat(scope: &Id) -> String {
    format!("#native-{}", HEXLOWER.encode(scope))
}

pub fn native_scope(chat: &str) -> Option<Id> {
    let hex = chat.strip_prefix("#native-")?;
    let mut scope = [0; 32];
    if hex.len() != 64 {
        return None;
    }
    HEXLOWER.decode_mut(hex.as_bytes(), &mut scope).ok()?;
    Some(scope)
}

pub(in crate::history::channel) fn valid_name(name: &str) -> bool {
    // Keep the signed grammar independent of local display conventions.
    crate::publication_label(name, 128)
        && name.trim() == name
        && !reserved_channel_name(&name.to_lowercase())
}

/// Compare titles for display collisions only. Never route or sign by this key.
pub fn channel_name_key(name: &str) -> String {
    use icu_normalizer::ComposingNormalizer;
    use icu_properties::{CodePointSetData, props::DefaultIgnorableCodePoint};
    let hidden = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let mut key = ComposingNormalizer::new_nfkc()
        .normalize(name)
        .to_lowercase();
    key.retain(|c| !hidden.contains(c));
    key
}

pub fn reserved_channel_name(key: &str) -> bool {
    key.starts_with(['#', '@'])
        || matches!(key, "" | "general" | "safe mode" | "safe-mode")
        || key.starts_with("native-")
        || key.starts_with("discord-")
}

pub struct NativeChannel {
    pub device: Id,
    pub client_id: String,
    pub name: String,
    pub rows: Vec<Row>,
}

#[derive(Default)]
pub struct NativeChannels {
    pub channels: BTreeMap<Id, NativeChannel>,
    missing: BTreeMap<Id, i64>,
}

impl NativeChannels {
    // A post can cite an arbitrary ID outside its immediate predecessors.
    // Bound these extra lookups, not retention of signed posts or normal sync.
    fn miss(&mut self, scope: Id, received: i64) {
        const MAX_MISSING: usize = 64;
        let last = self.missing.entry(scope).or_insert(received);
        *last = (*last).max(received);
        if self.missing.len() > MAX_MISSING {
            let oldest = *self
                .missing
                .iter()
                .min_by_key(|(_, time)| **time)
                .unwrap()
                .0;
            self.missing.remove(&oldest);
        }
    }

    pub fn missing_at(&self, now: i64) -> impl Iterator<Item = Id> + '_ {
        let mut recent: Vec<_> = self
            .missing
            .iter()
            .filter(|(_, received)| now < received.saturating_add(4 * WEEK))
            .collect();
        recent.sort_unstable_by_key(|&(_, &time)| std::cmp::Reverse(time));
        recent.into_iter().map(|(&id, _)| id)
    }
}

#[test]
fn creation_lookups_are_bounded_by_distinct_recent_receipts() {
    let mut view = NativeChannels::default();
    for i in (1..=100u8).rev() {
        view.miss([i; 32], i.into());
    }
    view.miss([1; 32], 101);
    view.miss([1; 32], 0);
    assert_eq!(view.missing_at(101).count(), 64);
    assert_eq!(
        view.missing_at(4 * WEEK + 99).collect::<Vec<_>>(),
        [[1; 32], [100; 32]]
    );
    assert_eq!(view.missing_at(4 * WEEK + 101).count(), 0);
}

impl General {
    pub(super) fn check_channels(&self, roster: &Roster) -> Result<(), Error> {
        self.check_scope(roster)?;
        if !self.channel.channels_enabled || !roster.general_channels() {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }

    /// The envelope is addressed to General, with a bare name as text.
    pub fn compose_channel_create(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
    ) -> Result<Vec<u8>, Error> {
        self.check_channels(roster)?;
        self.compose_post(roster, grant, key, post, Content::ChannelCreate)
    }

    /// Resolve only visible creations at strictly earlier signed depths.
    /// Rebuild on each projection so later evidence can also withdraw a
    /// channel. Unknown targets never redirect text to the physical chat.
    pub fn native_channels(&self, roster: &Roster) -> Result<NativeChannels, Error> {
        self.project_channels(roster, false)
    }

    /// A removed reader keeps its own journal. This view is only for
    /// display; it is never a source of signing or delivery authority.
    pub fn native_channels_for_reader(
        &self,
        roster: &Roster,
        endpoint: &Id,
    ) -> Result<NativeChannels, Error> {
        if roster.active(endpoint).is_some() || roster.historical_account(endpoint).is_none() {
            return self.native_channels(roster);
        }
        self.project_channels(roster, true)
    }

    fn project_channels(&self, roster: &Roster, retained: bool) -> Result<NativeChannels, Error> {
        self.check_channels(roster)?;
        let channel = &self.channel;
        let view = channel.history.project().map_err(Error::Cut)?;
        let mut result = NativeChannels::default();
        for slot in view.slots {
            if slot.state != SlotState::Event {
                continue;
            }
            let event = slot.key.event();
            let packet = channel.packets.get(&event).ok_or(Error::Malformed)?;
            if packet.kind != BodyKind::ChannelCreate && !packet.kind.native_post()
                || !channel.supports(packet, Some(roster))
                || !retained
                    && !channel.permits_event(
                        roster,
                        &packet.grant,
                        &event,
                        channel.history.headers[&event].head.sequence,
                        false,
                    )
            {
                continue;
            }
            let message = message(
                Profile::General,
                channel.history.body(&event).ok_or(Error::Malformed)?,
                packet.created_ms,
            )?
            .ok_or(Error::Malformed)?;
            let device = packet.grant.device;
            match message.content.scope() {
                None if matches!(message.content, Content::ChannelCreate) => {
                    result.channels.insert(
                        event,
                        NativeChannel {
                            device,
                            client_id: message.post.id,
                            name: message.post.text,
                            rows: Vec::new(),
                        },
                    );
                }
                Some(scope) => {
                    let Some(chat) = result.channels.get_mut(&scope) else {
                        if !retained && !self.contains(&scope) {
                            result.miss(scope, packet.received_ms);
                        }
                        continue;
                    };
                    if channel.history.headers[&scope].head.depth
                        >= channel.history.headers[&event].head.depth
                    {
                        continue;
                    }
                    chat.rows.push(Row {
                        slot,
                        message: Some((device, message.into_envelope().ok_or(Error::Malformed)?)),
                        disputed: view.text_conflicts.contains(&event),
                        clock_skew: packet.created_ms > packet.received_ms.saturating_add(SKEW),
                        already_displayed: false,
                        late: false,
                    });
                }
                _ => return Err(Error::Malformed),
            }
        }
        Ok(result)
    }
}
