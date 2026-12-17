//! Local display evidence belongs to the reader, not the signed history.

use super::{Boundary, CutError, Fixture, Id, Projection, Slot, SlotState, SortKey, channel};
use ed25519_dalek::{Signature, Signer, SigningKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub enum DisplayError {
    Cut(CutError),
    StaleSlot(Id),
    InvalidSnapshot,
    AlreadyDisplayed,
}

fn sign_snapshot(
    mut scope: Vec<u8>,
    key: &SigningKey,
    evidence: &impl Serialize,
) -> Result<Vec<u8>, DisplayError> {
    serde_json::to_writer(&mut scope, evidence).map_err(|_| DisplayError::InvalidSnapshot)?;
    scope.extend(key.sign(&scope).to_bytes());
    Ok(scope)
}

fn verified_payload<'a>(
    scope: &[u8],
    key: &SigningKey,
    saved: &'a [u8],
) -> Result<&'a [u8], DisplayError> {
    use DisplayError::InvalidSnapshot;
    let (bytes, signature) = saved.split_last_chunk::<64>().ok_or(InvalidSnapshot)?;
    key.verifying_key()
        .verify_strict(bytes, &Signature::from_bytes(signature))
        .map_err(|_| InvalidSnapshot)?;
    bytes.strip_prefix(scope).ok_or(InvalidSnapshot)
}

/// Local display evidence keyed by each public chat's creation event.
/// Supply the verified rows of that chat, never the underlying General log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelDisplays(BTreeMap<Id, ChannelDisplay>);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelDisplay {
    point: (u64, Id),
    on_time: BTreeSet<Id>,
}

/// A local high-water position, independent of the number of posts.
/// Late badges explain insertions during a session, not settled history.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark(u64, Id);

impl Bookmark {
    fn expand(self) -> Result<ChannelDisplay, DisplayError> {
        if self.0 == 0 || !usable(self.0) {
            return Err(DisplayError::InvalidSnapshot);
        }
        Ok(ChannelDisplay {
            point: (self.0, self.1),
            on_time: [self.1].into(),
        })
    }
}

impl Display {
    pub(super) fn has_point(&self) -> bool {
        !matches!(self.prefix, Prefix::Point(None))
    }

    pub(super) fn bookmark(&self) -> Option<Bookmark> {
        let Prefix::Point(Some((depth, id))) = self.prefix else {
            return None;
        };
        Some(Bookmark(depth, id))
    }

    /// Call after replay, before the first UI snapshot.
    pub(super) fn from_bookmark(
        bookmark: Bookmark,
        positions: impl Iterator<Item = (u64, Id)>,
    ) -> Result<Self, DisplayError> {
        let mut display = bookmark.expand()?;
        display
            .on_time
            .extend(positions.filter_map(|p| (p < display.point).then_some(p.1)));
        Ok(Self {
            prefix: Prefix::Point(Some(display.point)),
            on_time: display.on_time,
            rolling: true,
        })
    }
}

fn message_position(row: &channel::Row) -> Option<(u64, Id)> {
    if row.slot.state != SlotState::Event || row.message.is_none() {
        return None;
    }
    let depth = row.slot.key.depth()?;
    (depth > 0).then_some((depth, row.slot.key.event()))
}

impl ChannelDisplays {
    pub fn bookmarks(&self) -> BTreeMap<Id, Bookmark> {
        self.0
            .iter()
            .map(|(&scope, d)| (scope, Bookmark(d.point.0, d.point.1)))
            .collect()
    }

    pub fn from_bookmarks(
        history: &channel::Channel,
        bookmarks: BTreeMap<Id, Bookmark>,
    ) -> Result<Self, DisplayError> {
        let mut displays = BTreeMap::new();
        for (scope, mark) in bookmarks {
            displays.insert(scope, mark.expand()?);
        }
        for (scope, position) in history.native_positions() {
            if let Some(display) = displays.get_mut(&scope)
                && position < display.point
            {
                display.on_time.insert(position.1);
            }
        }
        Ok(Self(displays))
    }

