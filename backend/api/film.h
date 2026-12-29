// In-memory film stream from the core to the player. See src/film/stream.rs.
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct LaliaFilmStream {
  void* state;
  // One question at a time. (0, 0) cancels a wait; drain the entire
  // outstanding answer even after cancellation. False is terminal.
  bool (*request)(void* state, uint64_t offset, uint32_t length);
  // One reader, on a blocking thread. May overlap request. False is terminal.
  bool (*receive_exact)(void* state, uint8_t* out, uint32_t length);
  // Terminal, from any thread. Wakes a waiting reader.
  void (*interrupt)(void* state);
  // Exactly once for a non-null state, after all other calls have returned.
  void (*release)(void* state);
} LaliaFilmStream;

// Take once. A null state means unavailable or already taken.
typedef LaliaFilmStream (*LaliaTakeFilmStream)(uint64_t session, uint32_t film);
LaliaFilmStream lalia_take_film_stream(uint64_t session, uint32_t film);

// Only on the subtitle thread. Track 0 asks for the subtitle tracks;
// otherwise ask for lines active at place_ns. False means unavailable.
// Supply both callbacks. The caller owns state. Rust lends bytes only
// during the callback; copy them before returning. No callback outlives
// the call. UINT64_MAX means the duration is unknown.
typedef void (*LaliaSubtitleTrack)(void* state, uint64_t number, uint64_t uid,
                                   bool forced, bool hearing_impaired,
                                   bool commentary, bool webvtt);
typedef void (*LaliaSubtitleLine)(void* state, uint64_t start_ns,
                                  uint64_t duration_ns, const uint8_t* bytes,
                                  size_t length);
bool lalia_film_subtitles(uint64_t session, uint32_t film, uint64_t track,
                          uint64_t place_ns, void* state,
                          LaliaSubtitleTrack on_track, LaliaSubtitleLine on_line);

#ifdef __cplusplus
}
#endif
