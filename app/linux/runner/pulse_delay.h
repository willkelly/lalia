#pragma once

#include <pulse/pulseaudio.h>

#include <cstdint>
#include <optional>

#include "voice_delay.h"

// From the server's last answer. libpulse's own number, pa_stream_get_latency,
// goes through a smoothed clock: after a break it began at 0 ms and climbed for
// seconds to many times the truth.
inline std::optional<int64_t> pulse_speaker_us(const pa_timing_info& times,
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
  return EchoDelay::possible(left < 0 ? 0 : left);
}

// The way of the answer itself is left out: while the worker stood still the
// answer lay unread, and the sound that came meanwhile waits to be read.
inline std::optional<int64_t> pulse_microphone_us(const pa_timing_info& times) {
  // The monitor of a speaker hears a sound before the speaker plays it.
  const auto ahead = static_cast<int64_t>(times.sink_usec);
  const auto device =
      EchoDelay::possible(static_cast<int64_t>(times.source_usec));
  if (!device) return {};
  return *device - ahead;
}
