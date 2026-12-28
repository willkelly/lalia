#pragma once

#include <cstdint>
#include <optional>

// How long a sound takes from this program through the speaker, the room and
// the microphone back to it. The echo control is told so. The sound system
// reports the parts, and any of them can be late, missing or wrong.
class EchoDelay {
 public:
  static constexpr int64_t kMaxUs = 500000;

  static std::optional<int64_t> possible(int64_t us) {
    if (us < 0 || us > kMaxUs) return {};
    return us;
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

  int64_t us() const { return us_; }
  int ms() const { return static_cast<int>((us_ + 500) / 1000); }
  // Of how many blocks, and for how many of them there was no number.
  uint64_t blocks() const { return blocks_; }
  uint64_t missing() const { return missing_; }
  void count_anew() { blocks_ = missing_ = 0; }

 private:
  // What the worker itself keeps in the speaker's queue.
  int64_t us_ = 60000;
  uint64_t blocks_ = 0, missing_ = 0;
};
