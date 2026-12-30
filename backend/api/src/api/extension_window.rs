//! The same calls in every app. Only the installed Linux build
//! can open a panel, in a local founder session or a pinned local trial.
use super::FileDto;

#[cfg(feature = "installed-extensions")]
use super::extensions::window as host;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionFailureDto {
    Unavailable,
    Changed,
    WorkerMissing,
    /// A confirmation may already have changed the slot. Read it again.
    Uncertain,
    /// The selected attachment could not be read as a signed package.
    Invalid,
    /// Verified, but requests an unknown source.
    Newer,
}

/// Local diagnostics only. The step is a fixed operation name. Never
/// include a system error string, identifier, path or extension content.
#[derive(Debug)]
pub struct ExtensionNoticeDto {
    pub step: Option<String>,
    pub code: Option<i32>,
    pub record: bool,
    pub cleanup: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionCopyDto {
    pub name: String,
    pub publisher: String,
    pub digest: String,
    pub bytes: u32,
    /// Stable place declared by the signed package, independent of its run.
    pub pane: Option<String>,
    /// Exactly what the verified package requests, before review.
    pub sources: Option<ExtensionSourcesDto>,
    pub records: Option<ExtensionRecordAccessDto>,
    pub command: Option<String>,
    pub requests_post: bool,
    pub requests_random: bool,
    pub requests_date: bool,
    pub cleanup: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, minicbor::Encode, minicbor::Decode)]
#[cfg_attr(
    any(feature = "installed-extensions", feature = "highlight-trial"),
    derive(Default)
)]
pub struct ExtensionRecordAccessDto {
    #[n(0)]
    pub read: bool,
    #[n(1)]
    pub save: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, minicbor::Encode, minicbor::Decode)]
#[cfg_attr(
    any(feature = "installed-extensions", feature = "highlight-trial"),
    derive(Default)
)]
pub struct ExtensionSourcesDto {
    // Omit trailing denials too: permissions verify the exact re-encoding
    // of a shorter record when another source is added.
    #[n(0)]
    #[cbor(default, skip_if = "std::ops::Not::not")]
    pub people: bool,
    #[n(1)]
    #[cbor(default, skip_if = "std::ops::Not::not")]
    pub presence: bool,
    #[n(2)]
    #[cbor(default, skip_if = "std::ops::Not::not")]
    pub channels: bool,
    #[n(3)]
    #[cbor(default, skip_if = "std::ops::Not::not")]
    pub unread: bool,
}

#[derive(Debug)]
pub struct ExtensionReviewDto {
    pub incoming: ExtensionCopyDto,
    pub installed: Option<ExtensionCopyDto>,
    pub previous: Option<ExtensionChoicesDto>,
    pub author: String,
    pub device: String,
    /// Absent for inspection only. Never reuse after confirmation.
    pub decision: Option<u64>,
}

