//! Typed refusals and conversions at the application boundary.
use lalia_node::fido2::ProviderError;
use lalia_node::roster::{RosterError, RosterIgnoreReason};
use lalia_node::{
    AudienceId, DeviceId, DmError, DmRecoveryError, EnrollmentError, RecordTooLarge, WireError,
};

#[derive(Debug, PartialEq, Eq)]
pub enum ApiError {
    InvalidIdentity,
    IncompatibleStore(String),
    ProfileInUse,
    ProfileNotJoined,
    ProfileNotPrepared,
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
            Self::InvalidIdentity => f.write_str("damaged or unreadable identity"),
            Self::IncompatibleStore(reason) => write!(f, "incompatible profile: {reason}"),
            Self::ProfileInUse => f.write_str("this profile is already open in another Lalia"),
            Self::ProfileNotJoined => f.write_str("this profile has not joined a network yet"),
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
            Self::Rejected(reason) => write!(f, "rejected: {reason:?}"),
            Self::Ignored(reason) => write!(f, "ignored: {reason:?}"),
            Self::AudienceRejected(aud, reason) => {
                write!(f, "candidate audience {aud:?} rejected: {reason:?}")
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