    /// Only the painted message can advance the point. Record which messages
    /// were present in the newly crossed interval, preserving older late rows.
    pub fn advance(
        &mut self,
        scope: Id,
        rows: &[channel::Row],
        event: Id,
    ) -> Result<bool, DisplayError> {
        let positions = rows.iter().filter_map(message_position);
        let point = positions
            .clone()
            .find(|&(_, id)| id == event)
            .ok_or(DisplayError::StaleSlot(event))?;
        if !usable(point.0) || self.0.get(&scope).is_some_and(|d| point <= d.point) {
            return Ok(false);
        }
        let display = self.0.entry(scope).or_default();
        display.on_time.extend(
            positions
                .filter(|&p| display.point < p && p <= point)
                .map(|(_, id)| id),
        );
        display.point = point;
        Ok(true)
    }

    /// Replace both flags, including on gaps and in a previously unseen chat.
    pub fn decorate(&self, scope: Id, rows: &mut [channel::Row]) {
        let display = self.0.get(&scope);
        for row in rows {
            if let (Some(display), Some(position)) = (display, message_position(row)) {
                row.already_displayed = display.on_time.contains(&position.1);
                row.late = position < display.point && !row.already_displayed;
            } else {
                row.already_displayed = false;
                row.late = false;
            }
        }
    }

    fn snapshot_scope(genesis: Id) -> Vec<u8> {
        let mut bytes = b"lalia/local-channel-displays\0".to_vec();
        bytes.extend(genesis);
        bytes
    }

    // Exercise migration from the old signed format.
    #[cfg(test)]
    fn save(&self, genesis: Id, key: &SigningKey) -> Vec<u8> {
        let mut bytes = Self::snapshot_scope(genesis);
        bytes.push(0); // Distinct from the original JSON array.
        for (scope, display) in &self.0 {
            let (depth, point) = display.point;
            bytes.extend(scope);
            bytes.extend(depth.to_be_bytes());
            bytes.extend(point);
            let others = u64::try_from(display.on_time.len() - 1).unwrap();
            bytes.extend(others.to_be_bytes());
            for id in &display.on_time {
                if *id != point {
                    bytes.extend(id);
                }
            }
        }
        bytes.extend(key.sign(&bytes).to_bytes());
        bytes
    }

    pub fn restore(genesis: Id, key: &SigningKey, saved: &[u8]) -> Result<Self, DisplayError> {
        use DisplayError::InvalidSnapshot;
        let data = verified_payload(&Self::snapshot_scope(genesis), key, saved)?;
        if let Some(mut rest) = data.strip_prefix(&[0]) {
            fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], DisplayError> {
                let (field, tail) = rest.split_first_chunk().ok_or(InvalidSnapshot)?;
                *rest = tail;
                Ok(*field)
            }
            let mut displays = BTreeMap::new();
            while !rest.is_empty() {
                let scope = take(&mut rest)?;
                let depth = u64::from_be_bytes(take(&mut rest)?);
                let point = take(&mut rest)?;
                let others = u64::from_be_bytes(take(&mut rest)?);
                if depth == 0
                    || !usable(depth)
                    || displays
                        .last_key_value()
                        .is_some_and(|(id, _)| *id >= scope)
                {
                    return Err(InvalidSnapshot);
                }
                let mut on_time = BTreeSet::new();
                for _ in 0..others {
                    let event = take(&mut rest)?;
                    if event == point || on_time.last().is_some_and(|id| *id >= event) {
                        return Err(InvalidSnapshot);
                    }
                    on_time.insert(event);
                }
                on_time.insert(point);
                displays.insert(
                    scope,
                    ChannelDisplay {
                        point: (depth, point),
                        on_time,
                    },
                );
            }
            return Ok(Self(displays));
        }
        let entries: Vec<(Id, ChannelDisplay)> =
            serde_json::from_slice(data).map_err(|_| InvalidSnapshot)?;
        let mut displays = BTreeMap::new();
        for (scope, display) in entries {
            let (depth, event) = display.point;
            if depth == 0
                || !usable(depth)
                || !display.on_time.contains(&event)
                || displays.insert(scope, display).is_some()
            {
                return Err(DisplayError::InvalidSnapshot);
            }
        }
        Ok(Self(displays))
    }
}