#[derive(Debug)]
pub struct ExtensionRemovalDto {
    pub installed: ExtensionCopyDto,
    pub decision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionDamageDto {
    Invalid,
    WrongName,
    TooLarge,
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionSlotStateDto {
    Ready,
    Damaged,
    Unavailable,
}

#[derive(Debug)]
pub struct ExtensionSlotDto {
    pub name: String,
    pub state: ExtensionSlotStateDto,
    pub installed: Option<ExtensionCopyDto>,
    pub damage: Option<ExtensionDamageDto>,
}

#[derive(Debug)]
pub struct ExtensionDiscardDto {
    pub name: String,
    pub reason: ExtensionDamageDto,
    pub decision: u64,
}

#[derive(Debug)]
pub struct ExtensionSettingsDto {
    pub installed: ExtensionCopyDto,
    pub choices: Option<ExtensionChoicesDto>,
    pub reason: Option<ExtensionStopDto>,
    /// Approximate signed bytes in the saved channel, across formats.
    pub own_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// A verified copy outside the pinned example can only be removed.
    pub decision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionChoicesDto {
    /// Empty for a network directory. A directory has no space allowance.
    pub channel: String,
    pub read: bool,
    pub mark: bool,
    pub random: bool,
    pub local_date: bool,
    pub sources: Option<ExtensionSourcesDto>,
    pub records: Option<ExtensionRecordAccessDto>,
    pub submit: Option<bool>,
    pub post_answer: bool,
    pub space_mb: u32,
    pub on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtensionViewDto {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub dark: bool,
    pub focused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionRoleDto {
    Text,
    Button,
    Checkbox,
    Field,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionLeafDto {
    pub role: ExtensionRoleDto,
    pub key: u32,
    pub label: String,
    pub enabled: bool,
    pub checked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionDrawingErrorDto {
    Invalid,
    Newer,
    TooMuch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionDrawingDto {
    pub exposure: u64,
    pub revision: u64,
    pub rows: Vec<Vec<ExtensionLeafDto>>,
    pub error: Option<ExtensionDrawingErrorDto>,
    pub list: Option<ExtensionListDto>,
    pub directory: Option<ExtensionDirectoryDto>,
    pub calendar: Option<ExtensionCalendarDto>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionCalendarDto {
    pub year: u16,
    pub month: u8,
    pub step: ExtensionCalendarStepDto,
    pub first_day: u8,
    pub last_day: u8,
    pub more: bool,
    pub rules: Vec<ExtensionFieldDto>,
    pub events: Vec<ExtensionEventDto>,
    pub unreadable: Vec<ExtensionUnreadableEventDto>,
    pub more_unreadable: bool,
    /// Bytes left for the two integers and the encoded known strings.
    pub budget: u32,
    pub readers: Option<ReaderWarningDto>,
    pub notice: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionCalendarStepDto {
    Month,
    Week,
    Day,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionUnreadableEventDto {
    pub target: String,
    pub author: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionFieldDto {
    pub label: String,
    pub multiline: bool,
    pub mandatory: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionEventDto {
    /// Native draft identity. Never supplied to the guest.
    pub target: String,
    /// Even an edit to an unknown field invalidates a pending confirmation.
    pub version: String,
    pub author: String,
    pub damaged: bool,
    pub value: ExtensionEventValueDto,
    /// Includes the cost of retaining any fields from a newer editor.
    pub budget: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionEventValueDto {
    pub all_day: bool,
    pub start: i64,
    pub end: i64,
    pub fields: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionCalendarActionDto {
    Previous,
    Next,
    Today,
    Create,
    CreateAnyway,
    Edit,
    Remove,
    Narrow,
    WholeMonth,
}

pub struct ExtensionCalendarPressDto {
    pub exposure: u64,
    pub revision: u64,
    pub action: ExtensionCalendarActionDto,
    pub action_id: Option<String>,
    pub target: Option<String>,
    pub value: Option<ExtensionEventValueDto>,
}

/// Only Lalia sees the native destinations. The worker can return an
/// ordered subset of the references it just received, without captions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionDirectoryDto {
    pub entries: Vec<ExtensionDestinationDto>,
    pub more: bool,
    pub back: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionDestinationDto {
    pub person: bool,
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionDirectoryActionDto {
    Open,
    More,
    First,
}

pub struct ExtensionDirectoryPressDto {
    pub exposure: u64,
    pub revision: u64,
    pub action: ExtensionDirectoryActionDto,
    /// Zero-based position in the displayed order, or zero for paging.
    pub index: u32,
}

/// Native choices belong to the current drawing. The guest never supplies
/// an author's name, an original reference or a button that starts a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionListDto {
    pub readers: Option<ReaderWarningDto>,
    pub named: bool,
    pub opened: Option<ExtensionStartDto>,
    pub selected: bool,
    pub waiting: bool,
    pub missing: u32,
    pub choices: Vec<ExtensionStartDto>,
    pub more: bool,
    pub back: bool,
    pub notice: Option<String>,
}

/// Native UI only. Do not include these names in the worker request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReaderWarningDto {
    pub old: Vec<String>,
    pub unknown: Vec<String>,
    pub inline: Vec<String>,
}

#[cfg(feature = "installed-extensions")]
impl ReaderWarningDto {
    pub(crate) fn for_channel(
        node: &lalia_node::sync::Node,
        chat: lalia_node::AudienceId,
        kind: lalia_node::sync::readers::ReaderKind,
    ) -> Option<Self> {
        let warning = node.reader_warning(chat, kind).ok()?;
        if !warning.ask() && warning.inline.is_empty() {
            return None;
        }
        let directory = node.directory().ok()?;
        let name = |id| {
            directory
                .member_name(id)
                .map(str::to_owned)
                .unwrap_or_else(|| hex::encode(&id.as_bytes()[..4]))
        };
        Some(Self {
            old: warning.old.into_iter().map(name).collect(),
            unknown: warning.unknown.into_iter().map(name).collect(),
            inline: warning.inline.into_iter().map(name).collect(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionStartDto {
    pub author: String,
    pub stamp_ms: i64,
    pub title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionListActionDto {
    Start,
    Open,
    More,
    First,
    StartAnyway,
    Rename,
}

/// The host recovers the operation from the displayed control.
pub struct ExtensionActionDto {
    pub action_id: String,
    pub exposure: u64,
    pub revision: u64,
    /// Open uses the zero-based index in choices. Other native buttons
    /// use zero. Without a native action this is a guest control key.
    pub control: u32,
    pub list: Option<ExtensionListActionDto>,
    pub text: Option<String>,
    pub checked: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionPhaseDto {
    Off,
    Starting,
    On,
    Stopping,
    Failed,
    WaitingHistory,
    WaitingOpen,
    WaitingCapacity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionSpaceDto {
    Near,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, minicbor::Encode, minicbor::Decode)]
#[cbor(index_only)]
pub enum ExtensionStopDto {
    #[n(0)]
    Cleanup,
    #[n(1)]
    MissingWorker,
    #[n(2)]
    InvalidWorker,
    #[n(3)]
    DamagedCopy,
    #[n(4)]
    Unavailable,
    #[n(5)]
    Crashed,
    #[n(6)]
    TooSlow,
    #[n(7)]
    AccessLost,
    #[n(8)]
    SaveFailed,
}

/// The list is complete. An omitted run reuses the acknowledged view
/// with the same instance and revision. A lost frame forces a full view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionFrameDto {
    pub instance: u64,
    pub revision: u64,
    pub run: Option<ExtensionRunDto>,
}

/// Item IDs refer only to that frame's ordinary
/// Chat page, including rows omitted because the app already has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionRunDto {
    /// Stable through displacement, never reused for a new grant.
    pub grant: u64,
    pub instance: u64,
    pub copy: ExtensionCopyDto,
    pub choices: ExtensionChoicesDto,
    pub phase: ExtensionPhaseDto,
    pub reason: Option<ExtensionStopDto>,
    pub space: Option<ExtensionSpaceDto>,
    pub marked: Vec<String>,
    pub drawing: Option<ExtensionDrawingDto>,
}

/// The window and monotonically increasing submission identify a local
/// request, including withdrawal if bridge calls arrive out of order.
pub struct ExtensionSubmissionDto {
    pub window: String,
    pub submission: u64,
    pub grant: u64,
    pub copy: ExtensionCopyDto,
    pub channel: String,
    /// Confirm the choice displayed at Submit, never grant it here.
    pub post_answer: bool,
    /// Reuse only this window's frozen answer, without calling the guest.
    pub retry: bool,
    /// None withdraws this submission. An empty argument is still a request.
    pub argument: Option<String>,
}

pub struct ExtensionAnswerDto {
    pub title: String,
    pub lines: Vec<String>,
    /// None for a private card, false for a refused frozen post.
    pub posted: Option<bool>,
}

/// Keep the answer on the submitting call. Other windows observing the
/// same grant receive its phase changes, never this window's private text.
pub async fn submit_extension_command(
    session_id: u64,
    request: ExtensionSubmissionDto,
) -> Result<Option<ExtensionAnswerDto>, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::submit(session_id, request).await;
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, request);
        Err(ExtensionFailureDto::Unavailable)
    }
}

/// A restored pane can be visible before there is a worker instance.
/// This asks the host to check its own saved choice; it grants no rights.
pub fn resume_extension(session_id: u64, exposure: u64, keys: Vec<String>) {
    #[cfg(feature = "installed-extensions")]
    if let Ok(rt) = super::get_session(session_id)
        && let Some(controls) = &rt.extensions
    {
        let changed = rt.show_tx.send_if_modified(|show| {
            if exposure <= show.extension_panes.0 {
                return false;
            }
            show.extension_panes = (exposure, keys);
            true
        });
        if changed {
            let panes = rt.show_tx.borrow().extension_panes.clone();
            controls.runner.exposed(&panes);
        }
    }
    #[cfg(not(feature = "installed-extensions"))]
    let _ = (session_id, exposure, keys);
}

/// None withdraws the exposure, including on close. Later reports win
/// even when bridge calls complete out of order.
pub fn show_extension_pane(
    session_id: u64,
    instance: u64,
    key: String,
    exposure: u64,
    view: Option<ExtensionViewDto>,
) -> Result<(), ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::pane(session_id, &key)?.expose(instance, exposure, view);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, instance, key, exposure, view);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn activate_extension_calendar(
    session_id: u64,
    instance: u64,
    key: String,
    press: ExtensionCalendarPressDto,
) -> Result<(), ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::pane(session_id, &key)?.calendar_press(instance, press);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, instance, key, press);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn select_extension_destination(
    session_id: u64,
    instance: u64,
    key: String,
    press: ExtensionDirectoryPressDto,
) -> Result<Option<ExtensionDestinationDto>, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::pane(session_id, &key)?.select_directory(instance, press);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, instance, key, press);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn activate_extension_control(
    session_id: u64,
    instance: u64,
    key: String,
    action: ExtensionActionDto,
) -> Result<(), ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::pane(session_id, &key)?.activate(instance, action);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, instance, key, action);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn extensions_available(session_id: u64) -> bool {
    #[cfg(feature = "installed-extensions")]
    return host::available(session_id);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = session_id;
        false
    }
}

pub fn open_extension(session_id: u64) -> Result<u64, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::open(session_id);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = session_id;
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub async fn inspect_extension(
    session_id: u64,
    panel: u64,
    index: u32,
    file: FileDto,
    changed: i64,
) -> Result<ExtensionReviewDto, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return super::runtime()
        .spawn_blocking(move || host::inspect(session_id, panel, index, &file, changed))
        .await
        .map_err(|_| ExtensionFailureDto::Changed)?;
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, index, file, changed);
        Err(ExtensionFailureDto::Unavailable)
    }
}

/// Only a complete inspection can report absence.
pub fn extension_status(
    session_id: u64,
    panel: u64,
    name: String,
) -> Result<Option<ExtensionCopyDto>, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::status(session_id, panel, &name);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, name);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn review_extension_removal(
    session_id: u64,
    panel: u64,
    name: String,
    pin: String,
) -> Result<ExtensionRemovalDto, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::removal(session_id, panel, &name, &pin);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, name, pin);
        Err(ExtensionFailureDto::Unavailable)
    }
}

/// The resulting installed copy, or none after removal.
pub fn confirm_extension(
    session_id: u64,
    panel: u64,
    decision: u64,
) -> Result<Option<ExtensionCopyDto>, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::confirm(session_id, panel, decision);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, decision);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn close_extension(session_id: u64, panel: u64) {
    #[cfg(feature = "installed-extensions")]
    host::close(session_id, panel);
    #[cfg(not(feature = "installed-extensions"))]
    let _ = (session_id, panel);
}

/// Install or replace and remember the displayed choices, including On.
pub fn install_extension(
    session_id: u64,
    panel: u64,
    decision: u64,
    choices: ExtensionChoicesDto,
) -> Result<ExtensionCopyDto, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::install(session_id, panel, decision, choices);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, decision, choices);
        Err(ExtensionFailureDto::Unavailable)
    }
}

