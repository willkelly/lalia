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
// otherwise ask for active lines or picture packets in replay order at
// place_ns, then packets beginning after place_ns through through_ns inclusive.
// Picture packets carry their own timing. False permits replay from the cache.
// True with no packet at or before place_ns means to wait for a full picture.
// For pictures a final line of length zero marks the first missing packet.
// Supply both callbacks. The caller owns state. Rust lends bytes only
// during the callback; copy them before returning. No callback outlives
// the call. UINT64_MAX means the duration is unknown.
typedef void (*LaliaSubtitleTrack)(void* state, uint64_t number, uint64_t uid,
                                   bool forced, bool hearing_impaired,
                                   bool commentary, bool webvtt);
typedef void (*LaliaSubtitleLine)(void* state, uint64_t start_ns,
                                  uint64_t duration_ns, const uint8_t* bytes,
                                  size_t length);
bool lalia_film_subtitles_through(uint64_t session, uint32_t film, uint64_t track,
                                  uint64_t place_ns, uint64_t through_ns,
                                  void* state, LaliaSubtitleTrack on_track,
                                  LaliaSubtitleLine on_line);

// A separate file belongs to an opening across player replacements.
// SRT (1) and WebVTT (2) have an empty script followed by all lines.
// ASS (3) and SSA (4) have just the script. Same borrowing rule as above.
typedef bool (*LaliaSubtitleScript)(void* state, uint8_t format,
                                    const uint8_t* bytes, size_t length);
bool lalia_subtitle_file(uint64_t session, uint32_t opening, uint32_t revision,
                         void* state, LaliaSubtitleScript on_script,
                         LaliaSubtitleLine on_line);

// One DVD picture on the shifted subtitle clock. A successful call lends
// the size/palette and a single packet. Zero bytes means blank until next_ns;
// UINT64_MAX means no further entries in this stream.
typedef void (*LaliaDvdPicture)(void* state, uint64_t start_ns, uint64_t next_ns,
                                const uint8_t* header, size_t length,
                                const uint8_t* packet, size_t bytes);
bool lalia_subtitle_dvd(uint64_t session, uint32_t opening, uint32_t revision,
                        uint8_t stream, uint64_t place_ns, void* state,
                        LaliaDvdPicture picture);

#ifdef __cplusplus
}
#endif
