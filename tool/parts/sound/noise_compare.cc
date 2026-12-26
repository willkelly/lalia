// Compare the same invented microphone blocks on Windows and Linux.
// Each file is six seconds of little-endian 48 kHz mono floats.
#include "apm.h"

#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <string>
#include <thread>
#include <vector>

#ifdef _MSC_VER
#include <intrin.h>
#endif

namespace {
using Block = std::array<float, LALIA_VOICE_SAMPLES>;
using Sound = std::vector<Block>;
using Clock = std::chrono::steady_clock;

void require(bool good, const char* why) {
  if (!good) {
    std::fprintf(stderr, "%s\n", why);
    std::exit(1);
  }
}

// Gliding voiced syllables (two formants) for 700 ms of each second.
// SNR uses the active part, including its 20 ms rise and fall. Fan blades
// deliberately miss multiples of 100 Hz so block artefacts stand apart.
Sound make(int level, int snr, bool tone, bool delayed) {
  constexpr int count = 6 * 48000;
  const double turn = 2 * std::acos(-1.);
  std::vector<double> speech(count), fan(count);
  uint32_t random = 41;
  double phase = 0, air = 0, voice_power = 0, fan_power = 0;
  int active = 0;
  for (int i = 0; i < count; ++i) {
    const double t = i / 48000.;
    const double at = (i % 48000) / 48000.;
    phase += turn * (167 + 19 * std::sin(5 * t)) / 48000;
    if (tone) {
      speech[i] = std::sin(turn * 437 * t);
    } else if (at < .7 && (!delayed || t >= 1)) {
      const double first = at < .32 ? 490 : 810;
      for (int n = 1; n <= 20; ++n) {
        const double a = (n * 167 - first) / 170;
        const double b = (n * 167 - 1600) / 230.;
        speech[i] += (.08 + std::exp(-a * a) + .6 * std::exp(-b * b)) *
                     std::sin(phase * n);
      }
      speech[i] *= at < .02 ? at / .02 : at > .68 ? (.7 - at) / .02 : 1;
    }
    random = random * 1664525u + 1013904223u;
    air = .84 * air + .16 * (random / 2147483648. - 1);
    fan[i] = std::sin(turn * 137 * t) + .7 * std::sin(turn * 274 * t) +
             .5 * std::sin(turn * 411 * t) + .3 * std::sin(turn * 548 * t) +
             5 * air;
    if (tone || (at < .7 && (!delayed || t >= 1))) {
      voice_power += speech[i] * speech[i];
      fan_power += fan[i] * fan[i];
      ++active;
    }
  }
  const double voice = std::pow(10., level / 20.) * std::sqrt(active / voice_power);
  const double noise = snr < 0 ? 0 : std::pow(10., (level - snr) / 20.) *
                                        std::sqrt(active / fan_power);
  Sound out(count / LALIA_VOICE_SAMPLES);
  for (int i = 0; i < count; ++i) {
    // Quantize away sub-ulp differences between math libraries. Compare
    // input bytes before comparing outputs.
    const double x = speech[i] * voice + fan[i] * noise;
    require(std::abs(x) < 1, "invented input clipped");
    out[i / 480][i % 480] = float(std::round(x * 8388608.) / 8388608.);
  }
  return out;
}

void write(const std::string& name, const Sound& sound) {
  std::ofstream file(name + ".f32", std::ios::binary);
  for (const auto& block : sound)
    file.write(reinterpret_cast<const char*>(block.data()), 480 * sizeof(float));
  file.close();
  require(file.good(), "cannot write synthetic floats");
}

// Measure the real cost separately. Never change the selected algorithm
// in the middle of a sample comparison because of load on a CI machine.
Clock::time_point stamps[2];
int calls;
int64_t stamp() {
  require(calls < 2, "extra model call");
  stamps[calls++] = Clock::now();
  return 0;
}

void run(const char* model, const std::string& name, const Sound& in,
         std::ofstream& log, bool strong, bool gain, bool direct, int initial) {
  auto* noise = strong ? lalia_noise_create(model, stamp) : nullptr;
  if (strong) {
    require(noise, "no suppressor");
    while (lalia_noise_state(noise) == LALIA_NOISE_LOADING) {
      lalia_noise_turn(noise, true);
      std::this_thread::yield();
    }
    require(lalia_noise_state(noise) == LALIA_NOISE_STRONG, "model failed");
  }
  auto* apm = direct ? nullptr : lalia_apm_create(true, false, !gain, float(initial), noise);
  require(direct || apm, "cannot make processor");
  Sound out(in.size());
  for (size_t i = 0; i < in.size(); ++i) {
    calls = 0;
    const auto start = Clock::now();
    if (direct) {
      const Block zero{};
      lalia_noise_run(noise, true, in[i].data(), zero.data(), 0, out[i].data());
    } else {
      require(lalia_apm_capture(apm, 0, in[i].data(), out[i].data()), "capture failed");
    }
    const auto end = Clock::now();
    require(calls == (strong ? 2 : 0), "missing model call");
    require(!strong || lalia_noise_state(noise) == LALIA_NOISE_STRONG, "lost model");
    for (float x : out[i]) require(std::isfinite(x), "non-finite sample");
    using namespace std::chrono;
    log << name << ' ' << i << ' ' << duration_cast<nanoseconds>(end - start).count()
        << ' ' << (strong ? duration_cast<nanoseconds>(stamps[1] - stamps[0]).count() : 0)
        << '\n';
  }
  if (apm) lalia_apm_destroy(apm);
  if (noise) lalia_noise_destroy(noise);
  write(name, out);
}
}  // namespace

int main(int argc, char** argv) {
  require(argc == 2, "expected the model directory");
#ifdef _MSC_VER
  int cpu[4];
  __cpuid(cpu, 1);
  std::printf("fma=%d osxsave=%d ", (cpu[2] >> 12) & 1, (cpu[2] >> 27) & 1);
  __cpuidex(cpu, 7, 0);
  std::printf("avx2=%d avx512f=%d\n", (cpu[1] >> 5) & 1, (cpu[1] >> 16) & 1);
#endif
  std::ofstream log("blocks.txt");
  for (int test = 0; test < 10; ++test) {
    const bool quiet = test >= 6;
    const int snr[] = {-1, 0, 5, 10, -1, -1, -1, 0, 5, 10};
    const int begin = quiet ? 30 : 15;
    const auto sound = make(quiet ? -50 : -27, snr[test], test == 4, test == 5);
    const auto base = std::to_string(test) + "-";
    write(base + "input", sound);
    run(argv[1], base + "deep", sound, log, true, false, true, begin);
    run(argv[1], base + "strong", sound, log, true, false, false, begin);
    run(argv[1], base + "light", sound, log, false, false, false, begin);
    run(argv[1], base + "strong-auto", sound, log, true, true, false, begin);
    run(argv[1], base + "light-auto", sound, log, false, true, false, begin);
  }
  log.close();
  require(log.good(), "cannot write timings");
}
