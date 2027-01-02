//! App snapshots and commands that need the writer's current authority.
use super::alerts::{Ask, Unread};
use super::*;
use crate::link_io::Route;
use lalia_contract::{CommandRequest, DraftRecord, WindowRow};
use lalia_features::{PersonalFeature, personal::DISCORD_ME};
use lalia_proto::ids::MemberId;
use lalia_proto::personal::{AlertLevel, PersonalPayload, Setting};
use lalia_proto::roster::{RosterState, audience_kind_of};
use lalia_proto::sync_gate::FeatureLabel;

pub fn leave_request(a: AudienceId, member: MemberId) -> lalia_core::sync::Leave {
    lalia_core::sync::Leave {
        operation: "leave".to_owned(),
        action_id: hex::encode(member.as_bytes()),
        fingerprint: *blake3::hash(a.as_bytes()).as_bytes(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimelineToken {
    /// Grows with every change of what the chat shows.
    pub chat: u64,
    // The same version may be replaced by a different winning head.
    head: Option<[u8; 32]>,
    writer: Option<u64>,
}

pub struct Window {
    pub page: WindowPage,
    pub directory: Directory,
    pub(super) links: discord::Links,
}

#[derive(Clone)]
pub struct Directory {
    pub local: DeviceId,
    trust: Arc<Trust>,
}

impl Directory {
    /// Ordinary posts and progress updates leave the frame's authority
    /// intact. A replacement roster or audience body invalidates it.
    pub fn current_for(&self, access: &AccessWatch) -> bool {
        Arc::ptr_eq(&self.trust, &access.trust.borrow())
    }

    pub fn devices(&self) -> impl Iterator<Item = (DeviceId, MemberId, bool)> + '_ {
        let roster = self.trust.roster();
        roster
            .known_devices()
            .into_iter()
            .filter_map(move |d| Some((d, roster.device_owner(d)?, roster.is_device_active(d))))
    }

    pub fn member_name(&self, member: MemberId) -> Option<&str> {
        self.trust.roster().member_display_name(member)
    }

    pub fn device_name(&self, device: DeviceId) -> String {
        self.trust
            .roster()
            .device_owner(device)
            .and_then(|m| self.member_name(m))
            .map(str::to_owned)
            .unwrap_or_else(|| hex::encode(&device.as_bytes()[..4]))
    }

    /// The preferred channel if this device can read it, else the first it can.
    pub fn default_channel(&self, preferred: Option<AudienceId>) -> Option<AudienceId> {
        let roster = self.trust.roster();
        // The one that the service made, in a network of the service.
        let general = lalia_proto::service::general(roster.network_id());
        preferred
            .into_iter()
            .chain([general])
            .chain(roster.audience_ids())
            .find(|&a| a.is_channel_id() && self.trust.rights(self.local, a).reads)
    }

    pub(super) fn writes(&self, a: AudienceId) -> bool {
        self.trust.rights(self.local, a).writes
    }

    pub fn roster(&self) -> &RosterState {
        self.trust.roster()
    }

    /// Use the authority captured with this frame, including for channels
    /// whose unread count is not available yet.
    pub fn extension_can_read(&self, channel: Option<AudienceId>) -> bool {
        super::app_writer::can_read(&self.trust, self.local, channel)
    }

    fn person(&self, a: AudienceId) -> Option<MemberId> {
        let body = self.trust.body(a).filter(|_| a.is_direct_dm_id())?;
        let me = self.trust.roster().device_owner(self.local);
        body.persons().iter().copied().find(|&m| Some(m) != me)
    }

    fn chat_name(&self, a: AudienceId) -> String {
        let roster = self.trust.roster();
        if let Some(body) = self.trust.body(a) {
            let me = roster.device_owner(self.local);
            return body
                .persons()
                .iter()
                .copied()
                .filter(|&m| Some(m) != me)
                .map(|m| {
                    self.member_name(m)
                        .map(str::to_owned)
                        .unwrap_or_else(|| hex::encode(&m.as_bytes()[..4]))
                })
                .collect::<Vec<_>>()
                .join(", ");
        }
        roster
            .audience_initial_name(a)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("#{}", hex::encode(&a.as_bytes()[..4])))
    }
}

pub struct Channel {
    pub audience_id: AudienceId,
    pub name: String,
    pub kind: &'static str,
    /// The other person of a chat of two.
    pub person: Option<MemberId>,
    pub archived: bool,
    pub status: ChatStatus,
    pub summary: lalia_core::Summary,
    /// When the newest message was written, if the chat is prepared.
    pub newest_message: Option<i64>,
    /// Nobody has written here yet, as far as this device can know.
    pub empty: bool,
    /// Absent as long as the count of unread messages is not known.
    pub unread: Option<Unread>,
    pub unconfirmed: u64,
    pub unconfirmed_at_leave: Option<u64>,
}

pub struct FirstSync {
    pub done: u32,
    pub total: u32,
    /// No connected peer can compare any remaining channel with us.
    pub waiting: bool,
}

#[derive(Default)]
pub struct ChatList {
    pub channels: Vec<Channel>,
    pub waiting_for_marks: bool,
    pub first_sync: Option<FirstSync>,
    /// The member's private choice, only while Personal is ready.
    pub discord_me: Option<u64>,
    /// For channels without a choice of their own. Absent while the settings
    /// are prepared.
    pub channel_alert: Option<AlertLevel>,
    /// One entry per offering peer, even if it offered several signers.
    pub waiting: BTreeSet<(AudienceId, DeviceId)>,
    /// Clicks for private audiences, including Personal.
    pub pending_readers: BTreeSet<(AudienceId, DeviceId)>,
    /// Private chats that are not here until a peer sends them again.
    pub damaged: u64,
}

pub struct Channels {
    pub revision: u64,
    /// Changes that can invalidate a hit already on the screen.
    pub history: BTreeMap<AudienceId, TimelineToken>,
    /// Writer marks and local edit reads can advance without a new summary.
    pub marks: (Option<(AudienceId, u64)>, u64),
    pub tokens: BTreeMap<AudienceId, TimelineToken>,
    pub directory: Directory,
    pub routes: BTreeMap<DeviceId, Route>,
    pub keeping: BTreeSet<DeviceId>,
    /// How often our relays have refused this device since one admitted it. A
    /// removed one is refused for ever. That is no proof: while the service is
    /// silent, they also refuse a device that they do not remember.
    pub relay_refusals: u32,
    pub list: ChatList,
    pub problem: Option<String>,
}

impl Node {
    /// Opens everything that is saved, while `go_on` says so.
    #[cfg(feature = "convert")]
    pub fn check(&self, go_on: &dyn Fn() -> bool) -> Result<lalia_core::Checked> {
        self.state.lock()?.store.check(go_on)
    }

    /// See [`Channels::relay_refusals`].
    pub fn relay_refusals(&self) -> anyhow::Result<u32> {
        Ok(self.state.lock()?.devices.relay_refusals)
    }

    /// The part of the channels view that the service watch needs.
    pub(crate) fn service_state(&self) -> Result<(u64, bool, u32)> {
        let s = self.state.lock()?;
        Ok((
            s.store.sync()?.trust().roster().version(),
            !s.devices.routes.is_empty(),
            s.devices.relay_refusals,
        ))
    }

    pub fn directory(&self) -> Result<Directory, Ended> {
        Ok(self.state.lock()?.directory())
    }

    /// Whether any peer is online, open channels caught up with at least
    /// one peer, and all open channels we can read. An offline peer can
    /// still have more.
    pub fn channel_progress(&self) -> Result<(Directory, bool, usize, usize)> {
        let s = self.state.lock()?;
        let read = s.store.sync()?;
        let trust = read.trust();
        let mut compared = BTreeSet::new();
        for (&(_, a), pair) in &s.pairs.map {
            if a.is_channel_id() && pair.in_sync(&s.devices.keeper, trust) {
                compared.insert(a);
            }
        }
        let (caught, total) = s.channel_progress(|a| {
            Ok(compared.contains(&a)
                && matches!(s.worker.chat_status(&s.store, a)?, ChatStatus::Ready { .. })
                && !read.holds_damage(a)?
                && !s.store.holds_unshown(a)?)
        })?;
        Ok((s.directory(), !s.devices.routes.is_empty(), caught, total))
    }

    /// Capture tokens for just the requested windows. A different chat
    /// advancing during pagination need not delay displaying this frame.
    pub fn channels(
        &self,
        shown: &[AudienceId],
        ask: impl Fn(AudienceId) -> Ask,
    ) -> Result<Channels, Ended> {
        let mut s = self.state.lock()?;
        // Reading an eligibility edge can uncover a damaged wrap. Withdraw
        // and derive the entire list again from the resulting committed facts.
        let result = s.restage(|s| s.chat_list(&ask));
        let (list, problem) = match result {
            Ok(list) => (list, s.problem()),
            Err(e) => (ChatList::default(), Some(format!("read channels: {e:#}"))),
        };
        let routes = s
            .devices
            .routes
            .keys()
            .map(|&peer| (peer, s.devices.route(peer).unwrap_or_default()))
            .collect();
        Ok(Channels {
            revision: s.store.state_rev(),
            history: s.history(list.discord_me),
            marks: s.marks_token(),
            tokens: shown
                .iter()
                .map(|&a| (a, s.token(a, list.discord_me)))
                .collect(),
            directory: s.directory(),
            routes,
            keeping: s.keeping.clone(),
            relay_refusals: s.devices.relay_refusals,
            list,
            problem,
        })
    }

    /// See `RebuildWorker::show`.
    pub fn show(&self, chats: Vec<AudienceId>) {
        let Ok(mut s) = self.state.lock() else { return };
        let any = !chats.is_empty();
        s.worker.show(chats);
        if any {
            s.work.notify.notify_one();
        }
    }

    pub async fn save_drafts<F: FeatureDef>(
        &self,
        chat: AudienceId,
        drafts: Vec<(DraftRecord, CommandRequest<F::Command>)>,
    ) -> Result<()>
    where
        F::Command: Send + 'static,
    {
        self.input(move |s| {
            let before = s.store.changes();
            s.store.save_drafts::<F>(chat, &drafts)?;
            s.saved(s.store.changes() > before, None);
            Ok(())
        })
        .await
    }

    pub fn load_drafts(&self, feature: FeatureLabel) -> Result<Vec<DraftRecord>> {
        let mut s = self.state.lock()?;
        let drafts = s.store.load_drafts(feature);
        if drafts.is_err() {
            s.work.read_failed = true;
            s.retry.fault();
        }
        drafts
    }

    /// When the first message of this device was sent that others can have unread.
    pub fn first_counted(&self, chat: AudienceId, label: FeatureLabel) -> Result<Option<i64>> {
        let (mut first, mut after) = (None, Some(0));
        // Others can get their turn between two steps.
        while let Some(from) = after {
            let s = self.state.lock()?;
            let found;
            (found, after) = s.store.first_counted(chat, label, s.local, from)?;
            first = first.into_iter().chain(found).min();
        }
        Ok(first)
    }

    pub async fn save_app_settings(&self, settings: Vec<u8>, keep_old: bool) -> Result<()> {
        self.input(move |s| s.store.save_app_settings(&settings, keep_old))
            .await
    }

    pub fn load_app_settings(&self) -> Result<Option<Vec<u8>>> {
        self.state.lock()?.store.load_app_settings()
    }
}

impl State {
    /// House reports current comparisons and can flag damage. For the app
    /// the first comparison and READY are remembered across disconnects.
    fn channel_progress(
        &self,
        fetched: impl Fn(AudienceId) -> Result<bool>,
    ) -> Result<(usize, usize)> {
        let read = self.store.sync()?;
        let trust = read.trust();
        let roster = trust.roster();
        let (mut caught, mut total) = (0, 0);
        for a in roster.audience_ids() {
            if a.is_channel_id()
                && !roster.audience_archived(a)
                && trust.rights(self.local, a).reads
            {
                total += 1;
                caught += usize::from(fetched(a)?);
            }
        }
        Ok((caught, total))
    }

    pub(super) fn history(&self, writer: Option<u64>) -> BTreeMap<AudienceId, TimelineToken> {
        let head = self.directory().trust.roster().body_hash();
        self.store
            .listed_chats()
            .iter()
            .map(|&a| {
                let chat = self.store.history_token(a);
                (a, TimelineToken { chat, head, writer })
            })
            .collect()
    }

    pub(super) fn marks_token(&self) -> (Option<(AudienceId, u64)>, u64) {
        let personal = self
            .store
            .personal_audience()
            .map(|a| (a, self.store.chat_token(a)));
        (personal, self.store.seen_token())
    }

    pub(super) fn timeline_token(&mut self, a: AudienceId) -> Result<TimelineToken> {
        let writer = self.discord_me()?.map(|(id, _)| id);
        Ok(self.token(a, writer))
    }

    fn token(&self, a: AudienceId, writer: Option<u64>) -> TimelineToken {
        TimelineToken {
            chat: self.store.chat_token(a),
            head: self.directory().roster().body_hash(),
            writer,
        }
    }

    pub(super) fn directory(&self) -> Directory {
        Directory {
            local: self.local,
            trust: self.store.sync().expect("sync store").shared_trust(),
        }
    }

    fn problem(&self) -> Option<String> {
        self.store
            .maintenance_problem()
            .map(|e| e.to_string())
            .or_else(|| {
                self.worker
                    .stalled_chats()
                    .next()
                    .and_then(|a| self.worker.stalled_error(a))
                    .map(|e| format!("rebuild stalled: {e}"))
            })
            .or_else(|| self.work.problem())
    }

    /// Read just the signed setting, even if the member has many read marks.
    pub(super) fn discord_me(&mut self) -> Result<Option<(u64, i64)>, WindowReadError> {
        let Some(personal) = self.store.personal_audience() else {
            self.discord = None;
            return Ok(None);
        };
        let token = (
            personal,
            self.store.chat_token(personal),
            self.store.history_token(personal),
        );
        if let Some(choice) = &self.discord
            && choice.token == token
        {
            return Ok(choice.value);
        }
        let read = |s: &mut Self| {
            s.window_page::<PersonalFeature>(
                personal,
                Some(DISCORD_ME.as_bytes()),
                WindowPart::Newest,
                1,
            )
        };
        let mut result = read(self);
        // A withdrawal has already folded the remaining choices. A rebuild
        // instead leaves the choice unknown, without hiding any channels.
        if matches!(result, Err(WindowReadError::StoreIntegrity(_)))
            && matches!(
                self.worker
                    .chat_status(&self.store, personal)
                    .map_err(|e| WindowReadError::Store(e.to_string()))?,
                ChatStatus::Ready { .. }
            )
        {
            result = read(self);
        }
        let page = match result {
            Ok((page, true)) if matches!(page.status, ChatStatus::Ready { .. }) => page,
            Ok(_) | Err(WindowReadError::StoreIntegrity(_)) => return Ok(None),
            Err(error @ WindowReadError::Store(_)) => return Err(error),
        };
        let value = if let Some(WindowRow::Item {
            view,
            entry: Some(entry),
            ..
        }) = page.rows.first()
        {
            let payload: PersonalPayload = lalia_proto::wire::decode(&view.data)
                .map_err(|e| WindowReadError::Store(e.to_string()))?;
            let Setting::DiscordMe(writer) = payload.setting else {
                return Err(WindowReadError::Store(
                    "unexpected Discord writer setting".into(),
                ));
            };
            // A losing choice can arrive after a post, even though the
            // winner was in force when the post arrived.
            let primary = self
                .store
                .entry_content(personal, PersonalFeature::LABEL, *entry)
                .map_err(|e| WindowReadError::Store(e.to_string()))?;
            writer.zip(primary).map(|(id, (nr, _))| (id.get(), nr))
        } else {
            None
        };
        self.discord = Some(discord::Choice { token, value });
        Ok(value)
    }

    fn chat_list(&mut self, ask: &impl Fn(AudienceId) -> Ask) -> Result<ChatList> {
        let discord_me = self.discord_me()?;
        let read = self.store.sync()?;
        let directory = self.directory();
        let pending = read.channels_to_fetch()?;
        let first_sync = if pending.is_empty() {
            None
        } else {
            let (done, total) = self.channel_progress(|a| Ok(!pending.contains(&a)))?;
            let waiting = !self.devices.routes.keys().any(|&peer| {
                pending
                    .iter()
                    .any(|&a| read.trust().session(peer, a) == trust::SyncScope::Full)
            });
            Some(FirstSync {
                done: u32::try_from(done)?,
                total: u32::try_from(total)?,
                waiting,
            })
        };
        let mut list = ChatList {
            waiting_for_marks: read.waiting_for_marks()?,
            first_sync,
            discord_me: discord_me.map(|(id, _)| id),
            damaged: read.damaged_chats()?,
            channel_alert: self.store.alert_of_channels()?,
            ..ChatList::default()
        };
        for &a in self.store.listed_chats() {
            let (status, summary) = self.worker.chat_summary(&self.store, a)?;
            let ready = matches!(status, ChatStatus::Ready { .. });
            let newest_message = if ready {
                self.store.newest_message(a)?
            } else {
                None
            };
            list.channels.push(Channel {
                audience_id: a,
                newest_message,
                empty: ready
                    && newest_message.is_none()
                    && !pending.contains(&a)
                    && read.untouched(a)?,
                kind: audience_kind_of(a)
                    .chat_screen()
                    .context("invalid listed chat")?,
                name: directory.chat_name(a),
                person: directory.person(a),
                archived: a.is_channel_id() && read.trust().roster().audience_archived(a),
                status,
                unread: self.unread(
                    a,
                    summary.unread,
                    ask(a),
                    summary.alert.or(list.channel_alert) == Some(AlertLevel::Mentions),
                    discord_me,
                )?,
                summary,
                unconfirmed: read.unconfirmed(a)?,
                unconfirmed_at_leave: if a.is_group_dm_id()
                    && let Some(owner) = read.trust().roster().device_owner(self.local)
                {
                    read.receipt(a, &leave_request(a, owner))?
                        .map(|r| r.unconfirmed)
                } else {
                    None
                },
            });
        }
        for a in self
            .store
            .listed_chats()
            .iter()
            .copied()
            .chain(self.store.personal_audience())
        {
            if a.is_dm_or_personal() && read.trust().rights(self.local, a).writes {
                list.pending_readers
                    .extend(read.readers(a)?.waiting.into_iter().map(|d| (a, d)));
            }
            let mut cursor = None;
            loop {
                let page = read.waiting(a, cursor)?;
                let Some(last) = page.last() else { break };
                cursor = Some((last.signer, last.peer));
                list.waiting.extend(page.into_iter().map(|w| (a, w.peer)));
            }
        }
        Ok(list)
    }
}
