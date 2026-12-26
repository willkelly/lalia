#pragma once

#include <pulse/pulseaudio.h>

#include <cstdint>
#include <optional>

// How long a sound takes from this program through the speaker, the room and
// the microphone back to it. The echo control is told so. The sound system
// reports the parts, and any of them can be late, missing or wrong.
class EchoDelay {
 public:
  static constexpr int64_t kMaxUs = 500000;

  // How long a sound that is written now waits before it is heard, from the
  // server's last answer. libpulse's own number, pa_stream_get_latency, goes
  // through a smoothed clock: after a break it began at 0 ms and climbed for
  // seconds to many times the truth.
  static std::optional<int64_t> speaker_us(const pa_timing_info& times,
                                           int64_t now_us,
                                           int64_t bytes_per_second) {
    if (times.write_index_corrupt || times.read_index_corrupt) return {};
    const auto passed =
        now_us - static_cast<int64_t>(pa_timeval_load(&times.timestamp));
    // It asks at least every 1.5 s. More: the computer's clock was set, or the
    // server does not answer.
    if (passed < 0 || passed > 2000000) return {};
    const auto queue = times.write_index - times.read_index;
    const auto left = queue * 1000000 / bytes_per_second +
                      static_cast<int64_t>(times.sink_usec) -
                      (times.playing ? passed : 0);
    // Nothing waits any more: it ran dry, and the next answer says so.
    return possible(left < 0 ? 0 : left);
  }

  // PENDING_US of sound was read and not yet worked on. The way of the answer
  // itself is left out: while the worker stood still the answer lay unread,
  // and the sound that came meanwhile is in PENDING_US already.
  static std::optional<int64_t> microphone_us(const pa_timing_info& times,
                                              int64_t pending_us) {
    // The monitor of a speaker hears a sound before the speaker plays it.
    const auto ahead = static_cast<int64_t>(times.sink_usec);
    const auto device = possible(static_cast<int64_t>(times.source_usec));
    if (!device) return {};
    return *device + pending_us - ahead;
  }

  // For each block of the microphone. Without a possible number the last good
  // one stays: nothing is thrown away because a server is silent.
  void hear(std::optional<int64_t> speaker, std::optional<int64_t> microphone) {
    ++blocks_;
    std::optional<int64_t> both;
    if (speaker && microphone) {
      const auto sum = *speaker + *microphone;
      both = possible(sum < 0 ? 0 : sum);
    }
    if (both)
      us_ = *both;
    else
      ++missing_;
  }

  int ms() const { return static_cast<int>((us_ + 500) / 1000); }
  // Of how many blocks, and for how many of them there was no number.
  uint64_t blocks() const { return blocks_; }
  uint64_t missing() const { return missing_; }
  void count_anew() { blocks_ = missing_ = 0; }

 private:
  static std::optional<int64_t> possible(int64_t us) {
    if (us < 0 || us > kMaxUs) return {};
    return us;
  }

  // What the worker itself keeps in the speaker's queue.
  int64_t us_ = 60000;
  uint64_t blocks_ = 0, missing_ = 0;
};
