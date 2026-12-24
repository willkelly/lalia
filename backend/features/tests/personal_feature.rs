use lalia_contract::{FeatureDef, ItemAim, SummaryEffect};
use lalia_features::PersonalFeature;
use lalia_proto::ids::AudienceId;
use lalia_proto::personal::{AlertLevel, PersonalPayload, Setting};
use lalia_proto::wire::encode;

/// A chat was muted, or not, before it had a level. Both are choices in the
/// place of the level, so the later one of them holds.
#[test]
fn an_old_mute_is_a_choice_of_the_level() {
    let chat = AudienceId::from_bytes([7; 32]);
    let mut slots = Vec::new();
    for (setting, level) in [
        (Setting::Mute(chat, true), Some(AlertLevel::Nothing)),
        (Setting::Mute(chat, false), None),
        (
            Setting::Alert(chat, Some(AlertLevel::Everything)),
            Some(AlertLevel::Everything),
        ),
    ] {
        let payload = PersonalPayload {
            stamp_ms: 5,
            setting,
        };
        let (aim, _, effect) = PersonalFeature::aim(&encode(&payload).unwrap());
        assert_eq!(effect, Some(SummaryEffect::Alert(chat, level)));
        let ItemAim::Slot(slot) = aim else {
            panic!("a setting without a slot");
        };
        slots.push(slot);
    }
    slots.dedup();
    assert_eq!(slots.len(), 1);
}
