#ifndef LALIA_VOICE_STRONG_H
#define LALIA_VOICE_STRONG_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// The strong noise suppression, and who is heard while it cannot be. Confined
// to the sound worker. FOLDER holds enc.onnx, erb_dec.onnx and df_dec.onnx.
// Null selects data/noise beside the executable. An explicit test folder
// uses native bytes on Unix and UTF-8 on Windows.
typedef struct LaliaNoise LaliaNoise;
// A monotonic clock in microseconds, valid until destroy. Only the worker
// calls it, before and after the strong suppressor processes a block.
typedef int64_t (*LaliaNoiseClock)(void);
LaliaNoise* lalia_noise_create(const char* folder, LaliaNoiseClock now);
void lalia_noise_destroy(LaliaNoise* noise);

// One block. LIGHT is the sound of the light suppressor, two blocks late, and
// so is OUTPUT. SURE is how sure that one is of a voice in INPUT.
void lalia_noise_run(LaliaNoise* noise, bool on, const float* input,
                     const float* light, float sure, float* output);
// Whether Strong is wanted, also while no microphone is open. False before
// the first block leaves the model unloaded. The light one still runs.
// Off and on again tries again what was too slow or broken.
void lalia_noise_turn(LaliaNoise* noise, bool on);
// The microphone was closed: nothing of it is heard later.
void lalia_noise_pause(LaliaNoise* noise);

enum {
  LALIA_NOISE_LOADING,
  LALIA_NOISE_STRONG,
  LALIA_NOISE_SLOW,
  LALIA_NOISE_BROKEN,
};
unsigned char lalia_noise_state(const LaliaNoise* noise);
#ifdef _WIN32
// Whether the last block used the strong suppressor. It can be ready but
// waiting for a pause before it is heard.
bool lalia_noise_heard(const LaliaNoise* noise);
#endif
// The work on the four slowest blocks of the last 5 s, in us. A block that
// takes more than 10 ms is late, and the fourth makes it too slow.
void lalia_noise_slowest(const LaliaNoise* noise, uint32_t us[4]);

#ifdef __cplusplus
}
#endif
#endif
