//! The one place where a refusal becomes a sentence for the person. The app
//! shows it as it is. `refusals.txt` lists them all for the test of the app.
use super::RefusalKindDto as Kind;
use crate::error::{ApiError, Reason};
use lalia_node::roster::RosterError;
use lalia_node::sync::profile::ChannelRefusal;
use lalia_node::{CommandRefusal, StageError};

/// A confirmed permanent deletion must never turn into a withdrawal alone.
pub(super) fn changed_post() -> (Kind, String) {
    (Kind::Changed, "This changed just now. Look again.".into())
}

/// A command on a message or a setting.
pub(super) fn command<R: Reason>(refusal: &CommandRefusal<R>) -> (Kind, String) {
    use CommandRefusal as C;
    let (kind, sentence) = match refusal {
        C::Feature(reason) => {
            let kind = if reason.changed_meanwhile() {
                Kind::Changed
            } else {
                Kind::Feature
            };
            return (kind, reason.to_string());
        }
        C::NotOpenYet { .. } => (Kind::Later, "Getting this chat ready…"),
        C::DiskFull => (
            Kind::Later,
            "Not saved: your disk is full. Free some space, then try again.",
        ),
        C::StoreError(_) | C::Staging(StageError::EntropyUnavailable) => {
            (Kind::Later, "Not saved yet. Try again in a moment.")
        }
        C::NoAccess => (Kind::NoAccess, "You do not have access to this chat."),
        C::NotFound => (Kind::NotFound, "This message is not on this device."),
        C::Deleted => (Kind::NotFound, "This was deleted."),
        C::Conflict(_) => (Kind::Conflict, "This was already saved with other content."),
        C::RecordTooLarge(_) => (Kind::TooLarge, "This is too large to send."),
        C::FromFuture { .. } | C::BaseGone { .. } | C::FingerprintMismatch => (
            Kind::BaseChanged,
            "The text that you changed is not here any more.",
        ),
        C::StampOverflow | C::Failed | C::Staging(_) => (Kind::Other, "This could not be saved."),
    };
    (kind, sentence.into())
}

