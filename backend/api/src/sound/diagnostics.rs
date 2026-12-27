//! The Windows worker lends only the numbers of one VoiceEvent (voice_worker.h).
use std::sync::{
    OnceLock,
    mpsc::{SyncSender, sync_channel},
};

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceEvent {
    kind: i64,
    elapsed_ms: i64,
    fields: [i64; 6],
}

static EVENTS: OnceLock<SyncSender<VoiceEvent>> = OnceLock::new();

/// The window pins the core before taking the first join. One writer for
/// its lifetime, started here so the sound thread never has to start it.
pub(super) fn start() {
    EVENTS.get_or_init(|| {
        let (send, pending) = sync_channel::<VoiceEvent>(64);
        drop(std::thread::Builder::new().spawn(move || {
            for event in pending {
                if let Some(text) = event.text() {
                    crate::log::line("voice", &text);
                }
            }
        }));
        send
    });
}

#[unsafe(no_mangle)]
extern "C" fn lalia_log_voice(event: Option<&VoiceEvent>) {
    if let (Some(send), Some(event)) = (EVENTS.get(), event) {
        // A full queue or a failed writer costs only this diagnostic.
        send.try_send(*event).ok();
    }
}

impl VoiceEvent {
    fn text(self) -> Option<String> {
        let ms = self.elapsed_ms;
        Some(match self.kind {
            1 | 2 => {
                let [state, heard, a, b, c, d] = self.fields;
                let end = self.kind - 1;
                format!(
                    "noise elapsed_ms={ms} end={end} state={state} heard={heard} slowest_us={a},{b},{c},{d}"
                )
            }
            3 => {
                let [open, block, packet, dropped, ..] = self.fields;
                format!(
                    "press elapsed_ms={ms} open_ms={open} first_block_ms={block} first_packet_ms={packet} dropped_samples={dropped}"
                )
            }
            4 => {
                let [remembered, initial, ..] = self.fields;
                format!("gain_start elapsed_ms={ms} remembered={remembered} initial_db10={initial}")
            }
            5 => {
                // INT32_MIN: no measurement yet, or no save (level off).
                let [measured, saved, ..] = self.fields;
                format!("gain_end elapsed_ms={ms} measured_db10={measured} saved_db10={saved}")
            }
            _ => return None,
        })
    }
}
