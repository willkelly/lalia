// In-memory film stream from the core to the player. See src/film/stream.rs.
#pragma once

#include <stdbool.h>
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

#ifdef __cplusplus
}
#endif
