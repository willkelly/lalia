//! The same calls in every app. Only the installed Linux build
//! can open a panel, and only in a local founder session.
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionCopyDto {
    pub name: String,
    pub publisher: String,
    pub digest: String,
    pub bytes: u32,
}

#[derive(Debug)]
pub struct ExtensionReviewDto {
    pub incoming: ExtensionCopyDto,
    pub installed: Option<ExtensionCopyDto>,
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

#[derive(Debug)]
pub struct ExtensionSettingsDto {
    pub installed: ExtensionCopyDto,
    /// A verified copy outside the pinned example can only be removed.
    pub decision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionChoicesDto {
    pub channel: String,
    pub read: bool,
    pub mark: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionPhaseDto {
    Off,
    Starting,
    On,
    Stopping,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionStopDto {
    Cleanup,
    MissingWorker,
    InvalidWorker,
    DamagedCopy,
    Unavailable,
    Crashed,
    TooSlow,
}

/// Complete on every frame. Item IDs refer only to that frame's ordinary
/// Chat page, including rows omitted because the app already has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionRunDto {
    pub instance: u64,
    pub copy: ExtensionCopyDto,
    pub choices: ExtensionChoicesDto,
    pub phase: ExtensionPhaseDto,
    pub reason: Option<ExtensionStopDto>,
    pub marked: Vec<String>,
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

pub fn inspect_extension(
    session_id: u64,
    panel: u64,
    index: u32,
    file: FileDto,
    changed: i64,
) -> Result<ExtensionReviewDto, ExtensionFailureDto> {
    #[cfg(feature = "installed-extensions")]
    return host::inspect(session_id, panel, index, &file, changed);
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

/// Install or replace and remember these choices, initially off.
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

/// Issue one decision for the installed signed example. No activation.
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
    return host::review_settings(session_id, panel);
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
