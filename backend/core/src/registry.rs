//! Runtime-only feature registry (`structure-gate.md` §1, `partb-structure.md` S1/S2l).
//!
//! `lalia-core` never depends on `lalia-features` and has ZERO built-in feature knowledge.
//! Callers (composition roots like `lalia-node`, or tests) register features explicitly at `open`.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use lalia_contract::{
    AimOutcome, FeatureDef, FeatureOps, ItemRowView, Projection, Rank, RawEntryRow, Reduction,
    WriteWho, default_item_key, default_view_fingerprint,
};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::{DeviceId, EventId};
use lalia_proto::sync_gate::FeatureLabel;

/// A feature panicked. Nothing that it made is used.
#[derive(Debug)]
pub struct Failed;

/// One strange entry reaches every device, so a panic in the rules of a feature
/// must cost only the item (`core-tables.md`, PINNED 2026-12-23).
pub fn guarded<T>(
    label: FeatureLabel,
    item: &[u8],
    rules: impl FnOnce() -> T,
) -> Result<T, Failed> {
    catch_unwind(AssertUnwindSafe(rules)).map_err(|_| {
        let item = blake3::hash(item);
        tracing::error!(feature = label.to_tag(), %item, "a feature panicked");
        Failed
    })
}

pub(crate) fn aim(
    ops: &FeatureOps,
    device: DeviceId,
    event_id: EventId,
    payload: &[u8],
) -> (AimOutcome, i64, Option<Rank>) {
    let key = default_item_key(device, event_id);
    guarded(ops.label, &key, || (ops.aim)(device, event_id, payload)).unwrap_or((
        AimOutcome::Failed {
            signed_time_ms: None,
        },
        0,
        None,
    ))
}

/// Runtime registry mapping `FeatureLabel::to_tag()` to its type-erased `FeatureOps`.
#[derive(Clone, Default)]
pub struct FeatureRegistry {
    ops: BTreeMap<u32, FeatureOps>,
}

