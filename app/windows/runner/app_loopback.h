#pragma once

#include "../../../backend/voice/line.h"
#include "app_sound_sources.h"

namespace app_sound {

// Requires COM MTA. Activates a process interface without starting audio.
bool supported(HANDLE cancelled);

// One choice, on its own thread. Only explicit All apps has no root.
void record(const LaliaLine& line, uint64_t number,
            std::optional<Identity> choice, const Event* window_closed);

}  // namespace app_sound
