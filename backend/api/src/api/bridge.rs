//! The Discord bridge's own device, for doc/design/bridge.md. What a message
//! keeps of Discord is signed beside its text, see bridge-origin.md.
use super::*;
use lalia_node::origin::{Changing, File, FileCopy, Fixed, Origin};
use lalia_node::service::BridgeLine;
pub use lalia_node::service_client::News;
use lalia_node::service_client::{
    AskError, PATIENCE, Reply, SAYS_REMOVED, ServiceClient, Unanswered,
};
use lalia_node::sync::files::LeftFiles;
use lalia_node::sync::profile::Mirror as ChannelWish;
use lalia_node::{
    ChatAuthorId, ChatItemData, ChatRefuse, EventId, ItemRowView, ItemStatus, WindowCursor,
    WindowPart, WindowRow, blake3_hash, decode_cbor, good_channel_name,
};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The Lalia channel of a Discord channel. Whoever knows both ids finds it.
pub(crate) fn mirrored(network: NetworkId, discord: u64) -> AudienceId {
    lalia_node::mirrored_channel(network, discord)
}

/// Make a throw-away network in `dir`. The founder `service` signs members
/// and channels, `person` is the first device of a separate member `name`,
/// and `bridge` writes. Can be repeated when it was interrupted.
#[frb(ignore)]
pub fn found_trial(dir: &str, name: &str) -> Result<(), ApiError> {
    let path = |part: &str| format!("{dir}/{part}");
    let service = Profile::peer(path("service").into())?.create("Trial service".into(), true)?;
    let done = || {
        let join = export_join(service.session_id)?;
        let request = prepare_join(path("person"), name.to_owned(), None, join.clone())?;
        let person = admit_member_device(service.session_id, request)?;
        let request = prepare_join(path("bridge"), "Discord".to_owned(), None, join)?;
        let bridge = admit_bridge(service.session_id, &request)?;
        for (part, join) in [("person", person), ("bridge", bridge)] {
            let profile = Profile::peer(path(part).into())?;
            close_session(profile.join(&join, None, true)?.session_id)?;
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
    let device = DeviceId::from_bytes(parse_hex32("device_id", &request.device_id_hex)?);
    let key = X25519Public::from_bytes(parse_hex32("enc_pub", &request.enc_pub_hex)?);
    let roster = runtime().block_on(rt.administer(Admin::Bridge(device, key)))?;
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
        /// Exactly as the writer wrote it.
        text: String,
        origin: Box<Origin>,
        reply_to: Option<BridgeTarget>,
        /// Old history: shown, and never unread.
        quiet: bool,
    },
}

#[frb(ignore)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeTarget {
    Discord(u64),
    Lalia(MessageRef),
}

/// Only what can go to Discord. Neither attachment references nor the
/// answered message's text cross the pipe.
#[frb(ignore)]
#[derive(Debug, PartialEq, Eq)]
pub struct PersonPost {
    pub channel: u64,
    pub key: MessageRef,
    pub place: i64,
    pub name: String,
    pub text: String,
    pub deleted: bool,
    pub files: usize,
    pub poll: bool,
    pub newer: bool,
    pub reply: Option<BridgeTarget>,
    pub thread: Option<u64>,
    pub answering: String,
}

#[frb(ignore)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirroredRow {
    pub time_ms: i64,
    pub reply: MirroredReply,
    pub text: String,
    pub edited: bool,
    pub deleted: bool,
    pub origin: Option<Box<Origin>>,
}

#[frb(ignore)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirroredReply {
    None,
    /// It names a message that Lalia does not have, now or ever.
    Unavailable,
    /// The time of the message that it answers.
    To(i64),
}

/// Where people sign in. A rehearsal is built with another address.
const SIGN_IN: &str = match option_env!("LALIA_SIGN_IN") {
    Some(address) => address,
    None => "https://auth.wilk.dev",
};

/// The service at sign-in.
#[frb(ignore)]
pub fn sign_in_service() -> Result<ServiceClient, String> {
    ServiceClient::new(SIGN_IN, PATIENCE).map_err(|e| e.to_string())
}

const NOT_OURS: &str = "This folder has a throw-away network. Take another one.";

fn trial(dir: &str) -> Result<bool, ApiError> {
    let there = Path::new(dir).join("service").try_exists();
    there.map_err(|e| ApiError::Other(e.to_string()))
}

/// Make the keys of a bridge in `dir`, once, and say the line for the holder of
/// the network's key. It has nothing secret.
#[frb(ignore)]
pub fn prepare_bridge(dir: &str) -> Result<String, ApiError> {
    if trial(dir)? {
        return Err(ApiError::Other(NOT_OURS.into()));
    }
    let (device, key) = Profile::peer(format!("{dir}/bridge").into())?.bridge()?;
    Ok(BridgeLine::Bridge(device, key).to_string())
}

/// The network of `line` has let this bridge in: take its roster. Can be
/// repeated.
#[frb(ignore)]
pub fn join_bridge(
    dir: &str,
    line: &str,
    service: &ServiceClient,
    local_only: bool,
) -> Result<(), String> {
    let text = |e: ApiError| e.to_string();
    if trial(dir).map_err(text)? {
        return Err(NOT_OURS.into());
    }
    let Some(BridgeLine::Network(network, signer)) = BridgeLine::read(line) else {
        return Err("This is not the whole line that founder.mjs printed.".into());
    };
    let profile = Profile::peer(format!("{dir}/bridge").into()).map_err(text)?;
    if !profile.is_prepared() {
        return Err("Run `lalia-bridge prepare` first.".into());
    }
    let join = offered(&profile, network, signer, service)?;
    let session = profile.join(&join, None, local_only).map_err(text)?;
    close_session(session.session_id)
}

