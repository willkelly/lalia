#pragma once

#include <AudioToolbox/AudioToolbox.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <optional>

#include "coreaudio_sound.h"
#include "../../linux/runner/voice_delay.h"

namespace coreaudio {
constexpr unsigned kRate = 48000, kBlock = 480;
constexpr unsigned kMaxSlice = 8192;
static_assert(std::atomic<unsigned>::is_always_lock_free);
static_assert(std::atomic<bool>::is_always_lock_free);

// Single producer, single consumer. Each owns its own cursor, including
// across wrap. Neither side can reuse a slot until the other releases it.
template <unsigned Capacity>
class Queue {
 public:
  unsigned size() const {
    const unsigned read = read_.load(std::memory_order_acquire);
    const unsigned written = written_.load(std::memory_order_acquire);
    return (written + 2 * Capacity - read) % (2 * Capacity);
  }
  unsigned room() const { return Capacity - size(); }
  unsigned front() const { return read_.load(std::memory_order_relaxed) % Capacity; }
  unsigned back() const { return written_.load(std::memory_order_relaxed) % Capacity; }
  void publish(unsigned n) { advance(written_, n); }
  void release(unsigned n) { advance(read_, n); }

 private:
  static void advance(std::atomic<unsigned>& index, unsigned n) {
    index.store((index.load(std::memory_order_relaxed) + n) % (2 * Capacity),
                std::memory_order_release);
  }
  std::atomic<unsigned> read_{0}, written_{0};
};

class Playback {
 public:
  unsigned room() const { return frames_.room(); }
  bool write(const float (&block)[kBlock][2]) {
    if (room() < kBlock) return false;
    // The worker writes whole blocks, so this copy never wraps.
    std::memcpy(samples_[frames_.back()], block, sizeof(block));
    frames_.publish(kBlock);
    return true;
  }

  // Device thread. Any slice size, including a partial last block.
  void play(float* stereo, unsigned count) {
    const unsigned take = std::min(count, frames_.size());
    const unsigned start = frames_.front();
    const unsigned first = std::min(take, capacity - start);
    std::memcpy(stereo, samples_[start], first * sizeof(samples_[0]));
    std::memcpy(stereo + 2 * first, samples_, (take - first) * sizeof(samples_[0]));
    std::fill(stereo + 2 * take, stereo + 2 * count, 0.0f);
    if (take != count && (!dry_ || take)) lost_ = true;
    dry_ = take != count;
    frames_.release(take);
  }

  bool broke_off() { return lost_.exchange(false); }
  std::optional<int64_t> delay(std::optional<int64_t> device) const {
    if (!device || lost_) return {};
    return EchoDelay::possible(*device + frames_.size() * 1000 / 48);
  }

 private:
  static constexpr unsigned capacity = 6 * kBlock;
  Queue<capacity> frames_;
  float samples_[capacity][2]{};
  bool dry_ = true;
  std::atomic<bool> lost_{false};
};

inline AudioStreamBasicDescription format(double rate, UInt32 channels) {
  const UInt32 stride = channels * sizeof(float);
  return {rate, kAudioFormatLinearPCM, kAudioFormatFlagsNativeFloatPacked,
          stride, 1, stride, channels, 32, 0};
}

// AUHAL capture must run at the device's own rate. Keep the converter on
// the worker: its filter can allocate, lock and retain samples between calls.
class Converter {
 public:
  Converter() = default;
  Converter(const Converter&) = delete;
  Converter& operator=(const Converter&) = delete;
  ~Converter() {
    if (converter_) AudioConverterDispose(converter_);
  }
  bool prepare(double rate) {
    if (rate == kRate) return true;
    const auto in = format(rate, 1), out = format(kRate, 1);
    return AudioConverterNew(&in, &out, &converter_) == noErr;
  }
  bool reset() { return !converter_ || AudioConverterReset(converter_) == noErr; }

  bool convert(float* input, UInt32 count, float* output, UInt32& room) {
    if (!converter_) {
      if (count > room) return false;
      std::copy_n(input, count, output);
      room = count;
      return true;
    }
    Source source{input, count};
    AudioBufferList buffers{1, {{1, UInt32(room * sizeof(float)), output}}};
    const auto status = AudioConverterFillComplexBuffer(
        converter_, give, &source, &room, &buffers, nullptr);
    return (status == more || status == noErr) && !source.left;
  }

