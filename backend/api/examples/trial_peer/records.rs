//! Fixed synthetic records for the local-only compatibility trial.
use super::*;
use lalia_api::api::search::*;
use lalia_contract::{
    CommandContext, CommandTarget, DecideResult, FeatureDef, ItemAim, ItemEntry, ItemRowView,
};
use lalia_node::sync::{app_writer::AppAction, readers::ReaderKind};
use lalia_node::{
    AppFeature, AppItem, AudienceId, CommandOutcome, CommandRequest, MemberId, NetworkId,
    derive_personal_replica_id,
};
use lalia_proto::app::{Body, Cause, Operation, Root};
use lalia_proto::chat::AuthorId;
use lalia_proto::seal::entry_envelope_hash;
use lalia_proto::sync_gate::{DOMAIN_ENTRY, EncryptedEntryBody};
use lalia_proto::wire::SignedEnvelope;

// Like the later writer in sync_peers, sign through the command transaction.
struct Later<const TAG: u32>;
impl<const TAG: u32> FeatureDef for Later<TAG> {
    type State = AppItem;
    type Decoded = ();
    type Command = Vec<u8>;
    type Refuse = &'static str;
    const LABEL: FeatureLabel = FeatureLabel::from_tag(TAG);
    const VIEW_VERSION: u32 = AppFeature::VIEW_VERSION;
    const COUNTS_CREATES: bool = false;
    fn aim(p: &[u8]) -> (ItemAim, i64, ()) {
        AppFeature::aim(p)
    }
    fn start(e: Option<&ItemEntry<'_>>) -> Option<AppItem> {
        AppFeature::start(e)
    }
    fn add(s: &mut AppItem, e: &ItemEntry<'_>) {
        AppFeature::add(s, e)
    }
    fn show(s: &AppItem, a: Option<AuthorId>) -> ItemRowView {
        AppFeature::show(s, a)
    }
    fn command_op(_: &Vec<u8>) -> &'static str {
        "later"
    }
    fn command_target(_: &Vec<u8>) -> CommandTarget {
        CommandTarget::New {
            draft_scope: vec![],
        }
    }
    fn requested_time_ms(p: &Vec<u8>) -> Option<i64> {
        Some(Self::aim(p).1)
    }
    fn command_fingerprint(p: &Vec<u8>) -> std::result::Result<Vec<u8>, Self::Refuse> {
        Ok(p.clone())
    }
    fn decide(
        _: Option<&AppItem>,
        _: Option<&AppItem>,
        _: &CommandContext<'_>,
        p: &Vec<u8>,
    ) -> DecideResult<Self::Refuse> {
        DecideResult::Write(p.clone())
    }
}

#[derive(Default)]
pub(super) struct Trial {
    ids: Option<(NetworkId, AudienceId, String)>,
    search: u64,
}

fn bytes(s: &str) -> [u8; 32] {
    hex::decode(s).unwrap().try_into().unwrap()
}

fn fresh<R: std::fmt::Debug>(outcome: CommandOutcome<R>) {
    let CommandOutcome::Done { replayed, .. } = outcome else {
        panic!("{outcome:?}");
    };
    assert!(!replayed);
}

impl Trial {
    pub(super) fn open(s: &SessionOpenDto) -> Self {
        let network = NetworkId::from_bytes(bytes(&s.network_id_hex));
        let member = MemberId::from_bytes(bytes(&s.member_id_hex));
        let personal = hex::encode(derive_personal_replica_id(network, member).as_bytes());
        let chat = AudienceId::from_bytes(bytes(&s.default_chat_id_hex));
        Self {
            ids: Some((network, chat, personal)),
            search: 0,
        }
    }

