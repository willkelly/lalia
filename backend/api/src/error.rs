//! Typed refusals and conversions at the application boundary.
use lalia_node::fido2::ProviderError;
use lalia_node::roster::{RosterError, RosterIgnoreReason};
use lalia_node::sync::profile::ChannelRefusal;
use lalia_node::{
    AudienceId, DeviceId, DmError, DmRecoveryError, EnrollmentError, RecordTooLarge, WireError,
};

#[derive(Debug, PartialEq, Eq)]
pub enum ApiError {
    InvalidIdentity,
    NewerProfile,
    /// The system does not let us open a file of the profile, and why.
    Unreadable(String),
    IncompatibleStore(String),
    ProfileInUse,
    ProfileNotJoined,
    ProfileNotPrepared,
    DatabaseLost,
    /// The person decides. Without a way back no service can give this profile
    /// the newest roster.
    Damaged {
        way_back: bool,
    },
    NoServiceTime,
    ProfileNotFounder,
    RecordTooLarge(RecordTooLarge),
    ReaderEnrolled {
        user: [u8; 32],
        reader_device: DeviceId,
        reason: Box<ApiError>,
    },
    ReaderConfirmationRefused {
        audience: AudienceId,
        reader: DeviceId,
    },
    Wire(WireError),
    Rejected(RosterError),
    Ignored(RosterIgnoreReason),
    AudienceRejected(AudienceId, RosterError),
    Channel(ChannelRefusal),
    Dm(DmError),
    Enrollment(EnrollmentError),
    Provider(ProviderError),
    Recovery(DmRecoveryError),
    RosterUnavailable,
    NoRosterSigner,
    Fido2Disabled,
    Other(String),
}

impl From<String> for ApiError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<WireError> for ApiError {
    fn from(error: WireError) -> Self {
        if let WireError::RecordTooLarge(size) = error {
            Self::RecordTooLarge(size)
        } else {
            Self::Wire(error)
        }
    }
}

impl From<RosterError> for ApiError {
    fn from(reason: RosterError) -> Self {
        if let RosterError::Wire(error @ WireError::RecordTooLarge(_)) = reason {
            error.into()
        } else {
            Self::Rejected(reason)
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidIdentity => f.write_str(
                "damaged identity: the file with the keys of this device is damaged or gone, and \
                 nobody else has these keys. Nothing in this profile was changed.",
            ),
            Self::NewerProfile => f.write_str(
                "This profile was last used by a newer Lalia. Update Lalia to open it. Nothing \
                 in it was changed.",
            ),
            Self::Unreadable(reason) | Self::IncompatibleStore(reason) => {
                write!(f, "cannot open this profile: {reason}")
            }
            Self::ProfileInUse => f.write_str("this profile is already open in another Lalia"),
            Self::ProfileNotJoined => f.write_str("this profile has not joined a network yet"),
            Self::DatabaseLost => f.write_str(
                "the database of this profile is missing or empty; what is left of it stays in \
                 its folder; put lalia.sqlite3 back from a copy, or join the network again",
            ),
            Self::Damaged { .. } => f.write_str(
                "the messages or keys in the database of this profile are damaged; nothing was \
                 changed",
            ),
            Self::NoServiceTime => {
                f.write_str("The sign-in service did not say what time it is. Try again later.")
            }
            Self::ProfileNotPrepared => f.write_str("this profile is not prepared to join yet"),
            Self::ProfileNotFounder => f.write_str("this profile was prepared to join a network"),
            Self::RecordTooLarge(size) => size.fmt(f),
            Self::ReaderConfirmationRefused { audience, reader } => {
                write!(f, "cannot confirm reader {reader:?} in {audience:?}")
            }
            Self::ReaderEnrolled {
                user,
                reader_device,
                reason,
            } => write!(
                f,
                "credential created for user {} (reader {}), but roster update failed: {reason}",
                hex::encode(user),
                hex::encode(reader_device.as_bytes())
            ),
            Self::Provider(reason) => reason.fmt(f),
            Self::Recovery(reason) => write!(f, "FIDO2 recovery rejected: {reason}"),
            Self::NoRosterSigner => f.write_str("roster signer unavailable"),
            Self::RosterUnavailable => f.write_str("roster body unavailable"),
            Self::Wire(reason) => write!(f, "{reason}"),
            Self::Rejected(RosterError::RevokedDeviceReactivated(_)) => f.write_str(
                "This device was removed from the network. Sign in again on it. It then gets \
                 new keys.",
            ),
            Self::Rejected(RosterError::DuplicateDevice(_)) => f.write_str(
                "This device already belongs to somebody else in this network. Sign in again \
                 with a profile of your own.",
            ),
            Self::Rejected(RosterError::BridgeBefore) => f.write_str(
                "A bridge was here before. Letting in a new one isn't built yet: it would \
                 write every message a second time.",
            ),
            Self::Rejected(reason) => write!(f, "rejected: {reason:?}"),
            Self::Ignored(reason) => write!(f, "ignored: {reason:?}"),
            Self::AudienceRejected(aud, reason) => {
                write!(f, "candidate audience {aud:?} rejected: {reason:?}")
            }
            Self::Channel(ChannelRefusal::Name) => {
                f.write_str("Use one line of up to 400 bytes for the name of the channel.")
            }
            Self::Channel(ChannelRefusal::NotFound) => {
                f.write_str("This channel cannot be changed.")
            }
            Self::Channel(ChannelRefusal::General) => f.write_str("General can't be archived."),
            Self::Channel(ChannelRefusal::Made(name)) => write!(
                f,
                "An earlier try already made the channel “{name}”. \
                 Create again to make this one too."
            ),
            Self::Channel(ChannelRefusal::Renamed(name)) => {
                write!(f, "Somebody has renamed this channel to “{name}”.")
            }
            Self::Dm(reason) => reason.fmt(f),
            Self::Enrollment(reason) => {
                write!(f, "FIDO2 enrollment rejected before key touch: {reason:?}")
            }
            Self::Fido2Disabled => f.write_str("libfido2 feature not enabled in this build"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ApiError {}

// Some session operations return string errors.
impl From<ApiError> for String {
    fn from(error: ApiError) -> Self {
        error.to_string()
    }
}

/// Why a feature refuses, in its own words. Not in `api`: the generator of the
/// bridge would hand it to the app.
pub(crate) trait Reason: std::fmt::Display {
    fn changed_meanwhile(&self) -> bool {
        false
    }
}
impl Reason for lalia_node::PersonalRefuse {}
impl Reason for lalia_node::FoldersRefuse {}
#[cfg(feature = "installed-extensions")]
impl Reason for lalia_node::sync::app_writer::AppRefuse {}
/// What others write meanwhile goes into the note beside it.
impl Reason for lalia_node::NoteRefuse {}
/// Read marks have no reason of a feature.
impl Reason for std::convert::Infallible {}
impl Reason for lalia_node::ChatRefuse {
    fn changed_meanwhile(&self) -> bool {
        matches!(self, Self::Changed)
    }
}
