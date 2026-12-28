#ifndef LALIA_VOICE_DEVICE_H
#define LALIA_VOICE_DEVICE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "line.h"

#ifdef __cplusplus
extern "C" {
#endif

// Single processing worker. Both lines, controls and packets, stay until it is
// destroyed. A false result requires immediate teardown of both lines and of
// the devices. Call pump after EVERY tick (including on failure of the input
// or output path) and event, and whenever a line wakes its end.
typedef struct LaliaDevice LaliaDevice;
typedef struct {
  uint64_t generation, loss, recovery, request;
  bool live, capture;
  // Encoding my voice. Only the node sees the transport.
  bool sending;
} LaliaDeviceState;

// Open output iff generation && (!loss || recovery). Recreate it when
// generation, loss or recovery changes. What was mixed before somebody left
// or was silenced plays out. Prepare input iff request; feed only while capture.
LaliaDevice* lalia_device_create(const LaliaLine lines[2]);
void lalia_device_destroy(LaliaDevice*);
// Install before pumping. Required for sending. Microseconds on
// LinkClock::micros (Linux CLOCK_MONOTONIC); negative on clock failure.
void lalia_device_clock(LaliaDevice*, int64_t (*micros)(void));
// Wake and pump at this absolute time even without audio. Zero: no deadline.
int64_t lalia_device_deadline(const LaliaDevice*);
// Whether this input belongs to a press, including while opening.
bool lalia_device_holding(const LaliaDevice*);
bool lalia_device_pump(LaliaDevice*, LaliaDeviceState*);
enum {
  LALIA_OUTPUT_LOST,
  LALIA_LISTEN_ONLY,
  LALIA_DUPLEX,
  LALIA_MIC_FAILED,
  LALIA_MIC_READY,
  LALIA_OUTPUT_FAILED,
  // Same devices and permission, but input broke off. Discard history.
  LALIA_REBUFFER,
  // The person chose another device.
  LALIA_OUTPUT_CHOSEN,
  LALIA_MIC_MISSING,
  LALIA_MIC_REFUSED,
  // Playback alone changes. The microphone keeps its request and deadline.
  LALIA_SPEAKER_LOST,
  LALIA_SPEAKER_CHOSEN
};
// Pass the original operation's state, never the current one substituted
// for a late callback. Each clock uses the state of its current 10 ms block.
bool lalia_device_event(LaliaDevice*, const LaliaDeviceState*, uint8_t event);
// Play more softly while the microphone brings sound with echo control on.
void lalia_device_echoes(LaliaDevice*, bool echoes);
// With echo removal on: the mono mix just accepted, null on a break.
void lalia_device_played(LaliaDevice*, const float block[480]);
// Age in ms already accounted for, or negative on failure. The last block
// is for this capture, the four before it only at the start of a press.
int32_t lalia_device_reference(LaliaDevice*, int64_t delay_us, bool opening,
                               float out[5][480]);
// Each voice comes from its place, or else from the middle. They glide there.
// Only for a speaker with two channels. In force from the next tick.
void lalia_device_positional(LaliaDevice*, bool positional);
// How sure lalia_apm_sure must be that I speak, from 0 to 1.
void lalia_device_sure(LaliaDevice*, float sure);
// The devices whose voice comes now. Returns how many.
size_t lalia_device_speaking(const LaliaDevice*, uint8_t ids[64][32]);
// One contiguous post-APM block from the current microphone. May run
// any number of times between two speaker blocks, including zero. FIRST_US
// dates the first microphone sample on the clock passed to lalia_device_clock.
bool lalia_device_capture(LaliaDevice*, const LaliaDeviceState*,
                          const float samples[480], float sure, int64_t first_us);
bool lalia_device_tick(LaliaDevice*, const LaliaDeviceState*,
                        const float media[480][2],
                        float output[480][2]);

#ifdef __cplusplus
}
#endif
#endif
