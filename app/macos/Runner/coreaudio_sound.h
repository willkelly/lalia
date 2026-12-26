#pragma once

#include <memory>

#include "../../linux/runner/sound.h"

// The worker owns both units. Only wake() is for another thread.
std::unique_ptr<SoundSystem> coreaudio_sound();
