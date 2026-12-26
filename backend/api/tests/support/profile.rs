//! Two synthetic people in a network that the service at sign-in made, and
//! what the app shows of it, as text. An example writes such profiles down,
//! and a test opens those that older versions wrote.
use std::fmt::Write as _;
use std::path::Path;

use lalia_api::api::files::*;
use lalia_api::api::*;
use lalia_node::{DeviceId, MemberId, NetworkId, decode_cbor};
use lalia_proto::service::{Access, Answer, Input, Login, Request, Service, general};
use ring::signature::{Ed25519KeyPair, KeyPair};

pub const PEOPLE: [&str; 2] = ["ada", "bo"];
const NETWORK: [u8; 32] = [7; 32];

pub struct Person {
    pub id: u64,
    frames: App,
    shows: u64,
}

impl Person {
    pub fn open(dir: &Path) -> Self {
        let start = start_session(dir.to_str().unwrap().to_owned(), true).unwrap();
        assert_eq!(start.state, StartStateDto::Open);
        Self::new(start.session.unwrap().session_id)
    }

    fn new(id: u64) -> Self {
        let (frames, shows) = (App::open(id), 0);
        Self { id, frames, shows }
    }

    /// Frames until one is as `wanted`. Only news ends the wait for the next.
    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&SessionFrameDto) -> bool) -> SessionFrameDto {
        let line = std::panic::Location::caller().line();
        eprintln!("session {}: settle for profile.rs:{line}", self.id);
        let mut frame = self.frames.settle().unwrap();
        while !wanted(&frame) {
            let files = frame.files.as_ref().map(|files| {
                files
                    .iter()
                    .map(|f| (f.state, f.done, &f.reason))
                    .collect::<Vec<_>>()
            });
            let channels = &frame.channels.channels;
            let unconfirmed: Vec<_> = channels.iter().map(|c| c.unconfirmed).collect();
            eprintln!(
                "session {}: waiting at profile.rs:{line}, frame {}, show {}, unconfirmed {unconfirmed:?}, files {files:?}",
                self.id, frame.number, frame.show_number
            );
            frame = self.frames.next().unwrap();
        }
        frame
    }

    /// Shows every chat, and waits until all of it is ready.
    pub fn watch(&mut self) -> SessionFrameDto {
        self.shows += 1;
        let number = self.shows;
        let view = self.until(|_| true).channels;
        let windows = view.channels.into_iter().map(|c| WindowRequestDto {
            chat_id_hex: c.id_hex,
            feature: FeatureDto::Chat,
            item: None,
            at: None,
            limit: 50,
        });
        show(self.id, number, windows.collect());
        self.until(|f| {
            let ready = |s: &StatusDto| s.state == StateDto::Ready;
            f.show_number == number
                && f.channels.channels.iter().all(|c| ready(&c.status))
                && f.windows.iter().all(|w| ready(&w.status))
        })
    }

    pub fn post(&self, chat: &str, text: &str, reply_to: Option<&str>) -> String {
        let (chat, text) = (chat.to_owned(), text.to_owned());
        let reply_to = reply_to.map(str::to_owned);
        saved(do_send_post(
            self.id,
            chat,
            text.clone(),
            text,
            reply_to,
            vec![],
        ))
    }

    /// Sends a file that stands beside the profiles.
    fn send_file(&self, root: &Path, chat: &str, name: &str) {
        let path = root.join(format!("{name}.bin"));
        std::fs::write(&path, file_of(name)).unwrap();
        let path = path.to_str().unwrap().to_owned();
        let file = choose_file(self.id, chat.to_owned(), path, false);
        let files = vec![file.unwrap().unwrap()];
        let files = looked(self.id, files).unwrap();
        let text = text_with_file(name);
        saved(do_send_post(
            self.id,
            chat.to_owned(),
            text.clone(),
            text,
            None,
            files,
        ));
    }

    /// Clicks on this file, and waits until it is here, or saved in the folder.
    pub fn get(&mut self, name: &str, folder: Option<&Path>) -> Option<String> {
        let item = self.sees(&text_with_file(name), |_| true);
        let frame = self.until(|_| true);
        let shows = |w: &&WindowDto| rows(w).iter().any(|r| r.id == item);
        let key = FileKeyDto {
            chat_id_hex: frame
                .windows
                .iter()
                .find(shows)
                .unwrap()
                .chat_id_hex
                .clone(),
            feature: FeatureDto::Chat,
            item,
            part: 0,
        };
        let done = match folder {
            Some(_) => FileStateDto::Saved,
            None => FileStateDto::Here,
        };
        if let Some(folder) = folder {
            std::fs::create_dir_all(folder).unwrap();
        }
        let to = folder.map(|folder| SaveToDto {
            folder: folder.to_str().unwrap().to_owned(),
            is_own: false,
        });
        eprintln!("session {}: request {done:?}", self.id);
        assert!(do_want_file(self.id, key.clone(), to).unwrap());
        let of = |f: &SessionFrameDto| {
            use FileStateDto::*;
            let file = f.files.as_ref()?.iter().find(|f| f.key == key)?;
            // These two people have every file. They can still be connecting,
            // but nobody will replace a missing file or fix a failed save.
            match file.state {
                Moved | NobodyHasIt | NobodyLeft | Mismatch | StoreFault | CannotSave
                | NotThere | NoAccess | Unreadable | NoRoom | DiskAway => {
                    panic!("file from {name}: {:?} {:?}", file.state, file.reason)
                }
                state => (state == done).then(|| file.saved_path.clone()),
            }
        };
        of(&self.until(|f| of(f).is_some())).unwrap()
    }

    /// Waits until the others have all that this person wrote.
    pub fn delivered(&mut self) {
        self.until(|f| f.channels.channels.iter().all(|c| c.unconfirmed == 0));
    }

    /// Waits for a message that is as `wanted` and gives its item.
    pub fn sees(&mut self, text: &str, wanted: impl Fn(&ItemRowDto) -> bool) -> String {
        let shows =
            |r: &ItemRowDto| r.body.chat.as_ref().is_some_and(|c| c.text == text) && wanted(r);
        let frame = self.until(|f| f.windows.iter().flat_map(rows).any(shows));
        let row = frame.windows.iter().flat_map(rows).find(|r| shows(r));
        row.unwrap().id.clone()
    }
}

