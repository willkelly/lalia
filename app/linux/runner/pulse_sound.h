#pragma once

#include <memory>

#include "sound.h"

// libpulse, for PulseAudio and PipeWire. It never starts a server.
std::unique_ptr<SoundSystem> pulse_sound();
