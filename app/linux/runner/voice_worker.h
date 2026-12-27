#ifndef LALIA_VOICE_WORKER_H
#define LALIA_VOICE_WORKER_H

#include <array>
#include <memory>

#include "line.h"

class MediaBus;
class SoundSystem;
class VoicePanel;

#ifdef _WIN32
// Only these numbers cross into the pinned core (sound/diagnostics.rs).
struct VoiceEvent {
  enum Kind : int64_t {
    noise = 1,
    noise_end = 2,
    press = 3,
    gain_start = 4,
    gain_end = 5,
  };
  Kind kind;
  int64_t elapsed_ms;
  int64_t fields[6];
};

struct LaliaNoise;
struct VoiceLog {
  // The core copies the event during the call. The noise processor stays
  // with the worker and is queried locally.
  using Write = void (*)(const VoiceEvent*);
  Write write;
  bool (*heard)(const LaliaNoise*);
};
VoiceLog voice_log();
#endif

// One processing thread per authenticated link, until one of its lines ends:
// controls and packets. It ends both itself, and only borrows them.
void voice_run(const std::array<LaliaLine, 2>& lines,
               std::shared_ptr<MediaBus> bus, std::shared_ptr<VoicePanel> panel,
               SoundSystem& sound);

#endif