// A display is a fact about this reader. Expiry or quarantine can
// withdraw a row, but cannot undo seeing a position in the log.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum Prefix {
    Point(Option<(u64, Id)>),
    // Older channel snapshots carry IDs without depths. Defer their
    // migration when restoring before replay.
    Legacy(BTreeSet<Id>),
}

#[derive(Clone)]
pub(super) struct Display {
    // Positions already present when the display passed them. This is
    // insertion evidence, not a read receipt for off-screen rows.
    on_time: BTreeSet<Id>,
    prefix: Prefix,
    rolling: bool,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            prefix: Prefix::Point(None),
            on_time: BTreeSet::new(),
            rolling: false,
        }
    }
}

impl Display {
    pub(super) fn rolling() -> Self {
        Self {
            rolling: true,
            ..Self::default()
        }
    }

    pub(super) fn retain_messages(&mut self, keep: impl Fn(&Id) -> bool) {
        // The signed point format includes its event in on_time. Keep
        // just that one exception to the rolling body retention policy.
        self.on_time.retain(|id| {
            matches!(self.prefix, Prefix::Point(Some((_, event))) if event == *id) || keep(id)
        });
    }

    /// The message was present when the local display passed its position.
    /// A missing or hidden message behind the same point has no such mark.
    pub(super) fn already_displayed(&self, event: &Id) -> bool {
        self.on_time.contains(event)
    }

    pub(super) fn markers(&self, boundary: &Boundary, view: &Projection) -> BTreeSet<Id> {
        let verified = view
            .slots
            .iter()
            .filter(|s| s.position_verified())
            .map(|s| s.key);
        let Some(last) = self.prefix.last(verified) else {
            return BTreeSet::new();
        };
        Self::positions(self.rolling, boundary, view)
            .filter(|key| *key < last && !self.on_time.contains(&key.event()))
            .map(SortKey::event)
            .collect()
    }

    fn positions(
        rolling: bool,
        boundary: &Boundary,
        view: &Projection,
    ) -> impl Iterator<Item = SortKey> {
        // Safe mode hides bare headers and renders opaque bodies as gaps.
        // Only the supported body inserts a message.
        view.slots
            .iter()
            .filter(move |s| {
                if rolling {
                    s.state == SlotState::Event
                } else {
                    s.position_verified()
                }
            })
            .map(|s| s.key)
            .chain(boundary.sealed_keys(view))
    }
}

// Match the channel composer's observation limit. An unproved depth
// in the reserved upper half must not make every future post late.
fn usable(depth: u64) -> bool {
    depth <= u64::MAX / 2
}

impl Prefix {
    fn last(&self, keys: impl Iterator<Item = SortKey>) -> Option<SortKey> {
        match self {
            Prefix::Point(point) => point.map(|(depth, event)| SortKey::At { depth, event }),
            Prefix::Legacy(shown) => keys
                .filter(|key| key.depth().is_some_and(usable) && shown.contains(&key.event()))
                .max(),
        }
    }
}

impl Fixture {
    /// Acknowledge one batch of verified slots actually shown together on
    /// this device. Omit provisional gaps and off-screen rows. Projecting,
    /// admitting and sealing by themselves never acknowledge a display.
    pub fn record_displayed(&mut self, slots: &[Slot]) -> Result<(), DisplayError> {
        let view = self.project().map_err(DisplayError::Cut)?;
        let previous = self
            .display
            .prefix
            .last(self.headers.values().map(|h| h.head.key()));
        let mut last = previous;
        for &slot in slots {
            let id = slot.key.event();
            let Some(row) = self.headers.get(&id).or_else(|| self.boundary.prior(&id)) else {
                return Err(DisplayError::StaleSlot(id));
            };
            if view.pending.contains(&id)
                || view.causes.contains_key(&id)
                || slot != self.verified_slot(row.head.key())
            {
                return Err(DisplayError::StaleSlot(id));
            }
            if !self.display.rolling || slot.key.depth().is_some_and(usable) {
                last = last.max(Some(slot.key));
            }
        }
        if last > previous {
            // Only the acknowledged slots can move the display point.
            // Everything already positioned above it arrived no later
            // than this screen. Preserve labels from earlier screens.
            self.display.on_time.extend(
                Display::positions(self.display.rolling, &self.boundary, &view)
                    .filter(|key| previous < Some(*key) && Some(*key) <= last)
                    .map(SortKey::event),
            );
        }
        if let Some(SortKey::At { depth, event }) = last {
            self.display.prefix = Prefix::Point(Some((depth, event)));
            self.display.on_time.insert(event);
        }
        Ok(())
    }

