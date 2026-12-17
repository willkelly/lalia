//! Calendar operations reuse General's signed admission, removal cut,
//! durable checkpoint, sealed archive and ordinary delivery path.
use super::{
    Chat, Directory, Envelope, History, Id, Result, SigningKey, Zeroizing, invalid, io, now,
};
use lalia_core::{
    GENERAL_CHAT,
    calendar::{Error, network::Agenda},
};
use serde_json::{Value, json};

#[derive(Default)]
pub(in crate::network) struct Calendar {
    cached: Option<(Id, Option<Id>, Agenda)>,
    error: Option<Error>,
}

impl Calendar {
    fn agenda(&mut self, chat: &Chat, directory: &Directory) -> io::Result<&Agenda> {
        let tip = directory.roster.tip();
        // The General feed appends once per newly installed signed event,
        // including gap fills. Rewrapping an existing event cannot change
        // its body. Only roster changes can revoke a previously held row.
        let last = chat.feed.ids().next_back().copied();
        if self
            .cached
            .as_ref()
            .is_none_or(|(prior, event, _)| *prior != tip || *event != last)
        {
            self.cached = Some((
                tip,
                last,
                chat.channel.calendar(&directory.roster).map_err(invalid)?,
            ));
        }
        Ok(&self.cached.as_ref().unwrap().2)
    }

    pub(in crate::network) fn edit(
        &mut self,
        chat: Option<&mut Chat>,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        action: Value,
    ) -> Result<()> {
        let Some((chat, grant)) = chat
            .filter(|c| c.position.is_some() && directory.roster.general_calendar())
            .zip(directory.local_grant(history.local))
        else {
            self.error = Some(Error::NotAllowed);
            return Err("Calendar editing is unavailable.".into());
        };
        let local = directory
            .roster
            .stable_account(&grant.account)
            .ok_or("Unknown calendar account")?;
        let body = match self.agenda(chat, directory)?.prepare(local, action) {
            Ok(None) => return Ok(()),
            Ok(Some(operation)) => operation,
            Err(error) => {
                self.error = Some(error);
                return Err("Calendar change refused.".into());
            }
        };
        let received = now();
        let message = Envelope {
            id: format!("calendar-{}", hex::encode(rand::random::<Id>())),
            chat: GENERAL_CHAT.into(),
            text: "calendar".into(),
            reply: None,
            ts: Some(received),
            extensions: Default::default(),
        };
        let inner = Zeroizing::new(
            chat.channel
                .compose_calendar(&directory.roster, &grant, key, &message, body)
                .map_err(|_| {
                    self.error = Some(Error::InvalidEvent);
                    "Cannot publish this calendar change."
                })?,
        );
        chat.commit_local(history, directory, key, &inner, received)
    }

    pub(in crate::network) fn decorate(
        &mut self,
        snapshot: &mut Value,
        chat: Option<&Chat>,
        history: &History,
        directory: &Directory,
        editable: bool,
    ) -> io::Result<()> {
        if let Some(error) = self.error.take() {
            snapshot["error_kind"] = json!(error);
        }
        if let Some(chat) = chat.filter(|_| directory.roster.general_calendar())
            && let Some(revision) = directory
                .roster
                .historical_account(history.local.as_bytes())
            && let Some(local) = directory.roster.stable_account(&revision)
        {
            let agenda = self.agenda(chat, directory)?;
            snapshot["calendar"] =
                Value::Array(agenda.rows(local, editable && chat.position.is_some()));
        }
        Ok(())
    }
}
