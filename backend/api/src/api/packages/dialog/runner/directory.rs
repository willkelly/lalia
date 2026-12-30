//! An exposed directory sees only the permitted projection of a frame.
//! No message window, writer, worker-supplied labels or free-form actions.
#[cfg(feature = "installed-extensions")]
use super::{Duration, Instant, Page, Phase, Question, Runner, Running, State, io};
use crate::api::extension_window::{
    ExtensionDestinationDto as Destination, ExtensionDirectoryActionDto as Action,
    ExtensionDirectoryDto, ExtensionDirectoryPressDto as Press, ExtensionDrawingDto,
    ExtensionDrawingErrorDto as Error, ExtensionFailureDto as Failure, ExtensionSourcesDto,
    ExtensionViewDto,
};
use lalia_node::sync::AccessWatch;
use lalia_node::sync::app::{Channels, Directory};
use lalia_node::{AudienceId, ChatStatus, MemberId, UnreadCount};
use minicbor::{Decoder, Encoder};
use std::collections::BTreeMap;
use tokio::sync::oneshot;

const PAGE: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Person(MemberId),
    Channel(AudienceId),
}

impl Target {
    fn source(self) -> u8 {
        match self {
            Self::Person(_) => 0,
            Self::Channel(_) => 1,
        }
    }

