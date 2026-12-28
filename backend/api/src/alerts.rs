//! Which unread items are announced (`notifications.md`, section 2). Pure: it
//! gets what the store holds, and which chats the person looks at.
use lalia_node::sync::alerts::{Ask, Facts, NewItem, Replies, Unread};
use lalia_node::{AlertLevel, AudienceId};
use std::collections::{BTreeMap, BTreeSet};

/// The announced items of one chat that are remembered.
const OPEN_LIMIT: usize = 1000;

/// Whether a message of somebody else is announced at all (section 8).
pub fn announces(message: Facts, level: AlertLevel) -> bool {
    match level {
        AlertLevel::Nothing => false,
        AlertLevel::Mentions => message.names_me || message.answers_me,
        AlertLevel::Everything => true,
    }
}

/// The level in force: the chat's own choice, or the one for all channels.
pub fn level(chat: AudienceId, own: Option<AlertLevel>, channels: AlertLevel) -> AlertLevel {
    own.unwrap_or(if chat.is_channel_id() {
        channels
    } else {
        AlertLevel::Everything
    })
}

#[derive(Debug, Default)]
pub struct Alerts {
    chats: BTreeMap<AudienceId, Chat>,
    /// The latest catch-up that has rung. An older one stays silent then.
    caught_up: Option<u64>,
    /// How often it has rung since the start.
    pub rings: u64,
}

#[derive(Debug, Default)]
struct Chat {
    /// Everything up to this number is decided.
    seen: i64,
    /// What is announced now, a part of the unread items.
    open: BTreeMap<i64, NewItem>,
    replies: Replies,
    /// The highest number that was announced since `open` was empty.
    number: i64,
}

/// What a chat holds now, all from one read.
pub struct Now {
    pub chat: AudienceId,
    /// Nobody can read it any more.
    pub gone: bool,
    pub level: AlertLevel,
    pub looking: bool,
    /// Absent while the chat is prepared: nothing is decided then.
    pub unread: Option<Unread>,
}

/// One notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub chat: AudienceId,
    /// Grows with each new call.
    pub number: i64,
    pub count: usize,
    /// The key of the announced item that is last in the chat. A catch-up
    /// does not number in that order.
    pub item: Vec<u8>,
}

impl Alerts {
    /// What the next read must say about a chat.
    pub fn ask(&self, chat: AudienceId, looking: bool) -> Ask {
        let known = self.chats.get(&chat);
        Ask {
            looking,
            replies: known.map(|c| c.replies.clone()).unwrap_or_default(),
            above: known.map_or(0, |c| c.seen),
            open: known
                .into_iter()
                .flat_map(|c| c.open.keys().copied())
                .collect(),
        }
    }

