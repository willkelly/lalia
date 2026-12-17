//! Session-local, body-free display decisions. An insertion can change
//! other rows' client IDs and gaps, so invalidate one whole thread.
use super::*;
use lalia::network_view::TextIdentity;

#[derive(Default)]
pub(super) struct Cache {
    gaps: Gaps,
    rows: Option<Rows>,
}

impl Cache {
    // There is no mutable access to gap evidence without invalidation.
    pub(super) fn invalidate(&mut self) -> &mut Gaps {
        self.rows = None;
        &mut self.gaps
    }
}

struct Rows {
    local: EndpointId,
    bindings: BTreeMap<Id, EndpointId>,
    rows: Vec<Row>,
}

pub(super) struct Row {
    pub(super) event: Id,
    pub(super) sent: bool,
    identity: TextIdentity,
    notice: Option<Notice>,
    displayed: bool,
    late: bool,
    skew: bool,
}

impl Thread {
    pub(super) fn rows(
        &mut self,
        entries: &BTreeMap<Id, Entry>,
        recovered: &BTreeMap<Id, Entry>,
        outgoing: &Outbox,
        authors: &BTreeMap<Id, EndpointId>,
        local: EndpointId,
    ) -> io::Result<&[Row]> {
        if self.projection.rows.as_ref().is_some_and(|cache| {
            cache.local != local
                || cache
                    .bindings
                    .iter()
                    .any(|(device, endpoint)| authors.get(device) != Some(endpoint))
        }) {
            self.projection.invalidate();
        }
        if self.projection.rows.is_none() {
            let mut bindings = BTreeMap::new();
            let mut rows = Vec::with_capacity(self.order.len() + self.recovered.len());
            let mut messages = TextRows::new(local);
            let mut combined;
            let notices = if self.recovered.is_empty() {
                self.projection.gaps.notices()
            } else {
                // Include body-free observations (in particular suppression)
                // without making the historical positions permanent.
                combined = self.projection.gaps.clone();
                for (_, id) in &self.recovered {
                    let entry = recovered
                        .get(id)
                        .ok_or_else(|| invalid("missing direct event"))?;
                    combined.record(&entry.post);
                }
                combined.notices()
            };
            for &position @ (created, event) in self.order.union(&self.recovered) {
                let entry = entries
                    .get(&event)
                    .or_else(|| recovered.get(&event))
                    .ok_or_else(|| invalid("missing direct event"))?;
                let post = &entry.post;
                let author = *authors
                    .get(&post.device)
                    .ok_or_else(|| invalid("missing direct author"))?;
                bindings.insert(post.device, author);
                rows.push(Row {
                    event,
                    sent: outgoing.sent(&event),
                    identity: messages.identify(author, &post.client),
                    notice: notices.get(&event).copied(),
                    displayed: recovered.contains_key(&event)
                        || entry.origin == Origin::Mirror
                        || (position <= self.displayed && !self.inbox.unread(position)),
                    late: self.late.contains(&event),
                    skew: created > entry.received.saturating_add(300_000),
                });
            }
            self.projection.rows = Some(Rows {
                local,
                bindings,
                rows,
            });
            #[cfg(test)]
            {
                self.builds += 1;
            }
        }
        Ok(&self.projection.rows.as_ref().unwrap().rows)
    }
}

impl Row {
    pub(super) fn render(&self, chat: &str, entry: &Entry) -> Value {
        let post = &entry.post;
        let mut row = self.identity.message(
            chat,
            &hex::encode(self.event),
            &post.client,
            post.text(),
            Some(post.created),
            self.sent,
        );
        if entry.via_courier {
            row["via_courier"] = true.into();
        }
        if let Some(notice) = self.notice {
            row["direct_gap"] = match notice {
                Notice::Missing(count) => json!({"missing": count}),
                Notice::Unavailable => json!({"unavailable": true}),
                Notice::Conflict => json!({"conflict": true}),
            };
        }
        if self.displayed {
            row["already_displayed"] = true.into();
        }
        if self.late {
            row["late"] = true.into();
        }
        if self.skew {
            row["clock_skew"] = true.into();
        }
        row
    }
}
