#pragma once

#include <stddef.h>

#include <memory>

#include "../../backend/api/film.h"

class MediaBus;
class PlayerScreen;

// Internal to the DLL. The renderer supplies one screen per playable film.
std::unique_ptr<PlayerScreen> make_film_screen();

#if defined(_WIN32) && defined(lalia_player_EXPORTS)
#define LALIA_PLAYER_EXPORT extern "C" __declspec(dllexport)
#elif defined(_WIN32) && defined(LALIA_PLAYER_LIBRARY_CHECK)
#define LALIA_PLAYER_EXPORT extern "C"
#elif defined(_WIN32)
#define LALIA_PLAYER_EXPORT extern "C" __declspec(dllimport)
#else
#define LALIA_PLAYER_EXPORT extern "C" __attribute__((visibility("default")))
#endif

// The runner copies the message and takes ownership of any texture feed
// before returning, even if the window has closed and post returns false.
using LaliaPlayerPost = bool (*)(const uint8_t* bytes, size_t size);

// Borrowed only during start, except for the three core entry points.
struct LaliaReadingFace {
  const char* bytes;
  size_t size;
};
struct LaliaPlayerSubtitles {
  decltype(&lalia_film_subtitles_through) lookup;
  decltype(&lalia_subtitle_file) file;
  decltype(&lalia_subtitle_dvd) dvd;
  const LaliaReadingFace* faces;
  size_t count;
};

// Once, on the window thread. Copies the absolute UTF-8 EXE directory.
// Use the same MSVC STL and dynamic runtime configuration as voice_worker.
// On success keep both modules, the callbacks and the bus alive until exit.
// No callback can follow a failed start.
LALIA_PLAYER_EXPORT bool lalia_player_start_windows(
    LaliaPlayerPost post, LaliaTakeFilmStream take, const char* folder,
    MediaBus* bus, const LaliaPlayerSubtitles* subtitles);

// From that same thread. The player copies the standard-codec map and
// processes calls in order, including the runner's private sleep command.
LALIA_PLAYER_EXPORT void lalia_player_call(const uint8_t* bytes, size_t size);