pub fn text_with_file(name: &str) -> String {
    format!("The file of {name}")
}

/// More than one piece, and nobody else has the same.
pub fn file_of(name: &str) -> Vec<u8> {
    name.bytes().cycle().take(300_001).collect()
}

/// Nobody looks at them: that would be a message read.
fn show(id: u64, number: u64, windows: Vec<WindowRequestDto>) {
    show_windows(id, number, windows, Vec::new()).unwrap();
}

fn saved(answer: Result<AnswerDto, ApiError>) -> String {
    let answer = answer.unwrap();
    assert_eq!(answer.refusal, None, "{}", answer.reason);
    answer.item.unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What the person sees. Messages keep their order, the rest is sorted.
pub fn shown(frame: &SessionFrameDto, id: u64) -> String {
    let mut lines = Vec::new();
    let view = &frame.channels;
    for d in &view.network_names {
        let (code, confirmed, active, founder) = (&d.code, d.confirmed, d.member_active, d.founder);
        lines.push(format!(
            "device {code} confirmed={confirmed} active={active} founder={founder}"
        ));
    }
    let drafts = do_load_drafts(id).unwrap().into_iter();
    lines.extend(
        drafts.map(|d| format!("draft {:?} of {:?}: {:?}", d.action_id, d.item_hex, d.text)),
    );
    lines.sort();
    let settings = do_load_app_settings(id).unwrap();
    lines.push(format!("app settings {settings:?}"));
    let mut channels: Vec<_> = view.channels.iter().collect();
    channels.sort_by_key(|c| &c.id_hex);
    for c in channels {
        // The first version had a switch where now is a level.
        let muted = c.alert == Some(AlertLevelDto::Nothing);
        lines.push(format!(
            "{} {:?} archived={} unread={:?} muted={} dimmed={} unconfirmed={}",
            c.kind, c.name, c.archived, c.unread_count, muted, c.dimmed, c.unconfirmed
        ));
        let window = frame.windows.iter().find(|w| w.chat_id_hex == c.id_hex);
        for r in rows(window.unwrap()) {
            let mut line = format!(
                "  {} {:?} by {:?} mine={} delivered={:?}",
                r.id, r.status, r.author, r.mine, r.delivered
            );
            if let Some(body) = &r.body.chat {
                write!(
                    line,
                    " at {} {:?} edited={} answers {:?}",
                    body.posted_ms, body.text, body.edited, body.reply_to
                )
                .unwrap();
                for x in &body.reactions {
                    write!(line, " {} by {:?}", x.emoji, x.authors).unwrap();
                }
            }
            lines.push(line);
        }
    }
    lines.join("\n") + "\n"
}

/// Signs both people in, lets them write, and closes. Each gets a folder in
/// `root`, and what they see when they open it again goes to `NAME.txt`.
pub fn write(root: &Path) {
    let key = Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
    let signer = DeviceId::from_bytes(key.public_key().as_ref().try_into().unwrap());
    let network = NetworkId::from_bytes(NETWORK);
    let mut service = Service::new(network, signer, None).unwrap();
    let mut people = [Access::Founder, Access::Role].map(|access| {
        let number = u8::from(access == Access::Role);
        let name = PEOPLE[usize::from(number)];
        let dir = root.join(name).to_str().unwrap().to_owned();
        let member = MemberId::from_bytes([number + 1; 32]);
        let request = prepare_sign_in(
            dir.clone(),
            name.to_owned(),
            hex(member.as_bytes()),
            hex(&NETWORK),
            hex(signer.as_bytes()),
        );
        let request: Request = decode_cbor(&request.unwrap().unwrap()).unwrap();
        let answer = service.step(Input::Join(Login { member, access }, request));
        let Answer::Sign(next) = answer.unwrap() else {
            panic!("a new device changes the roster");
        };
        let signature = key.sign(&next.message()).as_ref().try_into().unwrap();
        service.signed(next, signature).unwrap();
        let join = Join {
            network_id_hex: hex(&NETWORK),
            service_signer_hex: hex(signer.as_bytes()),
            default_chat_id_hex: hex(general(network).as_bytes()),
            roster_cbor: service.newest().unwrap().as_bytes().to_vec(),
        };
        Person::new(open_joined_session(dir, join, true).unwrap().session_id)
    });
    let [ada, bo] = &mut people;
    let newest = service.newest().unwrap().as_bytes().to_vec();
    take_roster(ada.id, newest).unwrap();
    connect_sessions(ada.id, bo.id).unwrap();
    let general = hex(general(network).as_bytes());
    ada.watch();
    bo.watch();

    let any = |_: &ItemRowDto| true;
    let hello = ada.post(&general, "Hello Bo", None);
    let answer = {
        let seen = bo.sees("Hello Bo", any);
        bo.post(&general, "Hi Ada", Some(&seen))
    };
    let mistake = bo.post(&general, "Wrong chat", None);
    ada.sees("Wrong chat", any);
    saved(do_withdraw_post(
        bo.id,
        general.clone(),
        "withdraw".into(),
        mistake,
    ));
    // Ada gets the file of Bo. He does not click on hers.
    for (person, name) in [&*ada, &*bo].into_iter().zip(PEOPLE) {
        person.send_file(root, &general, name);
    }
    ada.get(PEOPLE[1], None);
    let typo = ada.post(&general, "How are yuo?", None);
    bo.sees("How are yuo?", any);
    let (chat, text) = (general.clone(), String::from("How are you?"));
    saved(do_edit_post(ada.id, chat, "edit".into(), typo, text, None));
    for (person, item, emoji) in [(&*ada, &answer, "👍"), (&*bo, &hello, "🎉")] {
        let (chat, op) = (general.clone(), format!("react {emoji}"));
        saved(do_set_reaction(
            person.id,
            chat,
            op,
            item.clone(),
            emoji.into(),
            true,
        ));
    }

    let member = hex(&[2; 32]);
    let dm = do_create_dm(ada.id, vec![member]).unwrap().dm_id_hex;
    ada.post(&dm, "Only for you", None);
    let listed = |f: &SessionFrameDto| f.channels.channels.iter().any(|c| c.id_hex == dm);
    for person in [&mut *ada, &mut *bo] {
        person.until(listed);
        person.watch();
    }
    bo.sees("Only for you", any);
    bo.post(&dm, "Thank you", None);
    ada.sees("Thank you", any);

    // Ada has read General and is done with it. Bo leaves everything unread.
    let frame = ada.until(|_| true);
    let window = frame
        .windows
        .iter()
        .find(|w| w.chat_id_hex == general)
        .unwrap();
    let last = rows(window).last().unwrap().at.clone();
    let own = frame.channels.personal_chat_id_hex.clone();
    let (me, arrival) = (|| own.clone(), window.arrival);
    let op = |name: &str| name.to_owned();
    do_mark_read(ada.id, me(), general.clone(), op("read"), last, arrival).unwrap();
    let quiet = Some(AlertLevelDto::Nothing);
    let mute = do_set_alert(ada.id, me(), Some(general.clone()), op("mute"), quiet);
    assert_eq!(mute.unwrap().refusal, None);
    let dim = do_set_dim(ada.id, me(), dm.clone(), op("dim"), true);
    assert_eq!(dim.unwrap().refusal, None);
    let draft = |item: &str, text: &str| DraftDto {
        chat_id_hex: general.clone(),
        item_hex: item.to_owned(),
        action_id: format!("draft of {text}"),
        text: text.to_owned(),
        base_fp_hex: String::new(),
        files: vec![],
    };
    let drafts = vec![draft("", "Not sent yet"), draft(&answer, "Nor this answer")];
    do_save_drafts(ada.id, general.clone(), drafts).unwrap();
    do_save_app_settings(ada.id, vec![1, 2, 3], false).unwrap();

    // Everything has arrived.
    let reacted = |r: &ItemRowDto| !r.body.chat.as_ref().unwrap().reactions.is_empty();
    for person in [&mut *ada, &mut *bo] {
        person.sees("Hello Bo", reacted);
        person.sees("Hi Ada", reacted);
        person.sees("How are you?", any);
        person.delivered();
        person.until(|f| {
            let mut rows = f.windows.iter().flat_map(rows);
            rows.any(|r| r.status == RowStatusDto::Deleted)
        });
    }
    for person in people {
        close_session(person.id).unwrap();
    }
    for name in PEOPLE {
        let mut person = Person::open(&root.join(name));
        let frame = person.watch();
        std::fs::write(root.join(format!("{name}.txt")), shown(&frame, person.id)).unwrap();
        close_session(person.id).unwrap();
    }
}