    fn destination(self) -> Destination {
        let id = match self {
            Self::Person(m) => hex::encode(m.as_bytes()),
            Self::Channel(a) => hex::encode(a.as_bytes()),
        };
        Destination {
            person: matches!(self, Self::Person(_)),
            id,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Extra {
    Withheld,
    Presence(Option<bool>),
    Unread(Option<u32>),
}

#[derive(Clone, PartialEq, Eq)]
struct Row {
    target: Target,
    name: String,
    archived: bool,
    extra: Extra,
}

// Bounded by the roster. Keep only the identities for paging. A change
// in membership restarts paging, a change in unread or presence need not.
fn targets(frame: &Channels, rights: ExtensionSourcesDto) -> BTreeMap<Target, Extra> {
    let mut rows = BTreeMap::new();
    let directory = &frame.directory;
    if rights.people {
        for (device, member, active) in directory.devices() {
            if !active {
                continue;
            }
            let extra = rows
                .entry(Target::Person(member))
                .or_insert(Extra::Withheld);
            if rights.presence {
                // build_channels_view publishes every route as online,
                // including unknown paths. With no links we are offline
                // ourselves and cannot tell who else is connected.
                if device != directory.local && !frame.routes.is_empty() {
                    let online =
                        *extra == Extra::Presence(Some(true)) || frame.routes.contains_key(&device);
                    *extra = Extra::Presence(Some(online));
                } else if *extra == Extra::Withheld {
                    *extra = Extra::Presence(None);
                }
            }
        }
    }
    if rights.channels {
        for c in &frame.list.channels {
            let id = c.audience_id;
            if !id.is_channel_id()
                || matches!(c.status, ChatStatus::Denied)
                || !directory.extension_can_read(Some(id))
            {
                continue;
            }
            let extra = if rights.unread {
                Extra::Unread(match c.summary.unread {
                    UnreadCount::Known(n) => Some(u32::try_from(n).unwrap_or(u32::MAX)),
                    UnreadCount::Unknown | UnreadCount::None => None,
                })
            } else {
                Extra::Withheld
            };
            rows.insert(Target::Channel(id), extra);
        }
    }
    rows
}

#[derive(Clone, PartialEq, Eq)]
struct Entry {
    row: Row,
    reference: [u8; 16],
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Request {
    bytes: Vec<u8>,
    references: Vec<(u8, [u8; 16])>,
}

impl Request {
    fn new(view: ExtensionViewDto, entries: &[Entry]) -> Self {
        // Even 64 maximum-length channel names fit in 32 KiB.
        let mut e = Encoder::new(Vec::new());
        e.array(6).unwrap();
        e.str("home").unwrap();
        e.u32(view.width).unwrap();
        e.u32(view.height).unwrap();
        e.u32(view.scale).unwrap();
        e.bool(view.dark).unwrap();
        e.array(u64::try_from(entries.len()).unwrap()).unwrap();
        let mut references = Vec::new();
        for Entry { row, reference } in entries {
            let source = row.target.source();
            references.push((source, *reference));
            let channel = matches!(row.target, Target::Channel(_));
            e.array(3 + u64::from(channel) + u64::from(row.extra != Extra::Withheld))
                .unwrap();
            e.u8(source).unwrap();
            e.bytes(reference).unwrap();
            e.str(&row.name).unwrap();
            if channel {
                e.bool(row.archived).unwrap();
            }
            match row.extra {
                Extra::Withheld => {}
                Extra::Presence(online) => {
                    e.encode(online).unwrap();
                }
                Extra::Unread(count) => {
                    e.encode(count).unwrap();
                }
            }
        }
        Self {
            bytes: e.into_writer(),
            references,
        }
    }

    #[cfg(feature = "installed-extensions")]
    pub(super) fn ask(
        self,
        worker: &mut Running,
        deadline: Instant,
    ) -> io::Result<Result<Vec<usize>, Error>> {
        let bytes = worker.draw(self.bytes, deadline)?;
        Ok(order(&self.references, &bytes))
    }
}

fn order(references: &[(u8, [u8; 16])], bytes: &[u8]) -> Result<Vec<usize>, Error> {
    if bytes.len() > 64 << 10 {
        return Err(Error::TooMuch);
    }
    let mut d = Decoder::new(bytes);
    let n = d.array()?.ok_or(Error::Invalid)?;
    if n > u64::try_from(references.len()).unwrap() {
        return Err(Error::Invalid);
    }
    let mut selected = Vec::new();
    for _ in 0..n {
        if d.array()? != Some(2) {
            return Err(Error::Invalid);
        }
        let source = d.u8()?;
        let reference = d.bytes()?;
        let index = references
            .iter()
            .position(|(s, r)| *s == source && r == reference)
            .ok_or(Error::Invalid)?;
        if selected.contains(&index) {
            return Err(Error::Invalid);
        }
        selected.push(index);
    }
    if d.position() != bytes.len() {
        return Err(Error::Invalid);
    }
    Ok(selected)
}

/// Verify the interface before installation without giving the pending
/// worker even a single name from this network.
#[cfg(feature = "installed-extensions")]
pub(in crate::api::packages::dialog) fn check_empty(worker: &mut Running) -> io::Result<()> {
    let view = ExtensionViewDto {
        width: 320,
        height: 240,
        scale: 1000,
        dark: false,
        focused: false,
    };
    let deadline = Instant::now() + Duration::from_millis(50);
    Request::new(view, &[])
        .ask(worker, deadline)?
        .map(|_| ())
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

#[derive(Default)]
pub(super) struct Pane {
    exposure: u64,
    revision: u64,
    view: Option<ExtensionViewDto>,
    at: Option<(u64, Directory)>,
    membership: Vec<Target>,
    offset: usize,
    entries: Vec<Entry>,
    answer: Option<Result<Vec<usize>, Error>>,
    previous: Option<(u64, Vec<Entry>)>,
    pressing: Option<oneshot::Sender<()>>,
}

impl Pane {
    fn current(&self, authority: &AccessWatch) -> bool {
        self.at
            .as_ref()
            .is_some_and(|(_, d)| d.current_for(authority))
    }

    pub(super) fn status(&self, authority: &AccessWatch) -> Option<ExtensionDrawingDto> {
        if !self.current(authority) {
            return None;
        }
        self.display()
    }

    fn offer(
        &mut self,
        frame: &Channels,
        authority: &AccessWatch,
        rights: ExtensionSourcesDto,
    ) -> Result<Option<Request>, Error> {
        let Some(view) = self.view else {
            return Ok(None);
        };
        // Use revision only to avoid projecting the same frame twice.
        if self
            .at
            .as_ref()
            .is_some_and(|(at, _)| *at == frame.revision)
            || !frame.directory.current_for(authority)
            || !frame.directory.extension_can_read(None)
        {
            return Ok(None);
        }
        let old_paging = (self.offset, self.more());
        let first = self
            .at
            .replace((frame.revision, frame.directory.clone()))
            .is_none();
        let entries = self.capture(frame, rights)?;
        if !first && entries == self.entries && old_paging == (self.offset, self.more()) {
            return Ok(None);
        }
        let request = Request::new(view, &entries);
        self.replace(entries);
        Ok(Some(request))
    }

    fn capture(
        &mut self,
        frame: &Channels,
        rights: ExtensionSourcesDto,
    ) -> Result<Vec<Entry>, Error> {
        let rows = targets(frame, rights);
        if !rows.keys().eq(self.membership.iter()) {
            self.membership = rows.keys().copied().collect();
            self.offset = 0;
        }
        let directory = &frame.directory;
        let mut entries = Vec::new();
        for (target, extra) in rows.into_iter().skip(self.offset).take(PAGE) {
            // Never use chat_name/device_name: both fall back to ID prefixes.
            let (name, archived) = match target {
                Target::Person(m) => (directory.member_name(m).unwrap_or("Unnamed member"), false),
                Target::Channel(a) => (
                    directory
                        .roster()
                        .audience_initial_name(a)
                        .unwrap_or("Unnamed channel"),
                    directory.roster().audience_archived(a),
                ),
            };
            let reference = match self.entries.iter().find(|entry| entry.row.target == target) {
                Some(entry) => entry.reference,
                None => lalia_node::os_bytes().map_err(|_| Error::Invalid)?,
            };
            if entries.iter().any(|e: &Entry| e.reference == reference) {
                return Err(Error::Invalid);
            }
            let row = Row {
                target,
                name: name.to_owned(),
                archived,
                extra,
            };
            entries.push(Entry { row, reference });
        }
        Ok(entries)
    }

    fn replace(&mut self, entries: Vec<Entry>) {
        self.previous = self.answer.take().and_then(Result::ok).map(|order| {
            (
                self.revision,
                order.into_iter().map(|i| self.entries[i].clone()).collect(),
            )
        });
        self.pressing = None;
        self.entries = entries;
        self.revision += 1;
    }

    pub(super) fn drawn(&mut self, result: Result<Vec<usize>, Error>) {
        self.answer = Some(result);
        if let Some(press) = self.pressing.take() {
            // The caller may have cancelled.
            press.send(()).ok();
        }
    }

    fn more(&self) -> bool {
        self.offset + PAGE < self.membership.len()
    }

    pub(super) fn display(&self) -> Option<ExtensionDrawingDto> {
        let answer = self.answer.as_ref()?;
        Some(ExtensionDrawingDto {
            exposure: self.exposure,
            revision: self.revision,
            list: None,
            calendar: None,
            rows: vec![],
            error: answer.as_ref().err().copied(),
            directory: answer.as_ref().ok().map(|order| ExtensionDirectoryDto {
                entries: order
                    .iter()
                    .map(|&i| self.entries[i].row.target.destination())
                    .collect(),
                more: self.more(),
                back: self.offset != 0,
            }),
        })
    }

    fn select(&mut self, press: Press) -> Result<Option<Destination>, Failure> {
        if press.exposure != self.exposure || !self.view.is_some_and(|v| v.focused) {
            return Err(Failure::Changed);
        }
        let Some(Ok(order)) = &self.answer else {
            return Err(Failure::Changed);
        };
        let result = if press.action == Action::Open {
            let index = usize::try_from(press.index).map_err(|_| Failure::Changed)?;
            let entry = if press.revision == self.revision {
                &self.entries[*order.get(index).ok_or(Failure::Changed)?]
            } else {
                let (revision, previous) = self.previous.as_ref().ok_or(Failure::Changed)?;
                let old = previous.get(index).ok_or(Failure::Changed)?;
                if *revision != press.revision || !order.iter().any(|&i| &self.entries[i] == old) {
                    return Err(Failure::Changed);
                }
                old
            };
            Some(entry.row.target.destination())
        } else {
            if press.index != 0 || press.revision != self.revision {
                return Err(Failure::Changed);
            }
            self.offset = match press.action {
                Action::First if self.offset != 0 => 0,
                Action::More if self.more() => self.offset + PAGE,
                Action::Open | Action::First | Action::More => return Err(Failure::Changed),
            };
            self.answer = None;
            self.entries.clear();
            self.at = None;
            None
        };
        self.previous = None;
        self.revision += 1;
        Ok(result)
    }
}

#[cfg(feature = "installed-extensions")]
impl Runner {
    pub(super) fn directory_current(&self, page: &Page) -> bool {
        page.directory.current(&self.authority)
            && page.phase == Phase::On
            && !page.revoked
            && self.current(page)
    }

    pub(super) fn expose_directory(
        &self,
        instance: u64,
        exposure: u64,
        view: Option<ExtensionViewDto>,
    ) -> Result<(), Failure> {
        let mut page = self.page.lock().unwrap();
        if page.instance != instance
            || page.phase != Phase::On
            || page.revoked
            || !self.current(&page)
            || exposure <= page.directory.exposure
            || view.is_some_and(|v| v.width == 0 || v.height == 0 || v.scale == 0)
        {
            return Err(Failure::Changed);
        }
        page.questions.clear();
        let pane = &mut page.directory;
        pane.exposure = exposure;
        pane.view = view;
        pane.at = None;
        pane.answer = None;
        pane.previous = None;
        pane.pressing = None;
        if view.is_none() {
            pane.entries.clear();
            pane.membership.clear();
            pane.offset = 0;
        }
        (self.wake)();
        Ok(())
    }

    pub(crate) fn offer_directory(&self, frame: &Channels) {
        let Some(rights) = self.saved.choices.rights.sources else {
            return;
        };
        let mut page = self.page.lock().unwrap();
        if page.phase != Phase::On || page.revoked || !self.current(&page) {
            return;
        }
        let pane = &mut page.directory;
        match pane.offer(frame, &self.authority, rights) {
            Ok(Some(request)) => {
                page.questions = vec![(Question::Directory(request), State::Waiting)];
                self.revision
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(None) => {}
            Err(error) => {
                pane.replace(vec![]);
                pane.drawn(Err(error));
                page.questions.clear();
                self.revision
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return;
            }
        }
        // Even an equal projection can release a question held back while
        // the frame was stale. Never dispatch a second copy of that question.
        self.next.notify_one();
    }

    pub(crate) fn select_directory(
        &self,
        instance: u64,
        press: Press,
    ) -> Result<Option<Destination>, Failure> {
        let mut page = self.page.lock().unwrap();
        if page.instance != instance || !self.directory_current(&page) {
            return Err(Failure::Changed);
        }
        let pane = &mut page.directory;
        if pane.pressing.is_some() {
            return Err(Failure::Changed);
        }
        if pane.answer.is_none()
            && press.action == Action::Open
            && pane.exposure == press.exposure
            && pane.previous.as_ref().map(|p| p.0) == Some(press.revision)
        {
            let (send, receive) = oneshot::channel();
            pane.pressing = Some(send);
            drop(page);
            receive.blocking_recv().map_err(|_| Failure::Changed)?;
            page = self.page.lock().unwrap();
            if page.instance != instance || !self.directory_current(&page) {
                return Err(Failure::Changed);
            }
        }
        let result = page.directory.select(press)?;
        (self.wake)();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> ExtensionViewDto {
        ExtensionViewDto {
            width: 480,
            height: 320,
            scale: 1000,
            dark: false,
            focused: true,
        }
    }

    fn person(n: u8) -> Entry {
        Entry {
            row: Row {
                target: Target::Person(MemberId::from_bytes([n; 32])),
                name: "Mira".into(),
                archived: false,
                extra: Extra::Withheld,
            },
            reference: [n + 100; 16],
        }
    }

    fn answer(rows: &[(u8, u8)]) -> Vec<u8> {
        let mut e = Encoder::new(Vec::new());
        e.array(u64::try_from(rows.len()).unwrap()).unwrap();
        for &(source, n) in rows {
            e.array(2)
                .unwrap()
                .u8(source)
                .unwrap()
                .bytes(&[n; 16])
                .unwrap();
        }
        e.into_writer()
    }

    #[test]
    fn only_distinct_references_from_this_source_and_page_can_be_drawn() {
        let request = Request::new(view(), &[person(1), person(2)]);
        let read = |b: &[u8]| order(&request.references, b);
        assert_eq!(read(&answer(&[(0, 102), (0, 101)])), Ok(vec![1, 0]));
        assert_eq!(read(&answer(&[(0, 102)])), Ok(vec![1]));
        assert_eq!(read(&answer(&[])), Ok(vec![]));
        for rows in [vec![(0, 101), (0, 101)], vec![(1, 101)], vec![(0, 103)]] {
            assert_eq!(read(&answer(&rows)), Err(Error::Invalid));
        }
        let mut caption = answer(&[(0, 101)]);
        caption.extend_from_slice(b"\x63Leo");
        assert_eq!(read(&caption), Err(Error::Invalid));
        caption[1] = 0x83;
        assert_eq!(read(&caption), Err(Error::Invalid));
        assert_eq!(read(&[0x9f, 0xff]), Err(Error::Invalid));
        assert_eq!(read(&[0; 65537]), Err(Error::TooMuch));
    }

    #[test]
    fn directory_omits_withheld_values_and_native_ids() {
        let mut people = [person(1), person(2)];
        people[1].row.extra = Extra::Presence(None);
        let request = Request::new(view(), &people);
        let mut d = Decoder::new(&request.bytes);
        assert_eq!(d.array().unwrap(), Some(6));
        for _ in 0..5 {
            d.skip().unwrap();
        }
        assert_eq!(d.array().unwrap(), Some(2));
        for (i, length) in [(0, 3), (1, 4)] {
            assert_eq!(d.array().unwrap(), Some(length));
            assert_eq!(d.u8().unwrap(), 0);
            assert_eq!(d.bytes().unwrap(), &people[i].reference);
            assert_eq!(d.str().unwrap(), "Mira");
        }
        d.null().unwrap();
        assert_eq!(d.position(), request.bytes.len());
    }

    #[test]
    fn directory_projects_the_granted_frame_without_touching_read_marks() {
        use crate::api::{close_session, create_profile, get_session};
        let folder = tempfile::tempdir().unwrap();
        let profile =
            create_profile(folder.path().to_str().unwrap().into(), "Mira".into(), true).unwrap();
        let rt = get_session(profile.session_id).unwrap();
        let snapshot = || rt.node.channels(&[], |_| Default::default()).unwrap();
        let mut frame = snapshot();
        let marks = frame.marks;
        let rights = ExtensionSourcesDto {
            people: true,
            channels: true,
            ..Default::default()
        };
        let mut pane = Pane::default();
        pane.entries = pane.capture(&frame, rights).unwrap();
        let baseline = Request::new(view(), &pane.entries);
        assert!(pane.entries.iter().any(|e| e.row.name == "Mira"));
        let channel = frame
            .list
            .channels
            .iter_mut()
            .find(|c| c.audience_id.is_channel_id())
            .unwrap();
        let chat = channel.audience_id;
        assert!(
            pane.entries
                .iter()
                .any(|e| e.row.target == Target::Channel(chat))
        );
        channel.summary.unread = UnreadCount::Known(73);
        channel.name = "unsuitable ID fallback".into();
        assert!(Request::new(view(), &pane.capture(&frame, rights).unwrap()) == baseline);
        let counts = ExtensionSourcesDto {
            unread: true,
            ..rights
        };
        assert!(targets(&frame, counts)[&Target::Channel(chat)] == Extra::Unread(Some(73)));
        let channel = frame
            .list
            .channels
            .iter_mut()
            .find(|c| c.audience_id == chat)
            .unwrap();
        channel.summary.unread = UnreadCount::Unknown;
        assert!(targets(&frame, counts)[&Target::Channel(chat)] == Extra::Unread(None));
        assert!(targets(&frame, ExtensionSourcesDto::default()).is_empty());
        assert!(
            targets(
                &frame,
                ExtensionSourcesDto {
                    people: true,
                    ..Default::default()
                }
            )
            .keys()
            .all(|t| matches!(t, Target::Person(_)))
        );
        assert!(
            targets(
                &frame,
                ExtensionSourcesDto {
                    channels: true,
                    ..Default::default()
                }
            )
            .keys()
            .all(|t| matches!(t, Target::Channel(_)))
        );
        frame
            .list
            .channels
            .iter_mut()
            .find(|c| c.audience_id == chat)
            .unwrap()
            .status = ChatStatus::Denied;
        assert!(!targets(&frame, counts).contains_key(&Target::Channel(chat)));
        assert_eq!(snapshot().marks, marks);
        drop(rt);
        close_session(profile.session_id).unwrap();
    }

    #[test]
    fn directory_stays_visible_across_posts_until_channel_access_changes() {
        use crate::api::{
            App, FeatureDto, WindowRequestDto, administer_session, admit_member_device,
            close_session, connect_sessions, create_profile, do_send_post, export_join,
            get_session, open_joined_session, prepare_join, show_windows,
        };
        use lalia_node::{TypedRosterRequest, link_io::Route};
        let folder = tempfile::tempdir().unwrap();
        let path = |name| folder.path().join(name).to_str().unwrap().to_owned();
        let me = create_profile(path("one"), "Mira".into(), true).unwrap();
        let id = me.session_id;
        let offer = export_join(id).unwrap();
        let request = prepare_join(path("two"), "Jo".into(), None, offer).unwrap();
        let join = admit_member_device(id, request).unwrap();
        let other = open_joined_session(path("two"), join, true).unwrap();
        let rt = get_session(id).unwrap();
        let peer = get_session(other.session_id).unwrap();
        let remote = peer.node.device_id();
        let jo = peer.member_id;
        drop(peer);
        let channels = || rt.node.channels(&[], |_| Default::default()).unwrap();
        let presence = ExtensionSourcesDto {
            people: true,
            presence: true,
            ..Default::default()
        };
        // Compare the worker's projection with the very same snapshot
        // as published to the app. Even an unknown path is a live link.
        for route in [
            None,
            Some(Route::Direct),
            Some(Route::Relay),
            Some(Route::Unknown),
        ] {
            let mut frame = channels();
            frame.routes.clear();
            if let Some(path) = route {
                frame.routes.insert(remote, path);
            }
            let projected = targets(&frame, presence);
            let native = rt.build_channels_view(frame, None);
            assert_eq!(native.online, route.is_some());
            assert!(native.routes.iter().all(|r| r.status == "online"));
            assert_eq!(native.routes.len(), usize::from(native.online));
            assert!(
                projected[&Target::Person(jo)] == Extra::Presence(native.online.then_some(true))
            );
            assert!(projected[&Target::Person(rt.member_id)] == Extra::Presence(None));
        }
        let chat_id = me.default_chat_id_hex;
        let chat = channels().directory.default_channel(None).unwrap();
        assert_eq!(hex::encode(chat.as_bytes()), chat_id);
        let window = WindowRequestDto {
            chat_id_hex: chat_id.clone(),
            feature: FeatureDto::Chat,
            item: None,
            limit: 10,
            at: None,
        };
        show_windows(id, 1, vec![window], vec![]).unwrap();
        let mut app = App::open(id);
        connect_sessions(id, other.session_id).unwrap();
        let access = rt.node.watch_access().unwrap();
        let loss = access.extension_read(None).unwrap();
        let rights = ExtensionSourcesDto {
            channels: true,
            ..Default::default()
        };
        let mut pane = Pane {
            view: Some(view()),
            exposure: 1,
            ..Default::default()
        };
        let old = channels();
        let request = pane.offer(&old, &access, rights).unwrap().unwrap();
        let row = pane
            .entries
            .iter()
            .position(|e| e.row.target == Target::Channel(chat))
            .unwrap();
        let mut reply = Encoder::new(Vec::new());
        reply
            .array(1)
            .unwrap()
            .array(2)
            .unwrap()
            .u8(1)
            .unwrap()
            .bytes(&pane.entries[row].reference)
            .unwrap();
        pane.drawn(order(&request.references, &reply.into_writer()));
        let drawing = pane.status(&access).unwrap();
        let destination = Target::Channel(chat).destination();
        for i in 0..50 {
            let words = format!("Message {i}");
            let post = do_send_post(
                other.session_id,
                chat_id.clone(),
                format!("post{i}"),
                words.clone(),
                words,
                None,
                vec![],
            )
            .unwrap()
            .item
            .unwrap();
            loop {
                let frame = app.next().unwrap();
                let shown = pane.status(&access).unwrap();
                assert_eq!(shown.revision, drawing.revision);
                assert_eq!(
                    shown.directory.unwrap().entries,
                    std::slice::from_ref(&destination)
                );
                if frame.windows.iter().any(|w| {
                    w.rows
                        .as_ref()
                        .is_some_and(|rows| rows.iter().any(|r| !r.mine && r.id == post))
                }) {
                    break;
                }
            }
            assert!(pane.offer(&channels(), &access, rights).unwrap().is_none());
        }
        assert!(pane.current(&access));
        let press = Press {
            exposure: drawing.exposure,
            revision: drawing.revision,
            index: 0,
            action: Action::Open,
        };
        assert_eq!(pane.select(press), Ok(Some(destination)));
        administer_session(
            id,
            TypedRosterRequest::SetChannelMembers {
                audience_id: chat,
                members: vec![jo],
            },
        )
        .unwrap();
        // The network grant survives. The channel drawing must disappear
        // before even one new frame, including on a delayed old offer.
        assert!(loss.has_changed().is_ok());
        assert!(pane.status(&access).is_none());
        assert!(pane.offer(&old, &access, rights).unwrap().is_none());
        assert!(!pane.current(&access));
        assert!(!targets(&channels(), rights).contains_key(&Target::Channel(chat)));
        drop(rt);
        close_session(other.session_id).unwrap();
        close_session(id).unwrap();
    }

    #[test]
    fn paging_expires_the_previous_page_even_when_the_worker_hid_every_row() {
        let mut pane = Pane {
            view: Some(view()),
            exposure: 7,
            membership: (0..65).map(|n| person(n).row.target).collect(),
            ..Default::default()
        };
        pane.replace((0..64).map(person).collect());
        pane.drawn(Ok(vec![]));
        let first = pane.display().unwrap();
        let shown = first.directory.unwrap();
        assert!(shown.entries.is_empty() && shown.more && !shown.back);
        let press = |revision, action| Press {
            exposure: 7,
            revision,
            index: 0,
            action,
        };
        assert_eq!(
            pane.select(press(first.revision, Action::First)),
            Err(Failure::Changed)
        );
        assert_eq!(
            pane.select(press(first.revision, Action::Open)),
            Err(Failure::Changed)
        );
        assert_eq!(pane.select(press(first.revision, Action::More)), Ok(None));
        assert!(pane.display().is_none());
        pane.replace(vec![person(64)]);
        pane.drawn(Ok(vec![0]));
        let last = pane.display().unwrap();
        let shown = last.directory.unwrap();
        assert_eq!(shown.entries, [person(64).row.target.destination()]);
        assert!(shown.back && !shown.more);
        assert_eq!(
            pane.select(press(first.revision, Action::Open)),
            Err(Failure::Changed)
        );
        assert_eq!(
            pane.select(press(last.revision, Action::More)),
            Err(Failure::Changed)
        );
        assert_eq!(pane.select(press(last.revision, Action::First)), Ok(None));
        assert!(pane.display().is_none());
        pane.replace((0..64).map(person).collect());
        pane.drawn(Ok(vec![0]));
        assert_eq!(
            pane.select(press(last.revision, Action::Open)),
            Err(Failure::Changed)
        );
        let back = pane.display().unwrap();
        assert_eq!(
            pane.select(press(back.revision, Action::Open)),
            Ok(Some(person(0).row.target.destination()))
        );
    }

    #[test]
    fn directory_press_survives_only_one_redraw_with_the_same_native_leaf() {
        let press = || Press {
            exposure: 7,
            revision: 1,
            index: 0,
            action: Action::Open,
        };
        let redraw = |entries| {
            let mut pane = Pane {
                view: Some(view()),
                exposure: 7,
                ..Default::default()
            };
            pane.replace(vec![person(1), person(2)]);
            pane.drawn(Ok(vec![0, 1]));
            pane.replace(entries);
            pane.drawn(Ok(vec![1, 0]));
            pane
        };
        let mut renamed = person(1);
        renamed.row.name = "Leo".into();
        let mut pane = redraw(vec![person(1), person(2)]);
        assert_eq!(
            pane.select(press()),
            Ok(Some(person(1).row.target.destination()))
        );
        assert_eq!(pane.select(press()), Err(Failure::Changed));
        let mut changed = redraw(vec![renamed, person(2)]);
        assert_eq!(changed.select(press()), Err(Failure::Changed));
        let mut replaced = person(1);
        replaced.reference = [42; 16];
        let mut expired = redraw(vec![replaced, person(2)]);
        assert_eq!(expired.select(press()), Err(Failure::Changed));
        let mut absent = redraw(vec![person(3), person(2)]);
        assert_eq!(absent.select(press()), Err(Failure::Changed));
        let mut filtered = redraw(vec![person(1), person(2)]);
        filtered.drawn(Ok(vec![1]));
        assert_eq!(filtered.select(press()), Err(Failure::Changed));
        let mut blurred = redraw(vec![person(1), person(2)]);
        blurred.view.as_mut().unwrap().focused = false;
        assert_eq!(blurred.select(press()), Err(Failure::Changed));
        let mut twice = redraw(vec![person(1), person(2)]);
        twice.replace(vec![person(1), person(3)]);
        twice.drawn(Ok(vec![0]));
        assert_eq!(twice.select(press()), Err(Failure::Changed));
    }
}
