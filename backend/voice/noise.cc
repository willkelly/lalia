#include "noise.h"

#include <rnnoise.h>

#include <algorithm>

namespace {
constexpr int kBlock = LALIA_VOICE_SAMPLES;

// Louder than 60 dB below full scale.
bool loud(const float* block) {
  float sum = 0;
  for (int i = 0; i < kBlock; ++i) sum += block[i] * block[i];
  return sum > 1e-6f * kBlock;
}
}  // namespace

Denoiser::Denoiser(LaliaNoise* strong)
    : strong_(strong), state_(rnnoise_create(nullptr)) {}

Denoiser::~Denoiser() {
  if (state_) rnnoise_destroy(state_);
}

float Denoiser::run(bool on, const float* input, float* output) {
  // It wants the numbers of 16-bit samples.
  constexpr float kScale = 32768;
  float scaled[kBlock], light[kBlock];
  for (int i = 0; i < kBlock; ++i) scaled[i] = input[i] * kScale;
  const float sure = rnnoise_process_frame(state_, light, scaled);
  for (float& sample : light) sample /= kScale;
  if (strong_)
    lalia_noise_run(strong_, on, input, light, sure, output);
  else
    std::copy_n(light, kBlock, output);
  return loud(on ? output : input) ? sure : 0;
}

void Denoiser::pause() {
  const float silence[kBlock]{};
  float rest[kBlock];
  for (int i = 0; i < 5; ++i) rnnoise_process_frame(state_, rest, silence);
  if (strong_) lalia_noise_pause(strong_);
}
