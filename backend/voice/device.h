#ifndef LALIA_VOICE_DEVICE_H
#define LALIA_VOICE_DEVICE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Single processing worker. Borrow two valid sockets, set nonblocking and
// duplicate them. A false result requires immediate teardown of both lanes
// and devices. Call pump after EVERY tick (including on failure of the
// input or output path), event or socket readiness, even with no traffic.
typedef struct LaliaDevice LaliaDevice;
typedef struct {
  uint64_t generation, loss, recovery, request, flush;
  bool live, capture, write_control, write_media;
} LaliaDeviceState;

// Open output iff generation && (!loss || recovery). Recreate it when
// generation, loss or recovery changes. Flush queued output on a changed
// flush counter. Prepare input iff request; feed only while capture.
LaliaDevice* lalia_device_create(int control, int media);
void lalia_device_destroy(LaliaDevice*);
bool lalia_device_pump(LaliaDevice*, LaliaDeviceState*);
enum {
  LALIA_OUTPUT_LOST,
  LALIA_LISTEN_ONLY,
  LALIA_MONO_AEC,
  LALIA_HEADPHONES,
  LALIA_MIC_FAILED,
  LALIA_MIC_READY,
  LALIA_OUTPUT_FAILED,
  // Same devices and permission, but the echo clock must be re-measured.
  // Discard capture history and allow NULL input during re-priming.
  LALIA_REBUFFER
};
// Pass the original operation's state, never the current one substituted
// for a late callback. Ticks use the state of the current 10 ms block.
// NULL capture is permitted during initial priming. After the first
// captured block, an input gap closes capture.
bool lalia_device_event(LaliaDevice*, const LaliaDeviceState*, uint8_t event);
bool lalia_device_tick(LaliaDevice*, const LaliaDeviceState*,
                       const float media[480][2], const float* post_apm,
                       float output[480][2]);

// The device owns a fresh FIFO per open gate. All functions in this header
// run serially on the same worker, never on concurrent audio callbacks.
// Borrow post-APM float32 mono samples under the original gate token.
// A failed push or negative read requires reporting MIC_FAILED.
bool lalia_capture_push(LaliaDevice*, const LaliaDeviceState*,
                        const float* samples, size_t count);
// Queue depth in samples before this read; 0 while priming.
int32_t lalia_capture_read(LaliaDevice*, const LaliaDeviceState*,
                           float output[480]);

#ifdef __cplusplus
}
#endif
#endif