/// A change of a channel.
pub(super) fn channel(error: &ApiError) -> (Kind, String) {
    let sentence = match error {
        ApiError::Channel(reason) => {
            let kind = match reason {
                ChannelRefusal::Made(_) => Kind::Conflict,
                ChannelRefusal::Name
                | ChannelRefusal::NotFound
                | ChannelRefusal::General
                | ChannelRefusal::Renamed(_) => Kind::Feature,
            };
            return (kind, error.to_string());
        }
        ApiError::Rejected(RosterError::UnauthorizedActor) => {
            "Only the person who made this network and its admins can change \
             its channels."
        }
        ApiError::Rejected(RosterError::UnconfirmedDevice) => {
            "Confirm this device on your other one first."
        }
        ApiError::NoRosterSigner | ApiError::Rejected(RosterError::WrongSigner) => {
            "Only the person who made this network can change its channels, \
             and only on the device where they made it."
        }
        ApiError::RecordTooLarge(_) | ApiError::Rejected(RosterError::LimitExceeded) => {
            "This network has no room for another channel."
        }
        ApiError::Rejected(RosterError::UnknownVariant) => {
            "This network was changed by a newer Lalia. Update Lalia first."
        }
        // The app says the same if there is no answer at all.
        ApiError::Other(_) => "Lalia could not tell whether this worked. Try again.",
        // The rest cannot come from a change of a channel, or says nothing
        // that a person could act on.
        ApiError::Rejected(_)
        | ApiError::InvalidIdentity
        | ApiError::NewerProfile
        | ApiError::Unreadable(_)
        | ApiError::IncompatibleStore(_)
        | ApiError::ProfileInUse
        | ApiError::DatabaseLost
        | ApiError::Damaged { .. }
        | ApiError::NoServiceTime
        | ApiError::ProfileNotJoined
        | ApiError::ProfileNotPrepared
        | ApiError::ProfileNotFounder
        | ApiError::ReaderEnrolled { .. }
        | ApiError::ReaderConfirmationRefused { .. }
        | ApiError::Wire(_)
        | ApiError::Ignored(_)
        | ApiError::AudienceRejected(..)
        | ApiError::Dm(_)
        | ApiError::Enrollment(_)
        | ApiError::Provider(_)
        | ApiError::Recovery(_)
        | ApiError::RosterUnavailable
        | ApiError::Fido2Disabled => "The channels could not be changed. Nothing was saved.",
    };
    (Kind::Feature, sentence.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_node::{
        AudienceId, ChatRefuse, NoteRefuse, PersonalRefuse, RecordTooLarge, WireError,
    };

    /// The app reads the same list and brings each line to the screen.
    #[test]
    fn every_refusal_is_a_sentence_in_the_list() {
        use CommandRefusal as C;
        let large = RecordTooLarge {
            actual: 2,
            limit: 1,
        };
        let chat = [
            C::NoAccess,
            C::NotOpenYet { done: 1, total: 2 },
            C::NotFound,
            C::Deleted,
            C::StampOverflow,
            C::Failed,
            C::Conflict(None),
            C::Conflict(Some(vec![1])),
            C::FromFuture {
                base_nr: 2,
                max_nr: 1,
            },
            C::BaseGone { base_nr: 1 },
            C::FingerprintMismatch,
            C::Feature(ChatRefuse::TargetMissing),
            C::Feature(ChatRefuse::Deleted),
            C::Feature(ChatRefuse::NotCreator),
            C::Feature(ChatRefuse::NotABridge),
            C::Feature(ChatRefuse::Newer),
            C::Feature(ChatRefuse::Changed),
            C::Feature(ChatRefuse::Reaction),
            C::Feature(ChatRefuse::EncodeFailed),
            C::RecordTooLarge(large),
            C::Staging(StageError::EntropyUnavailable),
            C::Staging(StageError::BlindPeer),
            C::StoreError("disk I/O error (code 10)".into()),
            C::DiskFull,
        ];
        let notes = [
            C::Feature(NoteRefuse::NoBeginning),
            C::Feature(NoteRefuse::BaseGone),
            C::Feature(NoteRefuse::Outside),
            C::Feature(NoteRefuse::EncodeFailed),
        ];
        let id = AudienceId::from_bytes([0; 32]);
        let channels = [
            ApiError::Channel(ChannelRefusal::Name),
            ApiError::Channel(ChannelRefusal::NotFound),
            ApiError::Channel(ChannelRefusal::General),
            ApiError::Channel(ChannelRefusal::Made("tea".into())),
            ApiError::Channel(ChannelRefusal::Renamed("tea".into())),
            ApiError::NoRosterSigner,
            ApiError::Rejected(RosterError::UnauthorizedActor),
            ApiError::Rejected(RosterError::WrongSigner),
            ApiError::Rejected(RosterError::UnconfirmedDevice),
            ApiError::Rejected(RosterError::LimitExceeded),
            ApiError::Rejected(RosterError::UnknownVariant),
            ApiError::Rejected(RosterError::VersionOverflow),
            ApiError::Rejected(RosterError::DuplicateAudience(id)),
            ApiError::RecordTooLarge(large),
            ApiError::AudienceRejected(id, RosterError::LimitExceeded),
            ApiError::Wire(WireError::BadSignature),
            ApiError::RosterUnavailable,
            ApiError::Other("unknown session 8".into()),
        ];
        let mut lines: Vec<_> = chat
            .iter()
            .map(command)
            .chain([changed_post()])
            .chain([command(&C::Feature(PersonalRefuse::Encoding))])
            .chain(notes.iter().map(command))
            .map(|(kind, text)| format!("message {kind:?}: {text}\n"))
            .chain(
                channels
                    .iter()
                    .map(channel)
                    .map(|(kind, text)| format!("channel {kind:?}: {text}\n")),
            )
            .collect();
        lines.sort();
        lines.dedup();
        assert_eq!(lines.concat(), include_str!("refusals.txt"));
    }
}
