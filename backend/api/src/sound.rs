//! What the part of the app that makes the sound takes from the core, by the
//! number of the join or of the choice. The app itself never has it. Each is
//! given once, belongs to whoever took it, and ends what it is for when it is
//! dropped.
use std::mem::MaybeUninit;

use lalia_node::voice::SoundLine;

#[cfg(windows)]
mod diagnostics;
#[cfg(any(test, all(target_os = "macos", feature = "mac-films")))]
mod picked;

/// Stage numbers are MicStage in wasapi_events.h. No endpoint identifiers.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn lalia_log_microphone(stage: u32, result: u32) {
    crate::log::line("microphone", &format!("stage={stage} hr=0x{result:08x}"));
}

// Taking an offer consumes it. Check the destination before even asking.
fn give<T>(to: Option<&mut MaybeUninit<T>>, take: impl FnOnce() -> Option<T>) -> bool {
    let Some(to) = to else { return false };
    let Some(taken) = take() else { return false };
    to.write(taken);
    true
}

/// Both lines of a sound worker: controls and packets. False, and nothing is
/// written: that join is over, or somebody took them.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_take_voice(
    session: u64,
    join: u64,
    lines: Option<&mut MaybeUninit<[SoundLine; 2]>>,
) -> bool {
    give(lines, || {
        let ends = crate::api::voice::take_voice(session, join)?;
        #[cfg(windows)]
        diagnostics::start();
        Some(ends.map(SoundLine::from))
    })
}

/// The line for the sound of an app that is shared. False, and nothing is
/// written: another choice came, or somebody took it.
#[unsafe(no_mangle)]
pub extern "C" fn lalia_take_app_sound(
    session: u64,
    number: u64,
    line: Option<&mut MaybeUninit<SoundLine>>,
) -> bool {
    give(line, || {
        crate::api::voice::take_app_sound(session, number).map(SoundLine::from)
    })
}

#[test]
fn a_null_destination_leaves_the_offer_for_the_next_taker() {
    // Exercise the same handoff for a recording and for both voice lines
    // without starting a session. Each token has just one owner.
    fn check<const N: usize>(names: [&str; N]) {
        let mut offer = Some(names.map(String::from));
        assert!(!give(None, || offer.take()));
        let mut slot = MaybeUninit::uninit();
        assert!(give(Some(&mut slot), || offer.take()));
        assert!(!give(Some(&mut slot), || offer.take()));
        // SAFETY: the successful handoff initialized the slot, and a
        // second attempt with the spent offer left it alone.
        let received = unsafe { slot.assume_init() };
        assert_eq!(received, names);
    }
    check(["recording"]);
    check(["control", "media"]);
}

#[test]
fn a_failed_handoff_leaves_both_sides_untouched() {
    assert!(!give::<u64>(None, || panic!("took an offer for nobody")));
    let mut slot = MaybeUninit::new(17);
    assert!(!give(Some(&mut slot), || None));
    // SAFETY: the slot started initialized and can only be overwritten.
    assert_eq!(unsafe { slot.assume_init() }, 17);
}
