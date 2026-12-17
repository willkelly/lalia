#pragma once

#include <flutter_linux/flutter_linux.h>

#include <memory>

class MediaBus;

void register_voice(FlView* view, std::shared_ptr<MediaBus> bus);
void cancel_voice(FlView* view);
