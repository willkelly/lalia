#include "apm.h"

#include <array>
#include <cmath>
#include <complex>
#include <cstdio>
#include <cstdlib>
#include <limits>
#include <random>

using Block = std::array<float, LALIA_VOICE_SAMPLES>;

static void check(bool success, const char* reason) {
  if (!success) {
    std::fprintf(stderr, "voice: %s\n", reason);
    std::exit(1);
  }
}

// Compare the software suppressor with the platform-owned path using
// the same synthetic stationary noise. Isolate it from AGC and AEC.
static double noise_power(bool native_noise) {
  auto* apm = lalia_apm_create(true, native_noise, true);
  std::minstd_rand rng(23);
  double energy = 0;
  for (int frame = 0; frame < 300; ++frame) {
    Block input{}, output{};
    for (auto& sample : input) {
      sample = 0.04f * (float(rng()) / float(rng.max()) - 0.5f);
    }
    check(lalia_apm_process(apm, nullptr, 0, input.data(), output.data()),
          "noise processing failed");
    if (frame >= 200) {
      for (float sample : output) energy += sample * sample;
    }
  }
  lalia_apm_destroy(apm);
  return energy / 48000;
}

int main() {
  Block silence{}, output{};
  auto* apm = lalia_apm_create(false, false, false);
  check(apm, "could not initialize APM");
  // A delayed, attenuated copy of the output followed by a near-end
  // harmonic signal. Compare energy only after the filter has adapted.
  std::minstd_rand rng(19);
  std::array<Block, 5> history{};
  double echo = 0, residual = 0, near_end = 0;
  std::complex<double> fundamental{}, harmonic{};
  for (int frame = 0; frame < 600; ++frame) {
    auto& render = history[frame % history.size()];
    const auto& delayed = history[(frame + 1) % history.size()];
    Block capture{};
    for (int i = 0; i < LALIA_VOICE_SAMPLES; ++i) {
      render[i] = 0.4f * (float(rng()) / float(rng.max()) - 0.5f);
      capture[i] = 0.5f * delayed[i];
      if (frame >= 500) {
        const double phase = (frame * LALIA_VOICE_SAMPLES + i) * 0.031;
        capture[i] += 0.1 * (std::sin(phase) + std::sin(3 * phase));
      }
    }
    check(lalia_apm_process(apm, render.data(), 40, capture.data(), output.data()),
          "processing failed");
    for (int i = 0; i < LALIA_VOICE_SAMPLES; ++i) {
      if (frame >= 400 && frame < 500) {
        echo += capture[i] * capture[i];
        residual += output[i] * output[i];
      }
      if (frame >= 500) {
        near_end += output[i] * output[i];
        const double phase = (frame * LALIA_VOICE_SAMPLES + i) * 0.031;
        fundamental += double(output[i]) * std::polar(1., phase);
        harmonic += double(output[i]) * std::polar(1., 3 * phase);
      }
    }
  }
  std::printf("Synthetic echo attenuation %.1f dB, double-talk RMS %.4f\n",
              10 * std::log10(echo / residual), std::sqrt(near_end / 48000));
  check(residual < 0.01 * echo, "less than 20 dB synthetic echo reduction");
  check(near_end > 0.05 * 0.05 * 48000 && near_end < 0.2 * 0.2 * 48000,
        "lost or overamplified near-end signal");
  // Residual echo alone must not pass the near-end energy check. The
  // complex magnitude allows for the processor's internal delay. A 0.1
  // sinusoid contributes 0.05 per sample; require half from each tone.
  check(std::abs(fundamental) > 0.025 * 48000 && std::abs(harmonic) > 0.025 * 48000,
        "lost near-end harmonics during double talk");
  Block peak{};
  peak[0] = 1.05f;
  peak[1] = -1.05f;
  check(lalia_apm_process(apm, peak.data(), 40, peak.data(), output.data()) &&
            peak[0] == 1.05f && peak[1] == -1.05f &&
            lalia_apm_process(apm, silence.data(), 40, silence.data(), output.data()),
        "resampler overshoot disabled capture or changed the render buffer");
  check(!lalia_apm_process(apm, nullptr, 40, silence.data(), output.data()),
        "accepted missing render");
  check(!lalia_apm_process(apm, silence.data(), 40, silence.data(), output.data()),
        "continued after losing reference");
  lalia_apm_destroy(apm);

  const double baseline = noise_power(true);
  const double suppressed = noise_power(false);
  std::printf("Synthetic stationary noise attenuation %.1f dB\n",
              10 * std::log10(baseline / suppressed));
  check(baseline > 0.0001 && suppressed < baseline * 0.5,
        "missing or duplicated noise suppression");

  apm = lalia_apm_create(true, true, true);
  check(lalia_apm_process(apm, nullptr, 0, silence.data(), output.data()),
        "native echo path requires redundant reference");
  for (float sample : output) check(sample == 0, "old route audio leaked");
  silence[0] = std::numeric_limits<float>::quiet_NaN();
  check(!lalia_apm_process(apm, nullptr, 0, silence.data(), output.data()),
        "accepted non-finite input");
  lalia_apm_destroy(apm);
}