    fn display_scope(&self) -> Vec<u8> {
        let mut bytes = b"lalia/local-display\0".to_vec();
        bytes.extend(self.network);
        bytes.extend(self.conversation);
        bytes
    }

    // A signed header still supplies its original key even if its body
    // is gone or a fork has withdrawn it from the view.
    fn migrate_display(&self, display: &mut Display) {
        if self.headers.is_empty() {
            return;
        }
        let last = display
            .prefix
            .last(self.headers.values().map(|h| h.head.key()));
        if let Some(SortKey::At { depth, event }) = last {
            display.on_time.insert(event);
            display.prefix = Prefix::Point(Some((depth, event)));
        } else {
            *display = Display::rolling();
        }
    }

    /// Persist separately from received records, using a device-local key.
    pub fn save_display(&self, local: &SigningKey) -> Result<Vec<u8>, DisplayError> {
        let mut migrated;
        let display = if matches!(self.display.prefix, Prefix::Legacy(_)) {
            migrated = self.display.clone();
            self.migrate_display(&mut migrated);
            &migrated
        } else {
            &self.display
        };
        sign_snapshot(
            self.display_scope(),
            local,
            &(&display.prefix, &display.on_time),
        )
    }

    /// Restore before the first local display, even before header replay.
    /// Only this device's key and this conversation can supply evidence.
    pub fn restore_display(
        &mut self,
        local: &SigningKey,
        saved: &[u8],
    ) -> Result<(), DisplayError> {
        use DisplayError::InvalidSnapshot;
        if self.display.has_point() {
            return Err(DisplayError::AlreadyDisplayed);
        }
        let data = verified_payload(&self.display_scope(), local, saved)?;
        let (prefix, on_time): (Prefix, BTreeSet<Id>) =
            serde_json::from_slice(data).map_err(|_| DisplayError::InvalidSnapshot)?;
        let mut display = Display {
            prefix,
            on_time,
            rolling: self.display.rolling,
        };
        match &display.prefix {
            Prefix::Point(Some((depth, event)))
                if *depth > 0 && display.on_time.contains(event) =>
            {
                if display.rolling && !usable(*depth) {
                    display = Display::rolling();
                }
            }
            Prefix::Point(None) if display.on_time.is_empty() => {}
            Prefix::Legacy(shown) if display.rolling => {
                if shown.is_empty() {
                    if !display.on_time.is_empty() {
                        return Err(InvalidSnapshot);
                    }
                    display = Display::rolling();
                } else {
                    self.migrate_display(&mut display);
                }
            }
            _ => return Err(InvalidSnapshot),
        }
        self.display = display;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(depth: u64, seed: u8) -> channel::Row {
        channel::Row {
            disputed: false,
            slot: Slot {
                key: SortKey::At {
                    depth,
                    event: [seed; 32],
                },
                state: SlotState::Event,
            },
            late: false,
            already_displayed: false,
            clock_skew: false,
            message: Some((
                [9; 32],
                crate::Envelope {
                    chat: "#test".into(),
                    id: seed.to_string(),
                    text: "hello".into(),
                    reply: None,
                    ts: None,
                    extensions: BTreeMap::new(),
                },
            )),
        }
    }

    #[test]
    fn channel_points_are_independent_and_gap_fills_stay_late_across_restart() {
        let (a, b) = ([10; 32], [11; 32]);
        let mut displays = ChannelDisplays::default();
        let mut rows = [message(2, 1), message(2, 2), message(2, 3), message(3, 4)];
        rows[1].slot.state = SlotState::Missing;
        rows[1].message = None;
        let mut other = [message(1, 5), message(1, 6)];
        for seed in [2, 5] {
            assert_eq!(
                displays.advance(a, &rows, [seed; 32]),
                Err(DisplayError::StaleSlot([seed; 32]))
            );
        }
        assert!(displays.advance(a, &rows, [3; 32]).unwrap());
        displays.decorate(a, &mut rows);
        assert_eq!(
            rows.each_ref().map(|r| r.already_displayed),
            [true, false, true, false]
        );
        assert!(rows.iter().all(|r| !r.late));

        rows[1] = message(2, 2);
        assert!(!displays.advance(a, &rows, [2; 32]).unwrap());
        assert!(!displays.advance(a, &rows, [3; 32]).unwrap());
        // Even when the first message temporarily disappears, its return
        // must not turn it into a late arrival.
        assert!(displays.advance(a, &rows[1..], [4; 32]).unwrap());
        assert!(displays.advance(b, &other, [5; 32]).unwrap());
        let key = SigningKey::from_bytes(&[7; 32]);
        let genesis = [8; 32];
        let legacy = sign_snapshot(
            ChannelDisplays::snapshot_scope(genesis),
            &key,
            &displays.0.iter().collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            ChannelDisplays::restore(genesis, &key, &legacy).unwrap(),
            displays
        );
        let saved = displays.save(genesis, &key);
        assert!(saved.len() < legacy.len());
        let restored = ChannelDisplays::restore(genesis, &key, &saved).unwrap();
        for state in [&displays, &restored] {
            state.decorate(a, &mut rows);
            assert_eq!(rows.each_ref().map(|r| r.late), [false, true, false, false]);
            assert_eq!(
                rows.each_ref().map(|r| r.already_displayed),
                [true, false, true, true]
            );
            state.decorate(b, &mut other);
            assert!(other[0].already_displayed);
            assert!(!other[1].already_displayed);
            assert!(other.iter().all(|r| !r.late));
            state.decorate([12; 32], &mut rows);
            assert!(rows.iter().all(|r| !r.late && !r.already_displayed));
        }
    }

    #[test]
    fn channel_snapshots_require_local_network_and_intact_evidence() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let genesis = [8; 32];
        let mut displays = ChannelDisplays::default();
        assert!(
            displays
                .advance([10; 32], &[message(2, 1)], [1; 32])
                .unwrap()
        );
        let mut saved = displays.save(genesis, &key);
        let invalid = Err(DisplayError::InvalidSnapshot);
        assert_eq!(ChannelDisplays::restore([0; 32], &key, &saved), invalid);
        let other = SigningKey::from_bytes(&[6; 32]);
        assert_eq!(ChannelDisplays::restore(genesis, &other, &saved), invalid);
        let mut fixture = Fixture::new(genesis, [10; 32], vec![]).unwrap();
        let ordinary = fixture.save_display(&key).unwrap();
        assert_eq!(ChannelDisplays::restore(genesis, &key, &ordinary), invalid);
        assert_eq!(
            fixture.restore_display(&key, &saved),
            Err(DisplayError::InvalidSnapshot)
        );
        *saved.last_mut().unwrap() ^= 1;
        assert_eq!(ChannelDisplays::restore(genesis, &key, &saved), invalid);
        // Valid local signatures do not excuse partial fields or duplicates.
        let body = &saved[..saved.len() - 64];
        let record = &body[ChannelDisplays::snapshot_scope(genesis).len() + 1..];
        for mut bytes in [
            body[..body.len() - 1].to_vec(),
            [body, record].concat(),
            [body, &[0]].concat(),
            [&body[..body.len() - 8], &1u64.to_be_bytes(), &[1; 32]].concat(),
        ] {
            bytes.extend(key.sign(&bytes).to_bytes());
            assert_eq!(ChannelDisplays::restore(genesis, &key, &bytes), invalid);
        }
    }
}