const NO_BRIDGE: &str = "The keys in this folder are not those of a bridge. Take another folder.";

/// The newest roster, for a bridge that has none. Its signature is checked by
/// whoever joins with it.
fn offered(
    profile: &Profile,
    network: NetworkId,
    signer: DeviceId,
    service: &ServiceClient,
) -> Result<Join, String> {
    let request = profile.asks(network).map_err(|e| e.to_string())?;
    let reply = runtime().block_on(service.post("read", &request));
    let Reply { refused, roster } = reply.map_err(|e| e.to_string())?;
    let host = service.host();
    match (refused.as_deref(), roster) {
        // Its keys would be a person's, and the bridge would write as that one.
        (None, Some(roster)) if !profile.is_bridge_in(&roster) => Err(NO_BRIDGE.into()),
        (None, Some(roster)) => Ok(Join {
            network_id_hex: hex::encode(network.as_bytes()),
            service_signer_hex: hex::encode(signer.as_bytes()),
            default_chat_id_hex: hex::encode(lalia_node::service::general(network).as_bytes()),
            roster_cbor: roster.as_bytes().to_vec(),
        }),
        (Some("device_unknown"), _) => Err(format!(
            "The service does not know this bridge. Either the service at {host} is an older one \
             again and has to be deployed, or this line belongs to another network, or \
             founder.mjs did not finish."
        )),
        (Some("device_removed"), _) => Err(SAYS_REMOVED.into()),
        (Some(word), _) => Err(format!("The service refused this ({word}).")),
        (None, None) => Err(Unanswered::Unexpected(host.into()).to_string()),
    }
}

/// The word for no answer, beside those of the service.
const UNREACHABLE: &str = "unreachable";

/// What Discord calls a channel now.
#[frb(ignore)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wished {
    pub channel: u64,
    pub name: String,
    /// The name in Lalia that is changed, none for a new channel.
    pub now: Option<String>,
}

/// Why a channel is not as it was wished.
#[frb(ignore)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Left {
    /// Somebody in Lalia was faster, and it has this name.
    Named(String),
    /// Lalia has no room for it, or not for so much longer a name.
    Full,
    /// A channel of people has its ID.
    Taken,
    /// Lalia takes no such name.
    Name,
}

#[frb(ignore)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answered {
    /// Those that are not as wished. All others are.
    Asked(Vec<(u64, Left)>),
    /// Nothing is known, and the word for why. The wishes stay.
    Later(String),
}

/// Who signs the roster.
enum Service {
    /// A profile in the folder of a trial, which is open here.
    Trial(u64),
    Real(ServiceClient),
}

