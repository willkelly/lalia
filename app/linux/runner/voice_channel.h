#pragma once

#include <flutter_linux/flutter_linux.h>

#include <memory>

class MediaBus;
class VoicePanel;

void register_voice(FlView* view, std::shared_ptr<MediaBus> bus,
                    std::shared_ptr<VoicePanel> panel);
void cancel_voice(FlView* view);
// Waits for what the end of a call writes down.
void finish_voice(FlView* view);
