#ifndef LALIA_VOICE_WORKER_H
#define LALIA_VOICE_WORKER_H

#include <array>
#include <memory>

#include "line.h"

class MediaBus;
class SoundSystem;
class VoicePanel;

// One processing thread per authenticated link, until one of its lines ends:
// controls and packets. It ends both itself, and only borrows them.
void voice_run(const std::array<LaliaLine, 2>& lines,
               std::shared_ptr<MediaBus> bus, std::shared_ptr<VoicePanel> panel,
               SoundSystem& sound);

#endif