/// Does not change the current review or attempt setup or cleanup.
pub fn extension_notice(
    session_id: u64,
    panel: u64,
) -> Result<Option<ExtensionNoticeDto>, ExtensionFailureDto> {
    #[cfg(all(windows, feature = "installed-extensions"))]
    return host::notice(session_id, panel);
    #[cfg(not(all(windows, feature = "installed-extensions")))]
    {
        let _ = (session_id, panel);
        Ok(None)
    }
}

/// List slots without creating any decision or launching any worker.
pub fn extension_library(
    session_id: u64,
    panel: u64,
) -> Result<Vec<ExtensionSlotDto>, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::library(session_id, panel);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn select_extension_settings(
    session_id: u64,
    panel: u64,
    copy: ExtensionCopyDto,
) -> Result<ExtensionSettingsDto, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::review_settings(session_id, panel, Some(&copy))?
        .ok_or(ExtensionFailureDto::Changed);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, copy);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn select_damaged_extension(
    session_id: u64,
    panel: u64,
    name: String,
) -> Result<ExtensionDiscardDto, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::damaged(session_id, panel, Some(&name));
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, name);
        Err(ExtensionFailureDto::Unavailable)
    }
}

/// Issue one decision only when the library has a single installed copy.
pub fn extension_settings(session_id: u64, panel: u64) -> Result<u64, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::settings(session_id, panel);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel);
        Err(ExtensionFailureDto::Unavailable)
    }
}

/// Discover the installed copy and issue its controls in one inspection.
pub fn review_extension_settings(
    session_id: u64,
    panel: u64,
) -> Result<Option<ExtensionSettingsDto>, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::review_settings(session_id, panel, None);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel);
        Err(ExtensionFailureDto::Unavailable)
    }
}

/// A damaged slot has no verified publisher or rights. Only its removal
/// can be confirmed, and only while the same damage is present.
pub fn review_damaged_extension(
    session_id: u64,
    panel: u64,
) -> Result<ExtensionDiscardDto, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::damaged(session_id, panel, None);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn change_extension(
    session_id: u64,
    panel: u64,
    decision: u64,
    choices: ExtensionChoicesDto,
) -> Result<(), ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::change(session_id, panel, decision, choices);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, decision, choices);
        Err(ExtensionFailureDto::Unavailable)
    }
}

pub fn switch_extension(
    session_id: u64,
    panel: u64,
    decision: u64,
    on: bool,
) -> Result<(), ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::switch(session_id, panel, decision, on);
    #[cfg(not(feature = "installed-extensions"))]
    {
        let _ = (session_id, panel, decision, on);
        Err(ExtensionFailureDto::Unavailable)
    }
}
