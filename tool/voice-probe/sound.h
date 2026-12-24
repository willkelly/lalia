#ifndef LALIA_VOICE_PROBE_SOUND_H
#define LALIA_VOICE_PROBE_SOUND_H

#include <array>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <random>
#include <vector>

// Mono, 48 kHz, in blocks of 10 ms.
constexpr int kBlock = 480;
constexpr int kSecond = 48000;
using Sound = std::vector<float>;

inline void check(bool good, const char* what) {
  if (good) return;
  std::printf("RED: %s\n", what);
  std::exit(1);
}

// Vowels of 150 ms with pauses of 100 ms: a gliding voice and its overtones.
inline Sound voice(double pitch, double level, int seconds) {
  const double turn = 2 * std::acos(-1.);
  Sound sound(seconds * kSecond);
  double phase = 0;
  for (size_t i = 0; i < sound.size(); ++i) {
    const double t = double(i) / kSecond, in = std::fmod(t, 0.25);
    phase += turn * (pitch + 25 * std::sin(5 * t)) / kSecond;
    if (in >= 0.15) continue;
    const double first = int(t / 0.25) % 2 ? 700 : 400;
    double sum = 0;
    for (int n = 1; n <= 24; ++n) {
      const auto peak = [hz = pitch * n](double at, double width) {
        return std::exp(-std::pow((hz - at) / width, 2));
      };
      sum += (0.05 + peak(first, 180) + 0.5 * peak(1500, 250)) *
             std::sin(n * phase);
    }
    sound[i] = float(level * sum * std::sin(turn / 2 * in / 0.15));
  }
  return sound;
}

inline Sound hiss(double level, int seconds) {
  std::minstd_rand draw(23);
  Sound sound(seconds * kSecond);
  for (float& x : sound)
    x = float(level * (2. * double(draw()) / double(draw.max()) - 1));
  return sound;
}

// In dB, from second FROM to second TO. It is not a number if any sample is not.
inline double loudness(const Sound& sound, double from, double to) {
  double sum = 0;
  for (int i = int(from * kSecond); i < int(to * kSecond); ++i)
    sum += double(sound[i]) * sound[i];
  return 10 * std::log10(sum / ((to - from) * kSecond) + 1e-12);
}

// How alike two sounds are at the best shift up to 50 ms: 1 is the same.
inline double alike(const Sound& a, const Sound& b, double from, double to) {
  double best = 0;
  for (int shift = 0; shift < kSecond / 20; ++shift) {
    double both = 0, one = 0, other = 0;
    for (int i = int(from * kSecond); i < int(to * kSecond) - shift; i += 3) {
      both += double(a[i]) * b[i + shift];
      one += double(a[i]) * a[i];
      other += double(b[i + shift]) * b[i + shift];
    }
    best = std::fmax(best, both / std::sqrt(one * other + 1e-12));
  }
  return best;
}

#endif
