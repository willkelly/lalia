#pragma once

#include <stddef.h>

#include <memory>

#include "../../backend/api/film.h"

class MediaBus;
class PlayerScreen;

// Internal to the DLL. The renderer supplies one screen per playable film.
std::unique_ptr<PlayerScreen> make_film_screen();

#ifdef _WIN32
#define LALIA_PLAYER_EXPORT extern "C" __declspec(dllexport)
#else
#define LALIA_PLAYER_EXPORT extern "C" __attribute__((visibility("default")))
#endif

// The runner copies the message and takes ownership of any texture feed
// before returning, even if the window has closed and post returns false.
using LaliaPlayerPost = bool (*)(const uint8_t* bytes, size_t size);

// Once, on the window thread. Copies folder. On success the runner keeps
// both modules, the callbacks and its voice worker's bus alive until exit.
// No callback can follow a failed start.
LALIA_PLAYER_EXPORT bool lalia_player_start_windows(
    LaliaPlayerPost post, LaliaTakeFilmStream take, const char* folder,
    MediaBus* bus);

// From that same thread. The player copies the standard-codec map and
// processes calls in order, including the runner's private sleep command.
LALIA_PLAYER_EXPORT void lalia_player_call(const uint8_t* bytes, size_t size);
