//! The member's own interpretation of a signed origin. A writer name,
//! thread root or forwarded message never establishes a reply.
use super::*;
use lalia_contract::{ItemRowView, ItemStatus, WindowRow};
use lalia_features::{ChatFeature, ChatItemData, decode_chat_item_key};
use lalia_proto::chat::{AuthorId, ChatPayload};
use lalia_proto::roster::RosterState;

pub(super) struct Choice {
    pub token: (AudienceId, u64, u64),
    pub value: Option<(u64, i64)>,
}

/// A page needs only the message numbers of the parents written by the
/// selected person. Never keep the parents' text or follow a second link.
#[derive(Default)]
pub(super) struct Links {
    pub writer: Option<u64>,
    pub parents: BTreeMap<Vec<u8>, u64>,
}

pub(super) fn parent_key<'a>(roster: &RosterState, key: Option<&'a [u8]>) -> Option<&'a [u8]> {
    let key = key?;
    let message = decode_chat_item_key(key)?;
    roster.device_owner(message.device).is_none().then_some(key)
}

pub(super) fn mine(writer: u64, data: &[u8]) -> Option<u64> {
    let data = lalia_proto::wire::decode::<ChatItemData>(data).ok()?;
    let origin = data.origin?.shown();
    (matches!(data.author, AuthorId::Device(_))
        && origin.program.is_none()
        && origin.writer == Some(writer))
    .then_some(origin.id)
}

impl State {
    /// The post itself. A changed mirror may have gained a writer,
    /// a reply or a sign only after its arrival.
    pub(super) fn mirrored_post(
        &self,
        chat: AudienceId,
        key: &[u8],
    ) -> Result<Option<(i64, String, lalia_proto::origin::Fixed)>> {
        let Some(id) = decode_chat_item_key(key) else {
            return Ok(None);
        };
        let Some((nr, bytes)) =
            self.store
                .entry_content(chat, ChatFeature::LABEL, (id.device, id.event_id))?
        else {
            return Ok(None);
        };
        let Ok(ChatPayload::Post {
            text,
            origin: Some(origin),
            ..
        }) = lalia_proto::wire::decode(&bytes)
        else {
            return Ok(None);
        };
        Ok(Some((nr, text, origin.shown())))
    }

    pub(super) fn parent(
        &self,
        chat: AudienceId,
        key: &[u8],
        writer: u64,
        before: i64,
    ) -> Result<Option<u64>, WindowReadError> {
        let page = self.store.window_with_worker::<ChatFeature>(
            chat,
            &self.worker,
            Some(key),
            WindowPart::Newest,
            1,
            Some(WindowVerifyCtx {
                network_id: self.network,
                show_damaged: false,
            }),
        );
        let page = match page {
            Ok(page) => page,
            // Core recorded the damage and invalidated this chat's walks.
            // The parent cannot support a reply, even in this frame.
            Err(WindowReadError::StoreIntegrity(_)) => return Ok(None),
            Err(error @ WindowReadError::Store(_)) => return Err(error),
        };
        let Some(WindowRow::Item { view, .. }) = page.rows.first() else {
            return Ok(None);
        };
        // A late parent, or an origin first supplied by a later edit,
        // can explain a reply on screen but must never cause a call.
        if view.status != ItemStatus::Shown {
            return Ok(None);
        }
        let id = mine(writer, &view.data);
        if id.is_some() && view.changed >= before {
            // Reactions and later corrections do not move the post.
            let original = self
                .mirrored_post(chat, key)
                .map_err(|e| WindowReadError::Store(e.to_string()))?;
            if !original.is_some_and(|(nr, _, fixed)| {
                nr < before && fixed.writer == Some(writer) && fixed.program.is_none()
            }) {
                return Ok(None);
            }
        }
        Ok(id)
    }

    pub(super) fn named_window<F: FeatureDef>(
        &mut self,
        chat: AudienceId,
        page: WindowPage,
        directory: app::Directory,
    ) -> Result<app::Window, WindowReadError> {
        let mut links = Links::default();
        if F::LABEL == ChatFeature::LABEL
            && let Some((writer, _)) = self.discord_me()?
        {
            links.writer = Some(writer);
            for row in &page.rows {
                if let WindowRow::Item {
                    view: ItemRowView { after, .. },
                    ..
                } = row
                    && let Some(key) = parent_key(directory.roster(), after.as_deref())
                    && !links.parents.contains_key(key)
                    && let Some(id) = self.parent(chat, key, writer, i64::MAX)?
                {
                    links.parents.insert(key.to_vec(), id);
                }
            }
        }
        Ok(app::Window {
            page,
            directory,
            links,
        })
    }
}

impl Node {
    pub fn found_window(
        &self,
        hit: lalia_core::search::Hit,
        directory: &app::Directory,
    ) -> Result<app::Window> {
        Ok(self
            .state
            .lock()?
            .named_window::<ChatFeature>(hit.chat, hit.page, directory.clone())?)
    }
}

/// Same backtick runs as `_signs` in links.dart. Spoilers conceal the
/// spelling on screen; they do not change who was addressed.
pub(super) fn names(text: &str, writer: u64) -> bool {
    if !text.contains("<@") {
        return false;
    }
    let id = writer.to_string();
    let mut code = 0;
    let mut rest = text;
    while let Some(start) = rest.find(['`', '<']) {
        rest = &rest[start..];
        if let Some(tail) = rest.strip_prefix('<') {
            rest = tail;
            if code == 0
                && let Some(sign) = tail.strip_prefix('@')
            {
                let digits = sign.strip_prefix('!').unwrap_or(sign);
                if digits.strip_prefix(&id).is_some_and(|s| s.starts_with('>')) {
                    return true;
                }
            }
        } else {
            let tail = rest.trim_start_matches('`');
            let run = rest.len() - tail.len();
            if code == 0 {
                code = run;
            } else if code == run || code >= 3 && run > code {
                code = 0;
            }
            rest = tail;
        }
    }
    false
}