 private:
  struct Source {
    float* data;
    UInt32 left;
  };
  // An empty packet with success would mean the end of the entire stream.
  static constexpr OSStatus more = 'wait';
  static OSStatus give(AudioConverterRef, UInt32* packets, AudioBufferList* out,
                       AudioStreamPacketDescription**, void* context) {
    auto& source = *static_cast<Source*>(context);
    *packets = std::min(*packets, source.left);
    out->mNumberBuffers = 1;
    out->mBuffers[0] = {1, UInt32(*packets * sizeof(float)), source.data};
    source.data += *packets;
    source.left -= *packets;
    return *packets ? noErr : more;
  }
  AudioConverterRef converter_ = nullptr;
};

class Capture {
 public:
  bool prepare(double rate) {
    rate_ = rate;
    return rate >= 8000 && rate <= 384000 && converter_.prepare(rate);
  }

  // Device thread. Host times are in microseconds, on the same clock as
  // the gate. Sample time detects missing blocks independently of that clock.
  bool record(const float* samples, unsigned count, uint64_t stamp,
              uint64_t received, std::optional<double> position) {
    if (!count || count > kMaxSlice) return false;
    if (!queue_.room()) {
      lost_ = true;
      return true;
    }
    auto& packet = packets_[queue_.back()];
    packet.count = count;
    packet.stamp = stamp;
    packet.received = received;
    packet.position = position;
    if (samples)
      std::copy_n(samples, count, packet.data);
    else
      std::fill_n(packet.data, count, 0.0f);
    queue_.publish(1);
    return true;
  }

  // Worker thread. The unit is stopped before a gate change. Clear even
  // the filter history and a packet borrowed when a hole was detected.
  bool start(uint64_t gate) {
    gate_ = gate;
    queue_.release(queue_.size());
    lost_ = false;
    held_.reset();
    expected_.reset();
    buffered_ = 0;
    measure();
    return converter_.reset();
  }
  bool broke_off() { return lost_.exchange(false); }
  void measure() {
    measured_ = false;
    end_ = received_ = 0;
  }
  bool measured() const { return measured_; }
  std::optional<int64_t> delay(uint64_t now, std::optional<int64_t> device) const {
    if (!device || !end_ || now < end_ || now < received_) return {};
    // Host time can already include the driver's latency. Do not count
    // that twice. The block has waited at least since the callback.
    // At a different rate the filter can still hold the last input frames.
    const auto age = std::max(now - end_, now - received_ + uint64_t(*device)) +
                     std::max<int64_t>(0, std::llround(buffered_));
    if (age > EchoDelay::kMaxUs) return {};
    return static_cast<int64_t>(age);
  }

  std::optional<size_t> waiting() {
    if (held_) return held_->samples;
    // Drain at most the snapshot on entry, even with an untimed producer.
    for (unsigned n = queue_.size(); n; --n) {
      auto& packet = packets_[queue_.front()];
      if ((!packet.stamp && !measured_) ||
          (packet.stamp && (packet.stamp < gate_ || packet.stamp > packet.received))) {
        queue_.release(1);
        continue;
      }
      const auto position = packet.position;
      const bool hole = position && (!std::isfinite(*position) ||
          (expected_ && std::abs(*position - *expected_) > 0.5));
      expected_ = position;
      if (expected_) *expected_ += packet.count;
      received_ = packet.received;
      const double duration = packet.count * 1e6 / rate_;
      end_ = packet.stamp ? packet.stamp + std::llround(duration) : 0;
      measured_ |= end_ != 0;
      if (hole || packet.count * 1000 > 120 * rate_) {
        held_ = Microphone::Piece{nullptr, 1};
      } else {
        UInt32 frames = std::size(converted_);
        if (!converter_.convert(packet.data, packet.count, converted_, frames)) return {};
        buffered_ += duration - frames * 1e6 / kRate;
        if (frames) held_ = Microphone::Piece{converted_, frames};
      }
      queue_.release(1);
      if (held_) return held_->samples;
    }
    return 0;
  }
  std::optional<Microphone::Piece> piece() const { return held_; }
  bool next() {
    if (!held_) return false;
    held_.reset();
    return true;
  }
  bool pending() const { return queue_.size() != 0; }

 private:
  struct Packet {
    float data[kMaxSlice];
    unsigned count;
    uint64_t stamp, received;
    std::optional<double> position;
  };
  Queue<32> queue_;
  std::array<Packet, 32> packets_{};
  std::atomic<bool> lost_{false};
  double rate_ = kRate, buffered_ = 0;
  Converter converter_;
  float converted_[kMaxSlice]{};
  std::optional<Microphone::Piece> held_;
  std::optional<double> expected_;
  uint64_t gate_ = 0, end_ = 0, received_ = 0;
  bool measured_ = false;
};
}  // namespace coreaudio
