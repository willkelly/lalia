#ifndef LALIA_VOICE_APM_H
#define LALIA_VOICE_APM_H

#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

// One processor per capture route, confined to a processing worker.
// Destroy and recreate on any discontinuity, mute or route change.
typedef struct LaliaApm LaliaApm;
// 10 ms, 48 kHz mono. Finite float samples; overshoot clamped to [-1, 1].
enum { LALIA_VOICE_SAMPLES = 480 };

// Set a flag only when the platform owns the corresponding stage.
LaliaApm* lalia_apm_create(bool native_echo, bool native_noise,
                           bool native_gain);
void lalia_apm_destroy(LaliaApm* apm);

// Submit each final render and each contiguous capture block on their
// own clocks. Supply the measured sum of playback and capture delays.
// Native AEC needs no render. All calls stay on the processing worker.
// On false, discard output and close capture until a new processor is ready.
bool lalia_apm_render(LaliaApm* apm, const float* render);
bool lalia_apm_capture(LaliaApm* apm, int delay_ms, const float* capture,
                       float* output);

static inline bool lalia_apm_process(LaliaApm* apm, const float* render,
                                     int delay_ms, const float* capture,
                                     float* output) {
  return lalia_apm_render(apm, render) &&
         lalia_apm_capture(apm, delay_ms, capture, output);
}

#ifdef __cplusplus
}
#endif
#endif
