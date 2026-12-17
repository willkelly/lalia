#include "engine.h"

#include <algorithm>
#include <cmath>
#include <complex>
#include <cstdio>
#include <cstdlib>
#include <ctime>

#include "apm.h"

static void check(bool ok, const char* message) {
  if (!ok) {
    std::fprintf(stderr, "voice engine: %s\n", message);
    std::exit(1);
  }
}

using Stereo = float[LALIA_VOICE_SAMPLES][2];
using Mono = float[LALIA_VOICE_SAMPLES];

static bool silent(const Stereo& block) {
  for (const auto& pair : block) {
    if (pair[0] != 0 || pair[1] != 0) return false;
  }
  return true;
}

// Give each remote encoder its own frequency bin in every 10 ms block.
// Listen at the admission limit, then reunite with one more speaker.
static void reunion() {
  constexpr int peers = 16;
  uint8_t genesis[32]{1}, call[32]{2};
  const auto speaker = [&] {
    auto* voice = lalia_voice_create(1, genesis, call, true);
    check(
        lalia_voice_prepare(voice, 1, 1) && lalia_voice_gate(voice, 1, 1, true),
        "mesh microphone");
    return voice;
  };
  auto* local = speaker();
  auto* apm = lalia_apm_create(false, false, false);
  LaliaVoice* remote[peers]{};
  Mono tone[peers]{}, mic{}, echo{}, processed{};
  std::complex<double> bins[peers][480];
  double pan[peers]{};
  Stereo silence{}, played{}, discarded{};
  for (int i = 0; i < 480; ++i) {
    mic[i] = 0.1 * std::sin(2 * std::acos(-1.) * 2 * i / 480);
  }
  uint64_t at = 0;
  enum Phase { Full, Reunited, Dropped };
  for (auto phase : {Full, Reunited, Dropped}) {
    const int count = phase == Full ? peers - 1 : peers;
    for (int j = 0; j < count; ++j) {
      if (remote[j]) continue;
      remote[j] = speaker();
      uint8_t account[32]{};
      account[0] = j + 1;
      check(lalia_voice_bind(local, 1, j + 1, account), "mesh binding");
      for (int i = 0; i < 480; ++i) {
        bins[j][i] = std::polar(1., 2 * std::acos(-1.) * (j + 3) * i / 480);
        tone[j][i] = 0.04 * bins[j][i].imag();
      }
    }
    double level[peers][2]{};
    std::clock_t cpu[100]{};
    for (int n = 0; n < 100; ++n, at += 480) {
      LaliaPacket packets[peers]{}, encoded{};
      for (int j = 0; j < count; ++j) {
        check(lalia_voice_tick(remote[j], 1, at, silence, 1, tone[j], discarded,
                               &packets[j]) == LALIA_RENDERED,
              "mesh source");
      }
      const auto start = std::clock();
      if (n % 2) {
        for (int j = 0; j < count; ++j) {
          // Negative control: keep the binding and all the other tones.
          if (phase == Dropped && j == peers - 1) continue;
          check(lalia_voice_receive(local, 1, j + 1, at, &packets[j]),
                "mesh receive");
        }
      }
      check(lalia_apm_process(apm, echo, 10, mic, processed) &&
                lalia_voice_tick(local, 1, at, silence, 1, processed, played,
                                 &encoded) == LALIA_RENDERED,
            "mesh processing");
      cpu[n] = std::clock() - start;
      check(encoded.size == (n % 2 ? 80u : 0u) &&
                (!encoded.size || encoded.sequence == at / 960),
            "mesh capture interrupted");
      for (int i = 0; i < 480; ++i) {
        echo[i] = (played[i][0] + played[i][1]) * 0.5f;
      }
      if (n < 50) continue;  // Allow the new decoder to prime.
      for (int j = 0; j < count; ++j) {
        for (int side = 0; side < 2; ++side) {
          std::complex<double> sum{};
          for (int i = 0; i < 480; ++i) {
            sum += double(played[i][side]) * bins[j][i];
          }
          level[j][side] += std::abs(sum) * 2 / (480 * 50);
        }
      }
    }
    for (int j = 0; j < count; ++j) {
      const double left = level[j][0], right = level[j][1];
      const bool audible = left > 0.01 && right > 0.01;
      if (phase == Dropped && j == peers - 1) {
        check(!audible, "mesh missed a dropped speaker");
        continue;
      }
      check(audible, "mesh speaker missing");
      const double balance = right / (left + right);
      if (count == peers && j < peers - 1) {
        check(std::abs(balance - pan[j]) < 0.01, "mesh speaker moved");
      }
      pan[j] = balance;
    }
    if (phase == Dropped) continue;
    const auto bounds = std::minmax_element(pan, pan + count);
    check(*bounds.first < 0.4 && *bounds.second > 0.6,
          "mesh collapsed to mono");
    std::sort(cpu, cpu + 100);
    std::printf(
        "Synthetic %d-way headset APM/Opus/mix CPU per 10 ms block: "
        "median %.2f ms, p99 %.2f ms\n",
        count + 1, cpu[49] * 1000. / CLOCKS_PER_SEC,
        cpu[98] * 1000. / CLOCKS_PER_SEC);
  }
  for (int j = 0; j < peers; ++j) {
    check(lalia_voice_flush(local, 1, j + 1), "mesh departure");
  }
  LaliaPacket last{};
  check(lalia_voice_tick(local, 1, at, silence, 1, processed, played, &last) ==
                LALIA_RENDERED &&
            silent(played),
        "mesh departure leaked queued audio");
  for (auto* voice : remote) lalia_voice_destroy(voice);
  lalia_apm_destroy(apm);
  lalia_voice_destroy(local);
}

