#pragma once

#include <flutter_linux/flutter_linux.h>
#include <functional>
#include <memory>

class MediaBus;

// One bus per view. When a film gives up the speaker, wake the voice worker.
std::shared_ptr<MediaBus> register_player(FlView* view,
                                          std::function<void()> wake);
void close_players(FlView* view);