/// Every network has a channel. An empty list was not read, and says why.
fn channels(node: &Node) -> Result<Vec<(AudienceId, String)>, String> {
    let read = node
        .channels(&[], |_| Default::default())
        .map_err(|e| e.to_string())?;
    if read.list.channels.is_empty() {
        return Err(read.problem.unwrap_or("no channel is listed".into()));
    }
    let channels = read.list.channels.into_iter();
    Ok(channels.map(|c| (c.audience_id, c.name)).collect())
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

/// Whether a refusal is about the content of this one message, so that the
/// bridge may go on, or stops it. Skipping one unseen would lose messages, so
/// each new refusal has to be decided here.
fn refused(why: ChatRefuse) -> Written {
    match why {
        ChatRefuse::TargetMissing
        | ChatRefuse::Deleted
        | ChatRefuse::NotCreator
        | ChatRefuse::NotABridge
        | ChatRefuse::Newer
        | ChatRefuse::Changed
        | ChatRefuse::BadPoll
        | ChatRefuse::NotPoll
        | ChatRefuse::NewerPoll
        | ChatRefuse::PollClosed
        | ChatRefuse::BadVote
        | ChatRefuse::Reaction
        | ChatRefuse::EncodeFailed => Written::Refused(why.to_string()),
    }
}

/// Stands in Lalia for a message that it cannot take.
const ODD: &str = "[a message that Lalia cannot show]";

/// In the bridge's own store: it has all that the bridge wrote.
const BACK: &[u8] = b"own messages are here";

/// Why the program ends, and what its next start says too.
const REMOVED: &str = "This bridge was removed. Its messages stay in Lalia.";
const NOT_BACK: &str = "The bridge does not have its own messages yet.";

/// Of each file by Discord's ID what was found, or why it is not taken.
pub type LookedAt = Vec<(u64, Result<(LeftFiles, FileCopy), &'static str>)>;

const OF_ANOTHER: &str = "the message does not have it";
const NOT_NAMED: &str = "it is not the file that the message names";

/// The message names no other file for this ID of Discord's.
fn is_named(copies: &[FileCopy], copy: &FileCopy) -> bool {
    let mut named = copies.iter().filter(|c| c.id == copy.id);
    named.all(|c| c.hash == copy.hash)
}

/// Give the file from where it lies, if it is whole. The caller knows that it is
/// as it was saved. That says nothing about a download that stopped, so one of
/// another size than Discord's must be a whole picture.
async fn leave_whole(
    node: &Node,
    file: &File,
    path: &Path,
) -> Result<Result<(LeftFiles, FileCopy), &'static str>, String> {
    let listed = file.size;
    // Its size, and the shape of a whole picture if the size is another.
    let look = move |mut opened: std::fs::File| {
        let size = opened.metadata()?.len();
        if size == listed {
            return Ok(Some((size, None)));
        }
        let mut bytes = Vec::new();
        if size <= lalia_pictures::MAX_BYTES {
            opened.read_to_end(&mut bytes)?;
        }
        let whole = lalia_pictures::is_whole(&bytes);
        Ok(whole.then(|| (size, lalia_pictures::shape(&bytes))))
    };
    let looked = node.look_at_file(path.to_owned(), look).await;
    let Some((size, shape)) = looked.map_err(|e| e.to_string())? else {
        return Ok(Err("it has another size, and is no whole picture"));
    };
    let left = node.leave_files(vec![path.to_owned()]).await;
    let left = left.map_err(|e| e.to_string())?;
    let Some(given) = left.files.first().and_then(Option::as_ref) else {
        return Ok(Err("it cannot be given from its place"));
    };
    if given.size != size {
        return Err("the file changes now".into());
    }
    let shape = shape.map(|s| (s.width, s.height));
    let shape = shape.filter(|&own| file.width.zip(file.height) != Some(own));
    let (width, height) = shape.unzip();
    let copy = FileCopy {
        id: file.id,
        hash: given.hash,
        size,
        width,
        height,
    };
    Ok(Ok((left, copy)))
}

#[frb(ignore)]
pub struct Mirror {
    session_id: u64,
    service: Service,
    rt: Arc<SessionRuntime>,
    events: [u8; 32],
    /// The service gave no roster at this start, and the word for why.
    unasked: Option<String>,
}

impl Mirror {
    /// The longest name that a channel may have.
    pub const NAME_BYTES: usize = lalia_node::roster::MAX_CHANNEL_NAME_BYTES;

    /// Open the bridge in `dir`: of a trial, together with its service, or one
    /// that a real network has let in.
    pub fn open(dir: &str) -> Result<Self, ApiError> {
        if !trial(dir)? {
            let service = sign_in_service().map_err(ApiError::Other)?;
            return Self::open_real(dir, service, false);
        }
        let profile = Profile::peer(format!("{dir}/bridge").into())?;
        let events = profile.bridge_key().ok_or(ApiError::ProfileNotJoined)?;
        let service = Profile::peer(format!("{dir}/service").into())?;
        let service = service.reopen_alone()?.session_id;
        let bridge = if profile.is_lost() {
            export_join(service).and_then(|join| profile.join(&join, None, true))
        } else {
            profile.reopen(true)
        };
        let session_id = match bridge {
            Ok(bridge) => bridge.session_id,
            Err(error) => {
                close_session(service)?;
                return Err(error);
            }
        };
        let mirror = Self {
            session_id,
            service: Service::Trial(service),
            rt: get_session(session_id)?,
            events,
            unasked: None,
        };
        // A crash can come after the service signed and before the bridge has it.
        mirror.look()?;
        mirror.is_back().map_err(ApiError::Other)?;
        Ok(mirror)
    }

    /// Only a bridge that lost its store needs an answer of the service. Any
    /// other goes on with the roster that it has.
    pub fn open_real(
        dir: &str,
        service: ServiceClient,
        local_only: bool,
    ) -> Result<Self, ApiError> {
        let profile = Profile::peer(format!("{dir}/bridge").into())?;
        let events = profile.bridge_key().ok_or(ApiError::ProfileNotJoined)?;
        let session = if profile.is_lost() {
            let (network, signer) = profile.network().ok_or(ApiError::ProfileNotJoined)?;
            let join = offered(&profile, network, signer, &service).map_err(ApiError::Other)?;
            profile.join(&join, None, local_only)?
        } else {
            profile.reopen(local_only)?
        };
        let mut mirror = Self {
            session_id: session.session_id,
            service: Service::Real(service.clone()),
            rt: get_session(session.session_id)?,
            events,
            unasked: None,
        };
        let asked = runtime().block_on(mirror.rt.node.ask_service(&service, Ask::Read));
        let end = match asked {
            Ok(None) => None,
            Ok(Some(word)) if word == "device_removed" => Some(SAYS_REMOVED.to_owned()),
            Ok(Some(word)) => {
                mirror.unasked = Some(word);
                None
            }
            Err(AskError::Unanswered(_)) => {
                mirror.unasked = Some(UNREACHABLE.to_owned());
                None
            }
            Err(AskError::Here(error)) => Some(ApiError::from(error).to_string()),
        };
        // A signed removal says more than the word.
        let end = match mirror.is_removed() {
            Ok(true) => Some(REMOVED.to_owned()),
            Ok(false) => end,
            Err(error) => Some(error),
        };
        let end = end.or_else(|| mirror.is_back().err());
        if let Some(end) = end {
            mirror.close()?;
            return Err(ApiError::Other(end));
        }
        Ok(mirror)
    }

    /// The word for why the service gave no roster at this start.
    pub fn unasked(&self) -> Option<&str> {
        self.unasked.as_deref()
    }

    /// In a trial people rename channels at its service, so look there.
    fn look(&self) -> Result<(), ApiError> {
        if let Service::Trial(service) = self.service {
            self.adopt(&get_session(service)?.node.export_roster()?)?;
        }
        Ok(())
    }

    /// See [`Node::watch_service`].
    pub fn watch<T: FnMut(News) + Send + 'static>(
        &self,
        tell: T,
    ) -> Result<impl Future<Output = ()> + Send + use<T>, String> {
        let service = match &self.service {
            Service::Trial(_) => None,
            Service::Real(service) => Some(service.clone()),
        };
        let watch = self.rt.node.clone().watch_service(service, tell);
        watch.map_err(|e| e.to_string())
    }

    /// Whether this store has all that the bridge ever wrote. A new one says so
    /// before its first channel, and it is kept. A lost store loses it too.
    fn is_back(&self) -> Result<bool, String> {
        let node = &self.rt.node;
        if self.saved_mark()?.is_some() {
            return Ok(true);
        }
        let back = node.own_entries_back().map_err(|e| e.to_string())?;
        if back {
            let name = lalia_node::os_bytes::<16>().map_err(|e| e.to_string())?;
            self.save_mark(name, 0)?;
        }
        Ok(back)
    }

    fn save_mark(&self, name: [u8; 16], mark: u64) -> Result<(), String> {
        let saved = [BACK, &name, &mark.to_be_bytes()].concat();
        let save = self.rt.node.save_app_settings(saved, false);
        runtime().block_on(save).map_err(|e| e.to_string())
    }

    /// What only this store has, once it is back: its name and its last mark. One
    /// that was lost and came back has another name, and in an older copy the mark
    /// is lower than in the notes of whoever set it.
    pub fn store(&self) -> Result<([u8; 16], u64), String> {
        self.saved_mark()?.ok_or_else(|| NOT_BACK.into())
    }

    fn saved_mark(&self) -> Result<Option<([u8; 16], u64)>, String> {
        let saved = self.rt.node.load_app_settings();
        let saved = saved.map_err(|e| e.to_string())?;
        let saved = saved.as_deref().and_then(|all| all.strip_prefix(BACK));
        // One from before there were names counts as back, without one.
        Ok(saved.map(|saved| {
            let (name, mark) = saved.split_at_checked(16).unwrap_or_default();
            let mark = mark.try_into().map(u64::from_be_bytes);
            (name.try_into().unwrap_or_default(), mark.unwrap_or(0))
        }))
    }

    /// All that was written before this is saved, and so is the mark after it.
    pub fn mark(&self, mark: u64) -> Result<(), String> {
        let (name, _) = self.store()?;
        self.save_mark(name, mark)
    }

    /// Since when the messages of this channel count as unread, if any does.
    pub fn first_counted(&self, channel: u64) -> Result<Option<i64>, String> {
        if self.called(channel)?.is_none() {
            return Ok(None);
        }
        let chat = mirrored(self.rt.network_id, channel);
        // Not before all rows are here. No message has the ID 0.
        self.row(chat, self.message(chat, 0))?;
        let first = self.rt.node.first_counted(chat, ChatFeature::LABEL);
        first.map_err(|e| e.to_string())
    }

    /// The roster lists this device, and it is not active any more. That stays.
    fn is_removed(&self) -> Result<bool, String> {
        let trust = self.rt.node.trust().map_err(|e| e.to_string())?;
        Ok(!trust.roster().is_device_active(self.rt.node.device_id()))
    }

    /// Wait until somebody removed this bridge, and say so. Nothing else ends
    /// this, but a store that fails.
    pub fn removed(&self) -> impl Future<Output = String> + '_ {
        let mut state = self.rt.node.watch_state();
        async move {
            loop {
                state.borrow_and_update();
                match self.is_removed() {
                    Ok(false) => {}
                    Ok(true) => return REMOVED.into(),
                    Err(error) => return error,
                }
                if let Err(error) = state.changed().await {
                    return error.to_string();
                }
            }
        }
    }

    /// Wait until another device gave back what this one wrote. False if
    /// `ended` came first. A removed bridge gets nothing back.
    pub fn back(&self, ended: impl Future) -> Result<bool, String> {
        // Not `pin!`: the generator of the bindings cannot read what it expands to.
        let mut ended = Box::pin(ended);
        let mut removed = Box::pin(self.removed());
        let progress = self.rt.node.watch_progress();
        let mut progress = progress.map_err(|e| e.to_string())?;
        loop {
            progress.borrow_and_update();
            if self.is_back()? {
                return Ok(true);
            }
            let changed = runtime().block_on(async {
                tokio::select! {
                    _ = &mut ended => Ok(false),
                    why = &mut removed => Err(why),
                    changed = progress.changed() => {
                        changed.map(|()| true).map_err(|e| e.to_string())
                    }
                }
            });
            if !changed? {
                return Ok(false);
            }
        }
    }

    /// A store without its own messages would count again from the start, and a
    /// second copy uses the same numbers. bridge-import.md, "A lost bridge".
    pub fn may_write(&self) -> Result<(), String> {
        if self.is_removed()? {
            return Err(REMOVED.into());
        }
        if !self.is_back()? {
            return Err(NOT_BACK.into());
        }
        if self
            .rt
            .node
            .written_elsewhere()
            .map_err(|e| e.to_string())?
        {
            return Err(
                "Another copy of this bridge is writing. Stop it, then start again.".into(),
            );
        }
        Ok(())
    }

    fn adopt(&self, roster: &[u8]) -> Result<(), ApiError> {
        let roster = SignedEnvelope::from_bytes(roster)?;
        runtime()
            .block_on(self.rt.node.apply_roster(roster))
            .map_err(|e| ApiError::Other(e.to_string()))?;
        Ok(())
    }

    /// Have these channels in the signed roster, by these names: one question
    /// for all. None if `ended` came first.
    pub fn channels(
        &self,
        wishes: &[Wished],
        ended: impl Future,
    ) -> Result<Option<Answered>, String> {
        self.may_write()?;
        let asked = wishes.iter().map(|w| ChannelWish {
            discord: w.channel,
            from: w.now.clone(),
            to: w.name.clone(),
        });
        let asked = asked.collect();
        match &self.service {
            Service::Trial(service) => {
                let service = get_session(*service)?;
                let bridge = self.rt.node.device_id();
                let signed = runtime().block_on(service.administer(Admin::Mirror(bridge, asked)));
                let signed = signed.and_then(|roster| self.adopt(&roster));
                signed.map_err(|e| e.to_string())?;
            }
            Service::Real(service) => {
                let ask = Ask::Change(NetworkChange::Mirror { channels: asked });
                let asked = self.wait(async {
                    tokio::select! {
                        asked = self.rt.node.ask_service(service, ask) => Some(asked),
                        _ = ended => None,
                    }
                });
                match asked {
                    None => return Ok(None),
                    Some(Ok(None)) => {}
                    Some(Ok(Some(word))) => {
                        // A signed removal says more than the word.
                        if self.is_removed()? {
                            return Err(REMOVED.into());
                        }
                        if word == "device_removed" {
                            return Err(SAYS_REMOVED.into());
                        }
                        return Ok(Some(Answered::Later(word)));
                    }
                    Some(Err(AskError::Unanswered(_))) => {
                        return Ok(Some(Answered::Later(UNREACHABLE.into())));
                    }
                    Some(Err(AskError::Here(error))) => {
                        return Err(ApiError::from(error).to_string());
                    }
                }
            }
        }
        let trust = self.rt.node.trust().map_err(|e| e.to_string())?;
        let left = wishes.iter().filter_map(|w| {
            let id = mirrored(self.rt.network_id, w.channel);
            let left = match trust.roster().audience_initial_name(id) {
                Some(_) if !trust.roster().is_bridged(id) => Left::Taken,
                Some(name) if name == w.name => return None,
                Some(name) if w.now.as_deref() != Some(name) => Left::Named(name.to_owned()),
                _ if !good_channel_name(&w.name) => Left::Name,
                Some(_) | None => Left::Full,
            };
            Some((w.channel, left))
        });
        Ok(Some(Answered::Asked(left.collect())))
    }

    /// The same for one channel, with the other name as the answer.
    pub fn channel(
        &self,
        channel: u64,
        name: &str,
        now: Option<&str>,
    ) -> Result<Option<String>, ApiError> {
        let wished = Wished {
            channel,
            name: name.to_owned(),
            now: now.map(str::to_owned),
        };
        let asked = self.channels(&[wished], std::future::pending::<()>());
        let left = match asked.map_err(ApiError::Other)? {
            Some(Answered::Asked(left)) => left,
            Some(Answered::Later(why)) => return Err(ApiError::Other(why)),
            None => return Err(ApiError::Other("ended".into())),
        };
        match left.into_iter().next() {
            None => Ok(None),
            Some((_, Left::Named(name))) => Ok(Some(name)),
            Some((_, left)) => Err(ApiError::Other(format!("{left:?}"))),
        }
    }

    /// Every active device of a person, by the name of the person, with the code
    /// that the app shows for it.
    pub fn devices(&self) -> Result<Vec<(String, String)>, String> {
        let directory = self.rt.node.directory().map_err(|e| e.to_string())?;
        let active = directory.devices().filter(|&(.., active)| active);
        let mut all: Vec<_> = active
            .map(|(device, ..)| (directory.device_name(device), device_code(device)))
            .collect();
        all.sort_unstable();
        Ok(all)
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Beside everything else that this device does.
    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        runtime().spawn(work);
    }

    pub fn wait<T>(&self, next: impl Future<Output = T>) -> T {
        runtime().block_on(next)
    }

    /// What Lalia calls the channel now, whoever named it. None also for a
    /// channel of people that has its ID.
    pub fn called(&self, channel: u64) -> Result<Option<String>, String> {
        self.look().map_err(|e| e.to_string())?;
        let id = mirrored(self.rt.network_id, channel);
        let trust = self.rt.node.trust().map_err(|e| e.to_string())?;
        let roster = trust.roster();
        let name = roster.audience_initial_name(id);
        let ours = name.filter(|_| roster.is_bridged(id));
        Ok(ours.map(str::to_owned))
    }

    /// The names of all channels, the network's first one too.
    pub fn names(&self) -> Result<Vec<String>, String> {
        let list = channels(&self.rt.node)?;
        Ok(list.into_iter().map(|(_, name)| name).collect())
    }

    pub fn close(self) -> Result<(), String> {
        close_session(self.session_id)?;
        match self.service {
            Service::Trial(service) => close_session(service),
            Service::Real(_) => Ok(()),
        }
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
                    CommandOutcome::Refused(CommandRefusal::RecordTooLarge(_)) => Written::Odd,
                    CommandOutcome::Refused(CommandRefusal::Feature(why)) => refused(why),
                    CommandOutcome::Refused(reason) => Written::Refused(reason.to_string()),
                });
            }
        })
    }

    /// Make Lalia show the message as it is now. The same call may come again
    /// at any time, also after a crash at any point. True if only the line
    /// stands there that Lalia cannot show it.
    pub fn write(&self, m: &Mirrored, now_ms: i64) -> Result<bool, String> {
        self.may_write()?;
        let chat = mirrored(self.rt.network_id, m.channel);
        let target = self.message(chat, m.message);
        let Some((post, odd)) = self.posts(m, now_ms)? else {
            let gone = self.event(chat, "gone", m.message, 0);
            return match self.command(
                chat,
                gone,
                ChatCommand::Delete {
                    target,
                    for_good: false,
                },
            )? {
                // It was deleted on Discord before Lalia had it.
                Written::Now | Written::Before | Written::Missing => Ok(false),
                Written::Odd => Err("Lalia refuses to delete a message".into()),
                Written::Refused(reason) => Err(reason),
            };
        };
        // One message that cannot be read or does not fit must not stop those
        // after it. An older state of it stays.
        if let Some(post) = post
            && self.show(chat, m.message, post)?
        {
            return Ok(false);
        }
        if let Some(row) = self.row(chat, target)? {
            let shown = row.origin.map(|origin| origin.shown());
            return Ok(!row.deleted && shown.is_some_and(|shown| shown.writer.is_none()));
        }
        if self.show(chat, m.message, odd)? {
            return Ok(true);
        }
        Err("Lalia refuses even the line in place of a message".into())
    }

    /// Old messages of one channel, the oldest first. Those that are not here
    /// yet come in pages, as `doc/design/pages.md` has them, and each of the
    /// others as `write` does it. So the same call may come again too. The
    /// answer names those of which only the line stands there.
    pub fn write_page(&self, all: &[Mirrored], now_ms: i64) -> Result<Vec<u64>, String> {
        let mut lines = Vec::new();
        let (mut items, mut messages) = (Vec::new(), Vec::new());
        let Some(first) = all.first() else {
            return Ok(lines);
        };
        let chat = mirrored(self.rt.network_id, first.channel);
        for m in all {
            let old = matches!(m.state, MirroredState::There { quiet: true, .. });
            if !old || m.channel != first.channel {
                return Err("not old messages of one channel".into());
            }
            let target = self.message(chat, m.message);
            if self.row(chat, target)?.is_none() {
                let (post, odd) = self.posts(m, now_ms)?.ok_or("a deletion")?;
                if post.is_none() {
                    lines.push(m.message);
                }
                items.push((target.event_id, post.unwrap_or(odd)));
                messages.push(m);
            } else if self.write(m, now_ms)? {
                lines.push(m.message);
            }
        }
        while let Some(&first) = messages.first() {
            self.may_write()?;
            let written = self.rt.node.import::<ChatFeature>(chat, items.clone());
            let written = runtime().block_on(written).map_err(|e| e.to_string())?;
            let mut written = written.map_err(|why| why.to_string())?;
            if written == 0 {
                written = 1;
                if self.write(first, now_ms)? {
                    lines.push(first.message);
                }
            }
            items.drain(..written);
            messages.drain(..written);
        }
        Ok(lines)
    }

    /// What makes the message as it is now, if it can be read, and the line in
    /// its place. None if it is gone.
    fn posts(
        &self,
        m: &Mirrored,
        now_ms: i64,
    ) -> Result<Option<(Option<ChatCommand>, ChatCommand)>, String> {
        let MirroredState::There {
            text,
            origin,
            reply_to,
            quiet,
        } = &m.state
        else {
            return Ok(None);
        };
        // The core would sign its own time for a message from the future, and
        // that stays for ever.
        let time = sent_ms(m.message);
        if time > now_ms + 60_000 {
            return Err("The clock of this computer is behind Discord's.".into());
        }
        let chat = mirrored(self.rt.network_id, m.channel);
        let post = |text: &str, origin: Origin| ChatCommand::Mirror {
            text: text.to_owned(),
            origin: Box::new(origin),
            reply_to: reply_to.map(|parent| match parent {
                BridgeTarget::Discord(id) => self.message(chat, id),
                BridgeTarget::Lalia(key) => key,
            }),
            requested_ms: time,
            quiet: *quiet,
        };
        let odd = Origin {
            fixed: Fixed {
                id: m.message,
                thread: origin.fixed.thread,
                notice: Some(ODD.into()),
                ..Fixed::default()
            },
            now: Changing {
                title: origin.now.title.clone(),
                ..Changing::default()
            },
        };
        let readable = origin.fixed.writer.is_some();
        let whole = readable.then(|| post(text, (**origin).clone()));
        Ok(Some((whole, post("", odd))))
    }

    /// Write what is missing until Lalia shows this. False if it never can.
    fn show(&self, chat: AudienceId, message: u64, post: ChatCommand) -> Result<bool, String> {
        let target = self.message(chat, message);
        let ChatCommand::Mirror { text, origin, .. } = &post else {
            return Err("not a mirrored message".into());
        };
        let (text, mut now) = (text.clone(), origin.now.clone());
        now.fixed = origin.fixed.writer.map(|_| origin.fixed.clone());
        match self.command(chat, target.event_id, post)? {
            Written::Now | Written::Before => {}
            Written::Missing => return Err("the chat is not here".into()),
            Written::Odd => return Ok(false),
            Written::Refused(reason) => return Err(reason),
        }
        let row = self.row(chat, target)?.ok_or("a message is damaged")?;
        if row.deleted {
            return Ok(true);
        }
        let kept = row.origin.ok_or("a message has no origin")?;
        let now = Box::new(kept.next(now));
        if row.text == text && kept.now == *now {
            return Ok(true);
        }
        self.edit(chat, message, &text, now)
    }

    /// False if Lalia never takes this.
    fn edit(
        &self,
        chat: AudienceId,
        message: u64,
        text: &str,
        now: Box<Changing>,
    ) -> Result<bool, String> {
        let target = self.message(chat, message);
        // The same state can come back. Each time it needs an id of its own,
        // and a new store must find the same ones: take the first free one.
        let state = lalia_node::encode_cbor(&*now).map_err(|e| e.to_string())?;
        let state = [blake3_hash(text.as_bytes()), blake3_hash(&state)].concat();
        let state = hex::encode(blake3_hash(&state));
        let mut times = 0;
        loop {
            let event = self.event(chat, &format!("edit {state}"), message, times);
            match self.command(
                chat,
                event,
                ChatCommand::Edit {
                    target,
                    text: text.to_owned(),
                    link_preview: None,
                    origin: Some(now.clone()),
                    mentioned_member_ids: None,
                    base: None,
                },
            )? {
                Written::Now => return Ok(true),
                Written::Before => times += 1,
                Written::Missing => return Err("a message is damaged".into()),
                Written::Odd => return Ok(false),
                Written::Refused(reason) => return Err(reason),
            }
        }
    }

    /// Look at saved files of one message, by Discord's ID, and leave them where
    /// they are. Of several with the same ID the first counts that is whole, and is
    /// the one that the message names already, if it does.
    /// This waits for the disk, so other messages can be written meanwhile.
    /// None if one cannot be read now. Empty while Lalia does not have the
    /// message.
    pub fn look_at_files(
        &self,
        channel: u64,
        message: u64,
        saved: Vec<(u64, PathBuf)>,
    ) -> Result<impl Future<Output = Option<LookedAt>> + Send + use<>, String> {
        let (row, listed) = self.files_of(channel, message)?;
        let copies = row.and_then(|row| row.origin?.now.copies);
        let copies = copies.unwrap_or_default();
        let node = self.rt.node.clone();
        Ok(async move {
            let Some(listed) = listed else {
                return Some(LookedAt::new());
            };
            let mut looked = LookedAt::new();
            for (id, _) in &saved {
                if listed.iter().all(|file| file.id != *id) {
                    looked.push((*id, Err(OF_ANOTHER)));
                }
            }
            for file in &listed {
                let mut found = None;
                for (_, path) in saved.iter().filter(|(id, _)| *id == file.id) {
                    let left = leave_whole(&node, file, path).await.ok()?;
                    let is_it = matches!(&left, Ok((_, copy)) if is_named(&copies, copy));
                    found = Some(left);
                    if is_it {
                        break;
                    }
                }
                looked.extend(found.map(|found| (file.id, found)));
            }
            Some(looked)
        })
    }

    /// One edit names all files that are new. The answer says of each ID why it
    /// is not taken, if so.
    pub fn name_files(
        &self,
        channel: u64,
        message: u64,
        looked: LookedAt,
    ) -> Result<BTreeMap<u64, Option<&'static str>>, String> {
        self.may_write()?;
        // It may have changed while the disk was read.
        let (row, listed) = self.files_of(channel, message)?;
        let (Some(row), Some(listed)) = (row, listed) else {
            return Ok(BTreeMap::new());
        };
        let mut now = row.origin.map(|o| Box::new(o.now)).unwrap_or_default();
        let mut copies = now.copies.take().unwrap_or_default();
        let before = copies.len();
        let mut told = BTreeMap::new();
        // Until the edit is saved, nothing else says that they are needed.
        let mut held = Vec::new();
        for (id, found) in looked {
            let found = found.and_then(|(left, copy)| {
                if listed.iter().all(|file| file.id != id) {
                    return Err(OF_ANOTHER);
                }
                if !is_named(&copies, &copy) {
                    return Err(NOT_NAMED);
                }
                held.push(left);
                // Another copy of the same one is no reason for an edit.
                if copies.iter().all(|c| c.id != id) {
                    copies.push(copy);
                }
                Ok(())
            });
            told.insert(id, found.err());
        }
        let new: Vec<_> = copies[before..].iter().map(|c| c.id).collect();
        if !new.is_empty() {
            now.copies = Some(copies);
            let chat = mirrored(self.rt.network_id, channel);
            if !self.edit(chat, message, &row.text, now)? {
                let too_large = Some("Lalia does not take so large a message");
                told.extend(new.into_iter().map(|id| (id, too_large)));
            }
        }
        Ok(told)
    }

    /// The message and the files that it has on Discord, none if it is deleted.
    /// No list while Lalia does not have what it says.
    fn files_of(
        &self,
        channel: u64,
        message: u64,
    ) -> Result<(Option<MirroredRow>, Option<Vec<File>>), String> {
        let chat = mirrored(self.rt.network_id, channel);
        let row = self.row(chat, self.message(chat, message))?;
        let listed = row.as_ref().and_then(|row| {
            let shown = row.origin.as_ref().filter(|_| !row.deleted);
            match shown.map(|origin| origin.shown()) {
                None => Some(Vec::new()),
                Some(shown) => (shown.writer).map(|_| shown.files.unwrap_or_default()),
            }
        });
        Ok((row, listed))
    }

    /// One message as Lalia shows it, if it is there. While the chat is still
    /// being prepared nobody can say that it is not, so this waits.
    fn row(&self, chat: AudienceId, target: MessageRef) -> Result<Option<MirroredRow>, String> {
        let key = chat_item_key(target);
        let mut state = self.rt.node.watch_state();
        let window = loop {
            state.borrow_and_update();
            let window = self
                .rt
                .node
                .window_with_names::<ChatFeature>(chat, Some(&key), WindowPart::Newest, 1)
                .map_err(|e| e.to_string())?;
            if !window.page.rows.is_empty()
                || !matches!(window.page.status, ChatStatus::Preparing { .. })
            {
                break window;
            }
            let changed = runtime().block_on(state.changed());
            changed.map_err(|e| e.to_string())?;
        };
        match window.page.rows.into_iter().next() {
            None => whole(&window.page.status).map(|()| None),
            Some(WindowRow::Item { place, view, .. }) => mirrored_row(place, &view).map(Some),
            Some(_) => Err("a message is damaged".into()),
        }
    }

    /// Each row of a channel after the optional line, the newest first.
    fn walk(
        &self,
        channel: u64,
        since: Option<i64>,
        mut each: impl FnMut(WindowRow) -> Result<(), String>,
    ) -> Result<(), String> {
        let chat = mirrored(self.rt.network_id, channel);
        let mut before: Option<WindowCursor> = None;
        loop {
            let node = &self.rt.node;
            let page = node
                .window::<ChatFeature>(chat, before.as_ref(), MAX_WINDOW_PAGE_SIZE)
                .map_err(|e| e.to_string())?;
            whole(&page.status)?;
            for row in page.rows.into_iter().rev() {
                if let (Some(line), WindowRow::Item { place, .. }) = (since, &row)
                    && *place <= line
                {
                    return Ok(());
                }
                each(row)?;
            }
            before = page.older_cursor;
            if before.is_none() {
                return Ok(());
            }
        }
    }

    pub fn watch_rows(&self) -> tokio::sync::watch::Receiver<u64> {
        self.rt.node.watch_state()
    }

    pub fn revision(&self, channel: u64) -> Result<TimelineToken, String> {
        let chat = mirrored(self.rt.network_id, channel);
        self.rt.node.timeline_token(chat).map_err(|e| e.to_string())
    }

    /// An erased post has no row in `people` any more, like one that has not
    /// come back into a new store. Only this tells them apart.
    pub fn erased(&self, channel: u64, key: MessageRef) -> Result<bool, String> {
        let chat = mirrored(self.rt.network_id, channel);
        self.rt.node.erased(chat, key).map_err(|e| e.to_string())
    }

    /// Only members of this mirrored channel, oldest first. The line excludes
    /// the post at that very place. While the store fills again the channel
    /// itself may be absent. No rows then, and no implied withdrawals.
    pub fn people(&self, channel: u64, since: i64) -> Result<Vec<PersonPost>, String> {
        if self.called(channel)?.is_none() {
            return Ok(Vec::new());
        }
        let chat = mirrored(self.rt.network_id, channel);
        self.row(chat, self.message(chat, 0))?;
        let node = &self.rt.node;
        let names = node.directory().map_err(|e| e.to_string())?;
        let name = |member| names.member_name(member).unwrap_or("Lalia").to_owned();
        let mut rows = Vec::new();
        self.walk(channel, Some(since), |row| {
            let WindowRow::Item {
                item_key,
                place,
                view,
                author,
                ..
            } = row
            else {
                return Ok(());
            };
            let Some(ChatAuthorId::Member(member)) = author else {
                return Ok(());
            };
            let data: ChatItemData = decode_cbor(&view.data).map_err(|e| e.to_string())?;
            if data.origin.is_some() || data.author != ChatAuthorId::Member(member) {
                return Ok(());
            }
            let mut post = PersonPost {
                channel,
                key: decode_chat_item_key(&item_key).ok_or("bad message key")?,
                place,
                name: name(member),
                text: view.text.unwrap_or_default(),
                deleted: view.status == ItemStatus::Deleted,
                files: data.files.len(),
                poll: data.poll.is_some(),
                newer: data.newer,
                reply: None,
                thread: None,
                answering: String::new(),
            };
            if let Some(key) = view.after {
                post.reply = Some(BridgeTarget::Lalia(
                    decode_chat_item_key(&key).ok_or("bad reply key")?,
                ));
                // A parent can be much older than the line.
                let parent = node
                    .window_with_names::<ChatFeature>(chat, Some(&key), WindowPart::Newest, 1)
                    .map_err(|e| e.to_string())?;
                if let Some(WindowRow::Item { view, .. }) = parent.page.rows.into_iter().next()
                    && view.status == ItemStatus::Shown
                {
                    let data: ChatItemData = decode_cbor(&view.data).map_err(|e| e.to_string())?;
                    if let Some(origin) = data.origin {
                        let shown = origin.shown();
                        post.reply = Some(BridgeTarget::Discord(origin.fixed.id));
                        post.thread = shown.thread;
                        post.answering = shown.name.unwrap_or_default();
                    } else if let ChatAuthorId::Member(writer) = data.author {
                        post.answering = names.member_name(writer).unwrap_or_default().to_owned();
                    }
                }
            }
            rows.push(post);
            Ok(())
        })?;
        rows.reverse();
        Ok(rows)
    }

    /// The messages of the bridge that Lalia shows in this channel, by Discord's
    /// ID, each with its thread, and whether it is only a line in its place.
    /// None of them if the channel is not here.
    pub fn kept(&self, channel: u64) -> Result<Vec<(u64, Option<u64>, bool)>, String> {
        let mut kept = Vec::new();
        if self.called(channel)?.is_none() {
            return Ok(kept);
        }
        // Not before all rows are here. No message has the ID 0.
        let chat = mirrored(self.rt.network_id, channel);
        self.row(chat, self.message(chat, 0))?;
        self.walk(channel, None, |row| {
            // Of a damaged one nobody can say what it was.
            if let WindowRow::Item { view, author, .. } = row
                && matches!(author, Some(ChatAuthorId::Device(_)))
                && view.status != ItemStatus::Deleted
            {
                let data: ChatItemData = decode_cbor(&view.data).map_err(|e| e.to_string())?;
                kept.extend(data.origin.map(|o| {
                    // It may have become readable since it was written.
                    let shown = o.shown();
                    // By its words, as the bridge's notes count: it can have a writer.
                    let line = shown.notice.is_some_and(|n| n.contains(ODD));
                    (o.fixed.id, shown.thread, line)
                }));
            }
            Ok(())
        })?;
        Ok(kept)
    }

    /// What Lalia shows of a mirrored channel, oldest first. Refused while it
    /// shows only a part.
    pub fn rows(&self, channel: u64) -> Result<Vec<MirroredRow>, String> {
        let mut rows = Vec::new();
        let mut places = BTreeMap::new();
        self.walk(channel, None, |row| {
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
            Ok(())
        })?;
        let rows = rows.into_iter().rev().map(|(parent, row)| {
            let reply = match parent.map(|key| places.get(&key)) {
                None => MirroredReply::None,
                Some(None) => MirroredReply::Unavailable,
                Some(Some(place)) => MirroredReply::To(*place),
            };
            MirroredRow { reply, ..row }
        });
        Ok(rows.collect())
    }
}

fn whole(status: &ChatStatus) -> Result<(), String> {
    match status {
        ChatStatus::Ready { .. } => Ok(()),
        ChatStatus::Denied => Err("the chat is not here".into()),
        ChatStatus::Preparing { .. } => Err("the chat is still being prepared".into()),
        ChatStatus::Stalled { error, .. } => Err(format!("the chat cannot be prepared: {error}")),
    }
}

fn mirrored_row(place: i64, view: &ItemRowView) -> Result<MirroredRow, String> {
    let data: ChatItemData = decode_cbor(&view.data).map_err(|e| e.to_string())?;
    Ok(MirroredRow {
        time_ms: place,
        reply: MirroredReply::None,
        text: view.text.clone().unwrap_or_default(),
        edited: data.edited,
        deleted: view.status == ItemStatus::Deleted,
        origin: data.origin,
    })
}