int main() {
  reunion();
  uint8_t genesis[32]{1}, call[32]{2}, account[32]{3};
  auto* sender = lalia_voice_create(4, genesis, call, false);
  auto* listener = lalia_voice_create(7, genesis, call, false);
  auto* apm = lalia_apm_create(false, false, false);
  lalia_voice_destroy(nullptr);
  check(!lalia_voice_create(0, nullptr, call, false) &&
            !lalia_voice_create(0, genesis, nullptr, false) &&
            !lalia_voice_bind(nullptr, 7, 1, account) &&
            !lalia_voice_bind(listener, 7, 1, nullptr) &&
            !lalia_voice_receive(listener, 7, 1, 0, nullptr),
        "missing ABI input accepted");
  check(apm && lalia_voice_latency() == 240, "invalid processor or latency");
  check(!lalia_voice_bind(listener, 6, 1, account) &&
            lalia_voice_bind(listener, 7, 1, account) &&
            !lalia_voice_bind(listener, 7, 2, account),
        "duplicate or stale binding");
  check(!lalia_voice_gate(sender, 4, 1, true) &&
            lalia_voice_prepare(sender, 4, 1) &&
            lalia_voice_gate(sender, 4, 1, false) &&
            !lalia_voice_gate(sender, 4, 1, true) &&
            !lalia_voice_gate(sender, 4, UINT64_MAX, false) &&
            lalia_voice_prepare(sender, 4, 2) &&
            !lalia_voice_gate(sender, 3, 2, true) &&
            lalia_voice_gate(sender, 4, 2, true) &&
            !lalia_voice_gate(sender, 4, 1, false),
        "capture request fencing");

  Stereo media{}, reference{}, played{};
  Mono input{}, processed{}, echo{};
  LaliaPacket packet{}, unused{};
  unused.size = 81;
  check(!lalia_voice_receive(listener, 7, 1, 0, &unused), "oversized packet");
  double energy = 0;
  uint64_t at = 0;
  for (int n = 0; n < 100; ++n, at += 480) {
    for (int i = 0; i < 480; ++i) {
      const double phase = (at + i) * 0.031;
      input[i] = 0.1 * (std::sin(phase) + std::sin(3 * phase));
      echo[i] = reference[i][0];
    }
    if (n == 40) check(lalia_voice_rate(sender, 4, 2, 24, 8), "rate change");
    check(lalia_apm_process(apm, echo, 10, input, processed), "APM capture");
    check(lalia_voice_tick(sender, 4, at, media, 2, processed, reference,
                           &packet) == LALIA_RENDERED,
          "encode tick");
    check(silent(reference), "microphone fed back to local output");
    if (n % 2 == 1) {
      check(packet.size == (n < 40 ? 80u : 60u) &&
                packet.sequence == unsigned(n / 2),
            "packet clock or rate");
      check(!lalia_voice_receive(listener, 7, 2, at, &packet) &&
                !lalia_voice_receive(listener, 6, 1, at, &packet) &&
                lalia_voice_receive(listener, 7, 1, at, &packet) &&
                !lalia_voice_receive(listener, 7, 1, at, &packet),
            "packet binding or duplicate");
    } else {
      check(!packet.size, "partial packet");
    }
    // Break only the microphone path while receiving a continuous tone.
    if (n == 50) {
      check(lalia_voice_prepare(listener, 7, 1) &&
                lalia_voice_gate(listener, 7, 1, true),
            "open listener capture");
    }
    const auto result =
        lalia_voice_tick(listener, 7, at, media, n == 50 || n == 51 ? 1 : 0,
                         n == 51 ? processed : nullptr, played, &unused);
    if (n == 50 || n == 51) {
      check(result == LALIA_CAPTURE_CLOSED && !silent(played) &&
                !lalia_voice_gate(listener, 7, 1, true),
            "capture fault lost remote audio");
    } else {
      check(result == LALIA_RENDERED, "playout failed after capture fault");
    }
    check(!unused.size, "receive-only tick");
    for (const auto& pair : played) {
      check(pair[0] == pair[1] && std::abs(pair[0]) < 0.9, "invalid mono mix");
      energy += pair[0] * pair[0];
    }
  }
  std::printf("Synthetic APM/Opus/mono playout RMS %.4f\n",
              std::sqrt(energy / at));
  check(energy > 1., "silent call");
  check(lalia_voice_flush(listener, 7, 1) &&
            !lalia_voice_receive(listener, 7, 1, at, &packet) &&
            !lalia_voice_bind(listener, 7, 1, account) &&
            lalia_voice_bind(listener, 7, 2, account) &&
            lalia_voice_tick(listener, 7, at, media, 0, nullptr, played,
                             &unused) == LALIA_RENDERED &&
            silent(played),
        "rebind leaked queued audio");
  check(lalia_voice_tick(sender, 4, at, media, 2, processed, reference,
                         &packet) == LALIA_RENDERED &&
            !packet.size && lalia_voice_gate(sender, 4, 2, false) &&
            lalia_voice_tick(sender, 4, at + 480, media, 0, nullptr, reference,
                             &packet) == LALIA_RENDERED &&
            !packet.size,
        "mute leaked a half packet");
  check(lalia_voice_prepare(sender, 4, 3) &&
            lalia_voice_route(sender, 4, true) &&
            !lalia_voice_gate(sender, 4, 3, true) &&
            lalia_voice_prepare(sender, 4, 4) &&
            lalia_voice_gate(sender, 4, 4, true),
        "old route permission reused");
  check(lalia_voice_tick(sender, 4, at + 960, media, 4, processed, reference,
                         &packet) == LALIA_RENDERED &&
            !packet.size &&
            lalia_voice_tick(sender, 4, at + 1440, media, 4, processed,
                             reference, &packet) == LALIA_RENDERED &&
            packet.size == 80 && packet.sequence == 51,
        "mute reset capture clock");
  check(!lalia_voice_tick(sender, 4, at + 2400, media, 4, processed, reference,
                          &packet) &&
            !packet.size && silent(reference) &&
            !lalia_voice_tick(sender, 4, at + 1920, media, 4, processed,
                              reference, &packet),
        "discontinuous capture stayed open");
  check(lalia_voice_route(sender, 4, false) &&
            !lalia_voice_tick(sender, 4, 0, media, 0, nullptr, reference,
                              &packet),
        "backwards route clock");
  check(lalia_voice_prepare(listener, 7, 2) &&
            lalia_voice_deafen(listener, 7, true) &&
            !lalia_voice_prepare(listener, 7, 3) &&
            !lalia_voice_bind(listener, 7, 3, account) &&
            lalia_voice_tick(listener, 7, at + 480, media, 0, nullptr, played,
                             &unused) == LALIA_RENDERED &&
            silent(played) && lalia_voice_deafen(listener, 7, false) &&
            !lalia_voice_gate(listener, 7, 2, true) &&
            !lalia_voice_bind(listener, 7, 2, account) &&
            lalia_voice_bind(listener, 7, 3, account),
        "deafen retained permission or streams");
  check(lalia_voice_prepare(listener, 7, 3) &&
            lalia_voice_gate(listener, 7, 3, true) &&
            !lalia_voice_rate(listener, 7, 3, 33, 0) &&
            lalia_voice_prepare(listener, 7, 4) &&
            lalia_voice_gate(listener, 7, 4, true) &&
            !lalia_voice_rate(listener, 7, 4, 32, 101),
        "invalid rate or loss retained capture");
  check(
      !lalia_voice_tick(listener, 7, at + 960, nullptr, 0, nullptr, played,
                        &unused) &&
          silent(played) && !unused.size &&
          !lalia_voice_tick(nullptr, 7, 0, media, 0, nullptr, nullptr, nullptr),
      "missing tick buffer accepted");
  lalia_apm_destroy(apm);
  lalia_voice_destroy(sender);
  lalia_voice_destroy(listener);
}
