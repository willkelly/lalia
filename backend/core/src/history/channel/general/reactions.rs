//! A reaction sets the signer's account membership on one exact post.
//! Rebuild it from verified positions, including after an authorization
//! change or a target arriving later than its reactions.
use super::*;

pub struct Reaction {
    pub target: Id,
    pub emoji: String,
    pub want: bool,
}

pub struct ReactionState {
    pub event: Id,
    pub account: Id,
    pub want: bool,
}

#[derive(Default)]
struct MessageReactions {
    budget: crate::ReactionBudget,
    keys: BTreeMap<String, BTreeMap<Id, ReactionState>>,
}

impl MessageReactions {
    fn set(&mut self, emoji: String, state: ReactionState) -> Result<(), &'static str> {
        if !self.keys.contains_key(&emoji) {
            self.budget.charge(&emoji)?;
        }
        self.keys
            .entry(emoji)
            .or_default()
            .insert(state.account, state);
        Ok(())
    }
}

#[derive(Default)]
pub struct Reactions(BTreeMap<Id, MessageReactions>);

impl Reactions {
    /// Include negative states: a local removal can still await a receipt.
    pub fn for_post(
        &self,
        event: &Id,
    ) -> impl Iterator<Item = (&str, impl Iterator<Item = &ReactionState>)> {
        self.0.get(event).into_iter().flat_map(|row| {
            row.keys
                .iter()
                .map(|(key, states)| (key.as_str(), states.values()))
        })
    }
}

impl General {
    pub fn compose_reaction(
        &self,
        roster: &Roster,
        grant: &PostGrant,
        key: &SigningKey,
        post: &Envelope,
        change: Reaction,
    ) -> Result<Vec<u8>, Error> {
        if !self.channel.reactions_enabled {
            return Err(Error::Unauthorized);
        }
        let mut view = self.reactions(roster)?;
        let row = view.0.get_mut(&change.target).ok_or(Error::Unauthorized)?;
        if !row.keys.contains_key(&change.emoji) {
            row.budget
                .charge(&change.emoji)
                .map_err(|_| Error::Record(signed::Error::Limit))?;
        }
        self.compose_post(roster, grant, key, post, Content::Reaction(change))
    }

    pub fn reactions(&self, roster: &Roster) -> Result<Reactions, Error> {
        if !roster.general_reactions()
            || roster.general_conversation() != Some(self.channel.history.conversation)
        {
            return Err(Error::Unauthorized);
        }
        let mut view = Reactions::default();
        // A final removal proof can include a previously unseen grant.
        // The retired device preserves its old view without rechecking
        // the archive or enabling an operation it never interpreted.
        if !self.channel.reactions_enabled {
            return Ok(view);
        }
        let mut operations = BTreeSet::new();
        // Slots are ordered by (signed depth, event ID). A new local
        // operation follows the deepest observed head, even across devices.
        // Concurrent sets therefore also have a stable winner. Never fold
        // by the order a courier delivered them or by the claimed time.
        for (head, state) in self.channel.signing_slots()? {
            if state != SlotState::Event {
                continue;
            }
            let event = head.event;
            let packet = self.channel.packets.get(&event).ok_or(Error::Malformed)?;
            match packet.kind {
                BodyKind::Text | BodyKind::File | BodyKind::Reply => {
                    view.0.entry(event).or_default();
                    continue;
                }
                BodyKind::Reaction => {}
                _ => continue,
            }
            let Some(Message {
                post,
                content: Content::Reaction(change),
            }) = message(
                Profile::General,
                self.channel.history.body(&event).ok_or(Error::Malformed)?,
                packet.created_ms,
            )?
            else {
                return Err(Error::Malformed);
            };
            if !operations.insert((head.device, post.id)) {
                continue;
            }
            let Some(row) = view.0.get_mut(&change.target) else {
                continue;
            };
            if self.channel.history.headers[&change.target].head.depth >= head.depth {
                continue;
            }
            // A partial directory cannot attribute a change to an account.
            // Leave the signed bytes intact for the next roster recheck.
            let Some(account) = roster.stable_account(&packet.grant.account) else {
                continue;
            };
            // An over-budget key has no effect. Keep the signed record:
            // later posts can depend on its position, and a cut can change
            // which keys were eligible in the first place.
            let _ = row.set(
                change.emoji,
                ReactionState {
                    event,
                    account,
                    want: change.want,
                },
            );
        }
        Ok(view)
    }
}

#[test]
fn reaction_budget_keeps_removals_and_permits_existing_keys_at_capacity() {
    let mut row = MessageReactions::default();
    let state = |want| ReactionState {
        event: [0; 32],
        account: [1; 32],
        want,
    };
    for n in 0..128 {
        let key = format!("{n:08064}");
        row.set(key.clone(), state(true)).unwrap();
        row.set(key, state(false)).unwrap();
    }
    assert!(row.set("🎉".into(), state(true)).is_err());
    row.set(format!("{:08064}", 1), state(true)).unwrap();
    assert_eq!(
        row.keys
            .values()
            .filter(|states| states[&[1; 32]].want)
            .count(),
        1
    );
}
