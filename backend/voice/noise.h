#ifndef LALIA_VOICE_NOISE_H
#define LALIA_VOICE_NOISE_H

#include "apm.h"
#include "strong.h"

// The one place that knows which noise suppressors there are. It works on
// blocks of 10 ms, 48 kHz mono, in [-1, 1], and learns only from this
// microphone. Its sound comes out this much later. It says how sure it is that
// it hears a voice in the block that has just come, from 0 to 1, and 0 if next
// to nothing of it is left.
class Denoiser {
 public:
  static constexpr int kDelay = 2 * LALIA_VOICE_SAMPLES;

  // Without a strong one, the light one is heard.
  explicit Denoiser(LaliaNoise* strong);
  ~Denoiser();
  Denoiser(const Denoiser&) = delete;
  Denoiser& operator=(const Denoiser&) = delete;

  bool ready() const { return state_ != nullptr; }
  // While it is off, it only listens.
  float run(bool on, const float* input, float* output);
  void pause();

 private:
  LaliaNoise* strong_;
  struct DenoiseState* state_;
};

#endif