    pub(super) fn run(&mut self, id: u64, args: &[&str]) -> Result<String> {
        let (network, chat, personal) = self.ids.clone().unwrap();
        let node = session_node(id)?;
        let package = [[7; 32].as_slice(), b"picnic"].concat();
        let data = b"opaqueplum";
        let grant = || {
            node.watch_access()
                .unwrap()
                .grant_app(chat, package.clone(), 3)
                .unwrap()
        };
        match args {
            ["notify"] => {
                return Peer::committed(do_set_alert(
                    id,
                    personal,
                    Some(hex::encode(chat.as_bytes())),
                    "all".into(),
                    Some(AlertLevelDto::Everything),
                ));
            }
            ["find", word] => {
                let mut q = SearchDto {
                    number: 0,
                    words: word.to_string(),
                    chats: vec![],
                    place: SearchPlaceDto::Texts,
                    more: false,
                };
                let mut hits = 0;
                loop {
                    self.search += 1;
                    q.number = self.search;
                    let page = wait(search_messages(id, q.clone())).unwrap();
                    assert_eq!((page.preparing, page.unreadable), (0, 0));
                    hits += page.hits.len();
                    if page.state == SearchStateDto::Done {
                        return Ok(hits.to_string());
                    }
                    assert_eq!(page.state, SearchStateDto::More);
                    q.more = true;
                }
            }
            ["save", action] => {
                wait(node.acknowledge_readers(chat, ReaderKind::Records)).map_err(err)?;
                let g = grant();
                let op = AppAction::Record {
                    root: None,
                    kind: 0,
                    data: data.to_vec(),
                    links: vec![],
                };
                let (outcome, root) =
                    wait(g.click_at(g.reading().unwrap(), action.to_string(), op)).map_err(err)?;
                fresh(outcome);
                return packed(&root.unwrap());
            }
            ["erase", target] => {
                let g = grant();
                let root: Root = value(target)?;
                let result = wait(g.erase_at(g.reading().unwrap(), "cleanup".into(), vec![root]))
                    .map_err(err)?;
                fresh(result.outcome);
            }
            [kind @ ("format" | "key" | "feature")] => {
                let op = Operation {
                    package: &package,
                    format: if *kind == "format" { u32::MAX } else { 3 },
                    stamp_ms: now_ms(),
                    kind: 0,
                    root: None,
                    cause: Some(Cause::Click),
                    body: &Body::encode(data, &[]).unwrap(),
                };
                let mut command = minicbor::to_vec(op).unwrap();
                if *kind == "key" {
                    assert_eq!(command[0], 0xa6);
                    command[0] += 1;
                    command.extend([7, 0]);
                }
                let request = CommandRequest {
                    chat,
                    command,
                    action_id: kind.to_string(),
                    explicit_event_id: None,
                    base_nr: None,
                    base_fingerprint: None,
                };
                let outcome = if *kind == "feature" {
                    wait(node.command::<Later<123>>(request))
                } else {
                    wait(node.command::<Later<8>>(request))
                }
                .map_err(err)?;
                fresh(outcome);
            }
            ["signed"] => {
                let db = node.observe_snapshot().map_err(err)?;
                let mut rows = vec![];
                for (device, event) in db.accepted_ids(chat, 64).map_err(err)? {
                    let raw = db
                        .accepted_envelope(chat, device, event)
                        .map_err(err)?
                        .unwrap();
                    let envelope = SignedEnvelope::from_bytes(&raw).map_err(err)?;
                    let body: EncryptedEntryBody =
                        envelope.verify_and_decode(DOMAIN_ENTRY).map_err(err)?;
                    assert_eq!((network, chat), (body.network_id, body.audience_id));
                    assert_eq!((device, event), (envelope.signer, body.event_id));
                    let hash = entry_envelope_hash(&envelope);
                    rows.push((
                        body.feature.unwrap_or(FeatureLabel::Chat).to_tag(),
                        hex::encode(hash.as_bytes()),
                        hex::encode(raw),
                    ));
                }
                return serde_json::to_string(&rows).map_err(err);
            }
            _ => return Err("unknown record trial".into()),
        }
        Ok("null".into())
    }
}
