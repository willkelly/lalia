//! Public channels share General's signed stream, but each creation has
//! its own timeline and local display boundary.
use super::*;
use lalia_core::{
    GENERAL_CHAT,
    history::channel::{Row, native_chat},
    safe::Wire,
};
use serde_json::Value;

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    CreateChannel {
        id: String,
        name: String,
        #[serde(rename = "seq")]
        _seq: Option<u64>,
    },
}

impl Chat {
    pub(in crate::network) fn can_write_channels(&self, directory: &Directory) -> bool {
        self.position.is_some() && directory.roster.general_channels()
    }

    // A locally readable creation can lack its sender grant. Do not
    // queue dependent posts until peers can obtain the creation too.
    pub(in crate::network) fn check_channel_delivery(
        &self,
        directory: &Directory,
        scope: &Id,
    ) -> Result<()> {
        if !self.channel.offers_channel(&directory.roster, scope) {
            return Err("Unknown channel".into());
        }
        if self.evidence(directory, scope).is_none() {
            return Err("Cannot forward the channel creation. Sync with a peer or restore the missing sender grant from backup.".into());
        }
        Ok(())
    }

    pub(in crate::network) fn create_channel(
        &mut self,
        history: &mut History,
        directory: &Directory,
        key: &SigningKey,
        command: Value,
    ) -> Result<String> {
        let Command::CreateChannel { id, name, .. } = serde_json::from_value(command)?;
        if self.position.is_none() {
            return Err(super::super::PAUSED.into());
        }
        if !directory.roster.general_channels() {
            return Err("Public channels are not enabled in this network.".into());
        }
        let grant = directory
            .local_grant(history.local)
            .ok_or("No permission to create a channel")?;
        let received = now();
        let post = Envelope {
            chat: GENERAL_CHAT.into(),
            id,
            text: name,
            reply: None,
            ts: Some(received),
            extensions: Default::default(),
        };
        let inner = Zeroizing::new(
            self.channel
                .compose_channel_create(&directory.roster, &grant, key, &post)
                .map_err(|_| "Cannot create this channel. Check the name or start a new draft.")?,
        );
        self.commit_local(history, directory, key, &inner, received)?;

        // An exact retry can be much older than the writer checkpoint.
        // Match the signed bytes even if a fork reused the same client ID.
        let wire = Wire::wrap(&inner).ok_or("Invalid channel creation")?;
        let scope = self
            .native_channels(directory)?
            .channels
            .into_keys()
            .find(|event| self.channel.history().packet(event) == Some(&wire))
            .ok_or("The created channel is no longer available.")?;
        self.check_channel_delivery(directory, &scope)?;
        Ok(native_chat(&scope))
    }

    pub(in crate::network) fn native_channels(
        &self,
        directory: &Directory,
    ) -> io::Result<NativeChannels> {
        if !directory.roster.general_channels() {
            return Ok(NativeChannels::default());
        }
        let mut native = self
            .channel
            .native_channels_for_reader(&directory.roster, self.local.as_bytes())
            .map_err(invalid)?;
        for (&scope, channel) in &mut native.channels {
            self.channel_displays.decorate(scope, &mut channel.rows);
        }
        Ok(native)
    }

    pub(in crate::network) fn native_rows(
        &self,
        directory: &Directory,
        scope: Id,
    ) -> Result<Vec<Row>> {
        let channel = self
            .native_channels(directory)?
            .channels
            .remove(&scope)
            .ok_or("Unknown channel")?;
        Ok(channel.rows)
    }
}