    /// Decide every item once, and give all that is announced now.
    pub fn step(&mut self, now: Vec<Now>, writer: Option<u64>) -> Vec<Alert> {
        let listed: BTreeSet<_> = now.iter().map(|n| n.chat).collect();
        // Without the chat nothing is announced. If it comes back, its old
        // items are still decided.
        for (chat, known) in &mut self.chats {
            if !listed.contains(chat) {
                known.open.clear();
                known.replies = Replies::default();
            }
        }
        let mut ring = false;
        let mut alerts = Vec::new();
        for now in now {
            let chat = self.chats.entry(now.chat).or_default();
            let silent = now.gone || now.looking;
            if let Some(unread) = now.unread {
                let was = std::mem::take(&mut chat.open);
                // A lower level sorts out what it does not announce.
                chat.open
                    .extend(was.into_iter().filter_map(|(nr, mut item)| {
                        item.at.clone_from(unread.still.get(&nr)?);
                        if chat.replies.parents.contains_key(&nr)
                            && !unread.replies.parents.contains_key(&nr)
                        {
                            item.facts.answers_me = false;
                        }
                        if let Some((id, native)) = item.linked
                            && Some(id) != writer
                        {
                            item.facts.names_me &= native.names_me;
                            item.facts.answers_me &= native.answers_me;
                            item.linked = None;
                        }
                        item.facts.names_me &= !unread.removed.contains(&nr);
                        announces(item.facts, now.level).then_some((nr, item))
                    }));
                for item in unread.new.into_iter().chain(unread.edits) {
                    if silent || !announces(item.facts, now.level) {
                        continue;
                    }
                    chat.number = chat.number.max(item.nr);
                    if item.caught_up.is_none() || item.caught_up > self.caught_up {
                        ring = true;
                        self.caught_up = self.caught_up.max(item.caught_up);
                    }
                    chat.open.insert(item.nr, item);
                }
                // Also what was already read when it came.
                chat.seen = unread.upto;
                chat.replies = unread.replies;
                while chat.open.len() > OPEN_LIMIT {
                    let _ = chat.open.pop_first();
                }
            }
            if silent {
                chat.open.clear();
            }
            chat.replies
                .parents
                .retain(|nr, _| chat.open.get(nr).is_some_and(|item| item.facts.answers_me));
            if let Some(item) = chat.open.values().max_by_key(|item| &item.at) {
                alerts.push(Alert {
                    chat: now.chat,
                    number: chat.number,
                    count: chat.open.len(),
                    item: item.at.1.clone(),
                });
            }
        }
        self.rings += u64::from(ring);
        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{TestCase, generators as gs};

    /// Rings: what is written now rings in every frame that has it. A
    /// catch-up rings once, however many frames it takes, also when somebody
    /// writes in between or a frame has parts of two of them. An item is
    /// decided once: what came at a lower level is not announced later.
    #[hegel::test]
    fn a_catch_up_rings_once(tc: TestCase) {
        let below = |n: u64| tc.draw(gs::integers::<u64>().max_value(n - 1));
        let (mut alerts, mut nr, mut walk) = (Alerts::default(), 0, 2);
        let mut rung = 0;
        let mut held = [1, 2].map(|_| Vec::new());
        for _ in 0..below(20) {
            walk += u64::from(below(4) == 0);
            let (mut live, mut walks) = (false, BTreeSet::new());
            let mut calling = BTreeMap::<_, usize>::new();
            let mut remaining = BTreeMap::<_, usize>::new();
            let mut without_link = Vec::new();
            let chats = [1, 2].map(|chat| {
                let held: &mut Vec<_> = &mut held[usize::from(chat) - 1];
                let chat = AudienceId::from_bytes([chat; 32]);
                let level = [
                    AlertLevel::Nothing,
                    AlertLevel::Mentions,
                    AlertLevel::Everything,
                ][below(3) as usize];
                let part = walk - below(2);
                let new = (0..below(4)).map(|_| {
                    nr += 1;
                    let caught_up = (below(2) == 0).then_some(part);
                    let native = Facts {
                        names_me: below(3) == 0,
                        answers_me: below(3) == 0,
                    };
                    // A native mention may also answer a mirrored parent.
                    let facts = Facts {
                        answers_me: native.answers_me || below(3) == 0,
                        ..native
                    };
                    let calls = facts.names_me || facts.answers_me;
                    if level == AlertLevel::Everything || calls && level == AlertLevel::Mentions {
                        live |= caught_up.is_none();
                        walks.extend(caught_up);
                        *calling.entry(chat).or_default() += 1;
                        if level == AlertLevel::Everything || native.names_me || native.answers_me {
                            *remaining.entry(chat).or_default() += 1;
                        }
                    }
                    (nr, facts, native, caught_up)
                });
                held.extend(new);
                // As the store does, whatever was decided before.
                let above = alerts.ask(chat, false).above;
                let new = held.iter().filter(|(nr, ..)| *nr > above);
                let new = new.map(|&(nr, facts, native, caught_up)| NewItem {
                    nr,
                    at: (nr, Vec::new()),
                    facts,
                    linked: (facts != native).then_some((9, native)),
                    caught_up,
                });
                let unread = Unread {
                    new: new.collect(),
                    upto: nr,
                    ..Unread::default()
                };
                without_link.push(Now {
                    chat,
                    gone: false,
                    level,
                    looking: false,
                    unread: Some(Unread {
                        still: unread.new.iter().map(|i| (i.nr, i.at.clone())).collect(),
                        upto: nr,
                        ..Unread::default()
                    }),
                });
                Now {
                    chat,
                    gone: false,
                    level,
                    looking: false,
                    unread: Some(unread),
                }
            });
            let before = alerts.rings;
            let shown = alerts.step(chats.into(), Some(9));
            let counts = shown.iter().map(|a| (a.chat, a.count));
            assert_eq!(counts.collect::<BTreeMap<_, _>>(), calling);
            // While the settings are prepared nothing is decided, and
            // nothing goes.
            let unprepared = [1, 2].map(|chat| Now {
                chat: AudienceId::from_bytes([chat; 32]),
                gone: false,
                level: AlertLevel::Nothing,
                looking: false,
                unread: None,
            });
            assert_eq!(alerts.step(unprepared.into(), None), shown);
            let kept = alerts.step(without_link, None);
            let counts = kept.iter().map(|a| (a.chat, a.count));
            assert_eq!(counts.collect::<BTreeMap<_, _>>(), remaining);
            let latest = walks.last().copied().unwrap_or(0);
            assert_eq!(alerts.rings - before, u64::from(live || latest > rung));
            rung = rung.max(latest);
        }
    }
}
