// RNNoise: hiss goes, a voice in it stays.
#include <rnnoise.h>

#include "sound.h"

int main() {
  DenoiseState* state = rnnoise_create(nullptr);
  check(state != nullptr, "no suppressor");
  Sound in = voice(130, 0.1, 8);
  // Speaks from the fourth second on.
  for (int i = 0; i < 4 * kSecond; ++i) in[i] = 0;
  const Sound noise = hiss(0.02, 8);
  for (size_t i = 0; i < in.size(); ++i) in[i] += noise[i];
  Sound out(in.size());
  for (size_t at = 0; at < in.size(); at += kBlock) {
    // It wants the numbers of 16-bit samples.
    float block[kBlock];
    for (int i = 0; i < kBlock; ++i) block[i] = in[at + i] * 32768;
    rnnoise_process_frame(state, block, block);
    for (int i = 0; i < kBlock; ++i) out[at + i] = block[i] / 32768;
  }
  rnnoise_destroy(state);
  const double hissing = loudness(out, 2, 4) - loudness(in, 2, 4);
  const double speaking = loudness(out, 5, 8) - loudness(in, 5, 8);
  std::printf("RNNoise: hiss %.1f dB, voice %.1f dB\n", hissing, speaking);
  check(hissing < -15, "the hiss stays");
  check(speaking > -3 && speaking < 1, "the voice does not stay as it is");
}
