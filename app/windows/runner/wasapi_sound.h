#pragma once

#include <memory>

#include "../../linux/runner/sound.h"

// Construct, use and destroy on the voice worker. Only wake crosses threads.
std::unique_ptr<SoundSystem> wasapi_sound();