impl FeatureRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_features(features: impl IntoIterator<Item = FeatureOps>) -> Self {
        let mut reg = Self::new();
        for ops in features {
            reg.register_ops(ops);
        }
        reg
    }

    pub fn register<F: FeatureDef>(&mut self) {
        self.register_ops(FeatureOps::of::<F>());
    }

    pub fn register_ops(&mut self, ops: FeatureOps) {
        let _ = self.ops.insert(ops.label.to_tag(), ops);
    }

    pub(crate) fn labels(&self) -> impl Iterator<Item = FeatureLabel> + '_ {
        self.ops.values().map(|ops| ops.label)
    }

    /// Tag and view version of every registered feature, in tag order, and the
    /// rules of pages.
    pub(crate) fn view_versions(&self) -> String {
        self.ops
            .iter()
            .map(|(tag, ops)| format!("{tag}:{} ", ops.view_version))
            .chain([format!("page:{}", crate::page::RULES)])
            .collect()
    }

    pub(crate) fn ops(&self, label: FeatureLabel) -> Option<&FeatureOps> {
        self.ops.get(&label.to_tag())
    }

    pub fn aim_entry(
        &self,
        label: FeatureLabel,
        device: DeviceId,
        event_id: EventId,
        payload: &[u8],
    ) -> (AimOutcome, i64) {
        let (aim, stamp, _) = self.extract(label, device, event_id, payload);
        (aim, stamp)
    }

    fn extract(
        &self,
        label: FeatureLabel,
        device: DeviceId,
        event_id: EventId,
        payload: &[u8],
    ) -> (AimOutcome, i64, Option<Rank>) {
        match self.ops(label) {
            Some(ops) => aim(ops, device, event_id, payload),
            None => (AimOutcome::Nothing, 0, None),
        }
    }

    pub(crate) fn ranked_entry(
        &self,
        label: FeatureLabel,
        device: DeviceId,
        event_id: EventId,
        payload: &[u8],
        author: AuthorId,
        transfer: Option<(lalia_proto::sync::Hour, bool)>,
    ) -> anyhow::Result<(AimOutcome, i64, Option<Rank>)> {
        if let Some((hour, unavailable)) = transfer {
            let place = if unavailable {
                Some(hour.placement())
            } else {
                self.readable_signed_time(label, &default_item_key(device, event_id), payload)
                    .and_then(lalia_contract::checked_stamp)
                    .filter(|&ms| lalia_proto::sync::Hour::from_stamp(ms) != Some(hour))
            };
            if let Some(ms) = place {
                return Ok((
                    AimOutcome::Damaged {
                        signed_time_ms: Some(ms),
                    },
                    ms,
                    None,
                ));
            }
        }
        let (mut aim, stamp, rank) = self.extract(label, device, event_id, payload);
        // A place is always in the public hour. What seems to be the time of
        // an unknown kind can be anything else, so it proves no damage.
        match (&mut aim, transfer) {
            (
                AimOutcome::Damaged { signed_time_ms } | AimOutcome::Failed { signed_time_ms },
                Some((hour, _)),
            ) => {
                signed_time_ms.get_or_insert(hour.placement());
            }
            (AimOutcome::Newer { signed_time_ms }, Some((hour, _))) => {
                let here = lalia_proto::sync::Hour::from_stamp(stamp) == Some(hour);
                signed_time_ms.get_or_insert(if here { stamp } else { hour.placement() });
            }
            _ => {}
        }
        let Some(mut rank) = rank else {
            return Ok((aim, stamp, None));
        };
        let role = self.ops[&label.to_tag()].roles()[rank.role];
        if role == Reduction::Identity {
            return Ok((aim, stamp, None));
        }
        if role == Reduction::LastPerGroup || role.who() == WriteWho::Creator {
            // Canonical CBOR is self-delimiting, including the AuthorId tag.
            let mut prefix = lalia_proto::wire::encode(&author)?;
            prefix.append(&mut rank.group);
            rank.group = prefix;
        }
        Ok((aim, stamp, Some(rank)))
    }

    /// `entry` only names the entry in the log, if the rules panic.
    pub fn readable_signed_time(
        &self,
        label: FeatureLabel,
        entry: &[u8],
        payload: &[u8],
    ) -> Option<i64> {
        self.ops
            .get(&label.to_tag())
            .and_then(|ops| guarded(label, entry, || (ops.readable_signed_time)(payload)).ok()?)
    }

    /// The checked count of a Create, if its feature has unread items.
    pub(crate) fn count(&self, label: FeatureLabel, entry: &[u8], payload: &[u8]) -> Option<i64> {
        let ops = self.ops(label)?;
        guarded(label, entry, || (ops.count)(payload)).ok()?
    }

    pub fn fold_item(
        &self,
        label: FeatureLabel,
        item_key: &[u8],
        rows: &[RawEntryRow<'_>],
        local_author: Option<AuthorId>,
    ) -> Result<Option<Projection>, Failed> {
        let Some(ops) = self.ops(label) else {
            return Ok(None);
        };
        guarded(label, item_key, || {
            (ops.fold_row)(item_key, rows, local_author)
        })
    }

    pub fn view_fingerprint(&self, label: FeatureLabel, view: &ItemRowView) -> [u8; 32] {
        match self.ops.get(&label.to_tag()) {
            Some(ops) => (ops.view_fingerprint)(view),
            None => default_view_fingerprint(view),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lalia_proto::sync::Hour;

    /// Key 0 of a later kind may be anything, such as the day of an event. The
    /// public hour alone says when the entry was made.
    #[test]
    fn what_seems_to_be_the_time_of_an_unknown_kind_is_no_damage() {
        let registry = FeatureRegistry::from_features(lalia_features::builtin_features());
        let hour = Hour::new(500_000).unwrap();
        let start = hour.placement();
        let next = Hour::new(500_001).unwrap().placement();
        for (seems, place) in [
            (Some(start), start),
            (Some(start + 7), start + 7),
            (Some(next - 1), next - 1),
            (Some(start - 1), start),
            (Some(next), start),
            (Some(0), start),
            (Some(i64::MAX), start),
            (None, start),
        ] {
            let body: std::collections::BTreeMap<u32, i64> =
                seems.map(|at| (0, at)).into_iter().collect();
            let payload = lalia_proto::wire::encode(&(99u32, body)).unwrap();
            let (aim, _, rank) = registry
                .ranked_entry(
                    FeatureLabel::Chat,
                    DeviceId::from_bytes([2; 32]),
                    EventId::from_bytes([3; 16]),
                    &payload,
                    AuthorId::Device(DeviceId::from_bytes([2; 32])),
                    Some((hour, false)),
                )
                .unwrap();
            let AimOutcome::Newer { signed_time_ms } = aim else {
                panic!("{seems:?} gives {aim:?}");
            };
            assert_eq!(
                (signed_time_ms, rank.is_none()),
                (Some(place), true),
                "{seems:?}"
            );
        }
    }
}
