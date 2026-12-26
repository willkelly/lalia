// The pictures of a stream that this device watches, from the core to a
// texture. The core gives the address of one LaliaFeed to its one owner, who
// calls `release` once. src/raw.rs has the other side.
#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Packed RGBA. The owner gives it back with `drop`.
typedef struct LaliaPicture {
  const uint8_t* rgba;
  uint32_t width;
  uint32_t height;
  void* owner;
} LaliaPicture;

typedef struct LaliaFeed {
  // The newest picture, once. False: none since the last call.
  bool (*take)(const struct LaliaFeed* feed, LaliaPicture* picture);
  void (*drop)(LaliaPicture picture);
  // `wake` runs on the decoder's thread for each new picture and at once if
  // one is there. It must not call the feed. After a call with a null `wake`
  // it is not running and will not run again.
  void (*listen)(const struct LaliaFeed* feed, void (*wake)(void* data),
                 void* data);
  // Ends listening too. Pictures that were taken stay valid.
  void (*release)(const struct LaliaFeed* feed);
} LaliaFeed;

#ifdef __cplusplus
}
#endif
