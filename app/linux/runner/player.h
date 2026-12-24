#pragma once

#include <flutter_linux/flutter_linux.h>
#include <memory>

class MediaBus;

// Set up the local media registry before GTK or Flutter starts threads.
void init_player();
bool media_available();

// One channel pair and a private set of local players per Flutter view.
std::shared_ptr<MediaBus> register_player(FlView* view);
void close_players(FlView* view);
