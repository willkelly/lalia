#ifndef LALIA_VOICE_APM_H
#define LALIA_VOICE_APM_H

#include <stdbool.h>

#include "strong.h"

#ifdef __cplusplus
extern "C" {
#endif

// One processor for each pair of microphone and speaker, confined to a
// processing worker. What it learns takes seconds, so keep it over mutes and
// breaks, and replace it only with a device or after a failure.
typedef struct LaliaApm LaliaApm;
// 10 ms, 48 kHz mono. Finite float samples; overshoot clamped to [-1, 1].
enum { LALIA_VOICE_SAMPLES = 480 };

// For a microphone that nobody has spoken into yet. Most need far more, and a
// loud one is held by the compressor until the gain has come down.
#define LALIA_VOICE_FIRST_GAIN_DB 15.f
// What a call may begin with. More is learned again within the call, so a
// microphone that was very quiet once does not stay deafening.
#define LALIA_VOICE_MOST_GAIN_DB 30.f

// Set a flag only when the platform owns the corresponding stage. STRONG is
// the noise suppression that the person hears when it can run; it must live
// longer than this. Without it the light one is heard. The gain begins at
// GAIN_DB, as lalia_apm_gain told it for this microphone.
LaliaApm* lalia_apm_create(bool native_echo, bool native_noise,
                           bool native_gain, float gain_db,
                           LaliaNoise* strong);
void lalia_apm_destroy(LaliaApm* apm);

// Switch the software stages on or off during the next blocks, without a step
// in the sound. A stage keeps what it has learned, also while it is off.
void lalia_apm_switch(LaliaApm* apm, bool echo, bool noise, bool gain);

// The microphone was closed or its sound broke off. Forget all sound, but keep
// levels, noise and echo path. Submit nothing until it goes on.
bool lalia_apm_pause(LaliaApm* apm);

// For each capture, submit its reference first, including the preceding
// four blocks at opening. The reference can already be partway back
// through the measured playback and capture delay.
typedef struct {
  int total_ms, reference_ms;
} LaliaDelay;
// Native AEC needs no render. All calls stay on the processing worker.
// On false, discard output and close capture until a new processor is ready.
bool lalia_apm_render(LaliaApm* apm, const float* render);
bool lalia_apm_capture(LaliaApm* apm, LaliaDelay delay, const float* capture,
                       float* output);

// How sure it is that the last block of the microphone held a voice, from 0 to
// 1. It hears that block before its sound comes out.
float lalia_apm_sure(const LaliaApm* apm);

// The gain in dB that this voice has come to. It climbs by 6 dB in a second of
// speech, so whoever keeps it spares the next call a quiet beginning. It is not
// a number before the first 200 ms of voice.
float lalia_apm_gain(const LaliaApm* apm);

static inline bool lalia_apm_process(LaliaApm* apm, const float* render,
                                     int delay_ms, const float* capture,
                                     float* output) {
  const LaliaDelay delay = {delay_ms, 0};
  return lalia_apm_render(apm, render) &&
         lalia_apm_capture(apm, delay, capture, output);
}

#ifdef __cplusplus
}
#endif
#endif
