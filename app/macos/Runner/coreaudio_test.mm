// Invented buffers, clocks and property changes only. Never connect the
// port: no discovery, AudioUnit, permission question or real audio.
#include "coreaudio_events.h"
#include "coreaudio_packets.h"

#include <cstdio>
#include <cstdlib>
#include <deque>
#include <random>

namespace {
using namespace coreaudio;

void check(bool ok, const char* what, unsigned turn = 0) {
  if (ok) return;
  std::fprintf(stderr, "Core Audio: %s (turn %u)\n", what, turn);
  std::exit(1);
}

void speaker() {
  Playback playback;
  std::mt19937 draw(7);
  std::deque<float> expected;
  const auto capacity = playback.room();
  float data[2 * 1024];
  float block[kBlock][2];
  bool dry = true;
  for (unsigned n = 1; n <= 10000; ++n) {
    if (draw() % 2) {
      for (unsigned i = 0; i < kBlock; ++i) {
        block[i][0] = n * kBlock + i;
        block[i][1] = -block[i][0];
      }
      const bool fits = expected.size() + kBlock <= capacity;
      check(playback.write(block) == fits, "overflow", n);
      if (fits)
        for (auto& frame : block) expected.push_back(frame[0]);
    } else {
      const unsigned frames = 1 + draw() % 1024;
      const bool empty = expected.empty();
      const bool short_read = expected.size() < frames;
      std::fill_n(data, 2 * frames, 17.0f);
      playback.play(data, frames);
      for (unsigned i = 0; i < frames; ++i) {
        const float sample = expected.empty() ? 0 : expected.front();
        if (!expected.empty()) expected.pop_front();
        check(data[2 * i] == sample && data[2 * i + 1] == -sample,
              "wrong stereo frame or stale sound", n);
      }
      check(playback.broke_off() == (short_read && (!dry || !empty)) &&
                !playback.broke_off(), "underrun count", n);
      dry = short_read;
    }
    check(playback.room() + expected.size() == capacity, "wrong room", n);
    check(playback.delay(9876) == 9876 + expected.size() * 1000 / 48 &&
              !playback.delay({}), "queue delay", n);
  }
}

void microphone() {
  auto input = std::make_unique<Capture>();
  float data[kBlock];
  std::fill_n(data, kBlock, 0.25f);
  check(input->prepare(kRate) && input->start(20000), "capture start");
  check(!input->record(data, 0, 0, 0, {}) &&
            !input->record(data, kMaxSlice + 1, 0, 0, {}), "invalid slice");
  check(input->record(data, kBlock, 19999, 40000, 0) &&
            input->record(data, kBlock, 40001, 40000, {}) &&
            input->record(data, kBlock, 0, 40000, {}) &&
            input->waiting() == 0 && !input->measured(), "pre-gate sound");
  for (unsigned n = 0; n < 1000; ++n) {
    const uint64_t time = 20000 + 10000 * n;
    const bool silent = n % 3 == 1;
    check(input->record(silent ? nullptr : data, kBlock, time, time + 12000,
                        n * kBlock), "record", n);
    check(input->waiting() == kBlock && input->measured(), "missing packet", n);
    const auto part = input->piece();
    check(part && part->sound && part->samples == kBlock &&
              std::all_of(part->sound, part->sound + kBlock, [silent](float x) {
                return x == (silent ? 0 : 0.25f);
              }), "silence or samples", n);
    check(input->waiting() == kBlock && input->piece()->sound == part->sound,
          "second peek changed borrowed samples", n);
    check(input->next() && !input->next() && !input->piece(), "release", n);
    check(input->delay(time + 15000, 7000) == 10000 &&
              input->delay(time + 15000, 1000) == 5000 &&
              !input->delay(time, 7000) && !input->delay(time + 15000, {}) &&
              !input->delay(time + 1000000, 7000), "clock bounds", n);
  }
  check(input->record(data, kBlock, 12000000, 12010000, 3) &&
            input->waiting() == 1 && !input->piece()->sound, "sample clock hole");
  check(input->start(13000000) && !input->piece() && !input->measured() &&
            !input->delay(13000000, 2000), "flush while borrowed");
  for (unsigned i = 0; i < 100; ++i)
    check(input->record(data, kBlock, 13000000, 13010000, {}), "burst");
  check(input->broke_off() && !input->broke_off(), "capture overflow");
  check(input->start(14000000) && !input->pending(), "flush backlog");
}

void conversion() {
  for (unsigned rate : {8000, 16000, 44100, 96000}) {
    auto input = std::make_unique<Capture>();
    check(input->prepare(rate) && input->start(1), "converter setup", rate);
    float data[960];
    std::fill_n(data, 960, 0.5f);
    for (unsigned pass = 0; pass < 2; ++pass) {
      size_t total = 0;
      for (unsigned n = 0; n < 100; ++n) {
        const auto stamp = 1 + 10000 * n;
        check(input->record(pass ? nullptr : data, rate / 100, stamp,
                            stamp + 10000, n * (rate / 100)), "raw packet", rate);
        auto size = input->waiting();
        check(size.has_value(), "conversion failed", rate);
        if (!*size) continue;
        auto part = input->piece();
        check(part && part->sound && part->samples == *size, "converted packet", rate);
        for (size_t i = 0; i < *size; ++i) {
          const float value = part->sound[i];
          if (pass) check(value == 0, "converter leaked across gate", rate);
          else if (total + i > 1000)
            check(std::abs(value - 0.5f) < 0.01f, "wrong converted sample", rate);
        }
        total += *size;
        check(input->next(), "converter release", rate);
      }
      check(total > kRate - 1000 && total <= kRate, "conversion rate", rate);
      check(input->delay(1000001, 5000) ==
                5000 + std::llround((kRate - total) * 1e6 / kRate),
            "filter delay", rate);
      check(input->start(1), "converter reset", rate);
    }
  }
}

void events() {
  using namespace inventory;
  check(delay_us(44100, 220, 100, 20, 101) == 10000 &&
            !delay_us(0, 1, 2, 3, 4) && !delay_us(48000, 0, 1, 1, 1) &&
            !delay_us(48000, UINT32_MAX, 1, 1, 1), "device frames");
  check(affects_list(kAudioHardwarePropertyDevices) &&
            affects_list(kAudioHardwarePropertyDefaultInputDevice) &&
            affects_list(kAudioHardwarePropertyDefaultOutputDevice) &&
            affects_list(kAudioDevicePropertyDeviceIsAlive) &&
            affects_list(kAudioDevicePropertyDeviceIsRunning) &&
            affects_list(kAudioHardwarePropertyServiceRestarted) &&
            affects_list(kAudioDevicePropertyJackIsConnected) &&
            affects_list(kAudioStreamPropertyPhysicalFormat) &&
            !affects_list(kAudioDevicePropertyVolumeScalar), "event selection");
  check(headset(kAudioDeviceTransportTypeBluetooth, 0) &&
            !headset(kAudioDeviceTransportTypeBuiltIn, 0), "headset route");
  Permission permission;
  auto changes = std::make_shared<Events>();
  auto old = permission.ask(changes);
  permission.cancel();
  old(true);
  check(!permission.answer(), "late grant after mute");
  auto current = permission.ask(changes);
  old(false);
  check(permission.answer() == Permission::Answer::waiting, "late refusal");
  current(false);
  check(permission.answer() == Permission::Answer::refused, "refusal lost");
  auto fresh = permission.ask(changes);
  fresh(true);
  check(permission.answer() == Permission::Answer::granted, "fresh press");
  permission.cancel();
  changes.reset();
  fresh(true);
  check(!permission.answer(), "reply after leave");
  auto port = coreaudio_sound();
  port->wake();
  port->wake();
  check(port->wait(true) && port->wait(false) &&
            port->link() == SoundSystem::Link::kNone &&
            !port->microphone().ready() && !port->speaker().ready(),
        "wake opened a device");
}
}  // namespace

int main() {
  speaker();
  microphone();
  conversion();
  events();
  std::puts("Core Audio: synthetic buffers, clocks, conversion and events passed");
}
