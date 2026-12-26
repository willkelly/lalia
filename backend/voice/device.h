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
  uint64_t generation, loss, recovery, request;
  bool live, capture, write_control, write_media;
  // Packets with my voice go out now.
  bool sending;
} LaliaDeviceState;

// Open output iff generation && (!loss || recovery). Recreate it when
// generation, loss or recovery changes. What was mixed before somebody left
// or was silenced plays out. Prepare input iff request; feed only while capture.
LaliaDevice* lalia_device_create(int control, int media);
void lalia_device_destroy(LaliaDevice*);
bool lalia_device_pump(LaliaDevice*, LaliaDeviceState*);
enum {
  LALIA_OUTPUT_LOST,
  LALIA_LISTEN_ONLY,
  LALIA_DUPLEX,
  LALIA_MIC_FAILED,
  LALIA_MIC_READY,
  LALIA_OUTPUT_FAILED,
  // Same devices and permission, but the sound broke off, and the echo
  // clock must be measured again.
  // Discard capture history and allow NULL input during re-priming.
  LALIA_REBUFFER,
  // The person chose another device.
  LALIA_OUTPUT_CHOSEN,
  LALIA_MIC_MISSING,
  LALIA_MIC_REFUSED
};
// Pass the original operation's state, never the current one substituted
// for a late callback. Ticks use the state of the current 10 ms block.
// NULL capture is permitted during initial priming. After the first
// captured block, an input gap closes capture.
bool lalia_device_event(LaliaDevice*, const LaliaDeviceState*, uint8_t event);
// Echo control is on. While a tick brings sound of the microphone, everything
// is then played softer. In force from the next tick.
void lalia_device_echoes(LaliaDevice*, bool echoes);
// Each voice comes from its place, or else from the middle. They glide there.
// Only for a speaker with two channels. In force from the next tick.
void lalia_device_positional(LaliaDevice*, bool positional);
// How sure lalia_apm_sure must be that I speak, from 0 to 1.
void lalia_device_sure(LaliaDevice*, float sure);
// The devices whose voice comes now. Returns how many.
size_t lalia_device_speaking(const LaliaDevice*, uint8_t ids[64][32]);
bool lalia_device_tick(LaliaDevice*, const LaliaDeviceState*,
                       const float media[480][2], const float* post_apm,
                       float output[480][2]);

// The device owns a fresh FIFO per open gate. All functions in this header
// run serially on the same worker, never on concurrent audio callbacks.
// Borrow post-APM float32 mono samples under the original gate token.
// A failed push or negative read requires reporting REBUFFER.
bool lalia_capture_push(LaliaDevice*, const LaliaDeviceState*,
                        const float* samples, size_t count, float sure);
// Queue depth in samples before this read; 0 while priming.
int32_t lalia_capture_read(LaliaDevice*, const LaliaDeviceState*,
                           float output[480]);

#ifdef __cplusplus
}
#endif
#endif
