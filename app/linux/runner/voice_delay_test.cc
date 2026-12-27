// The delay for the echo control, against a drawn sound server: its answers
// come late, stop, jump, are impossible or wrong by a fixed amount, and the
// sound breaks off or the device changes in between. No sound system is used.
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <deque>
#include <random>

#include "pulse_delay.h"

namespace {
constexpr int64_t kMs = 1000, kBlock = 10 * kMs;
constexpr int64_t kRate = 48000 * 8;  // Bytes of the speaker's sound in 1 s.
int honest_breaks = 0, wrong_servers = 0, silences = 0, jumps = 0, nonsense = 0;

void check(bool ok, const char* what, uint32_t seed) {
  if (ok) return;
  std::fprintf(stderr, "%s (seed %u)\n", what, seed);
  std::exit(1);
}

struct Answer {
  int64_t at;  // When it arrives.
  pa_timing_info times;
};

void history(uint32_t seed) {
  std::mt19937 draw(seed);
  const auto up_to = [&](int64_t most) {
    return int64_t(draw() % uint64_t(most + 1));
  };
  // What the server says is wrong by so much: a headset that reports too
  // little.
  const int64_t wrong = up_to(1) ? 0 : up_to(300) * kMs;
  const int64_t lateness = up_to(2) * 40 * kMs;
  wrong_servers += wrong != 0;
  int64_t device = up_to(200) * kMs, record = up_to(40) * kMs;
  int64_t write = 0, played = 0;  // In us of sound.
  int64_t now = 1000000 * kMs, stood_until = 0, silent_until = 0, asked = 0;
  std::deque<Answer> ways;
  std::optional<pa_timing_info> last;
  bool fresh = true, known = false;
  EchoDelay delay;
  int before = delay.ms();
  uint64_t blocks = 0;
  for (int n = 0; n < 1500; ++n, now += kBlock) {
    if (now >= stood_until) played = std::min(played + kBlock, write);
    while (write - played < 40 * kMs) write += kBlock;
    const auto turn = up_to(200);
    if (turn == 0 || turn == 1) {
      // The sound breaks off, and with 1 the device is another one.
      stood_until = now + up_to(30) * kBlock;
      played = write;
      if (turn == 1) {
        device = up_to(200) * kMs;
        record = up_to(40) * kMs;
        ++jumps;
      }
      // The worker asks anew, and only the answer to that counts.
      fresh = false;
      ways.clear();
      asked = 0;
      honest_breaks += !wrong;
    } else if (turn == 2) {
      silent_until = now + up_to(300) * kBlock;
      ++silences;
    }
    const bool plays = now >= stood_until;
    if (now >= asked && now >= silent_until) {
      asked = now + 10 * kBlock;
      pa_timing_info times{};
      pa_timeval_store(&times.timestamp, pa_usec_t(now));
      times.playing = plays;
      times.write_index = write * kRate / 1000000;
      times.read_index = played * kRate / 1000000;
      times.sink_usec = pa_usec_t(std::max<int64_t>(device - wrong, 0));
      const auto odd = up_to(30);
      if (odd == 0) {
        // It says itself that the number is no good, and it isn't.
        times.read_index_corrupt = 1;
        times.read_index -= (50 + up_to(200)) * kMs * kRate / 1000000;
      }
      if (odd == 1) times.sink_usec = pa_usec_t(1) << 40;
      if (odd == 2) times.read_index = -(int64_t(1) << 40);
      // The computer's clock was set, forwards or back.
      if (odd == 3)
        pa_timeval_store(&times.timestamp,
                         pa_usec_t(now + (up_to(1) ? 5000 : -5000) * kMs));
      nonsense += odd < 4;
      ways.push_back({now + up_to(lateness / kMs) * kMs, times});
    }
    while (!ways.empty() && ways.front().at <= now) {
      last = ways.front().times;
      fresh = true;
      ways.pop_front();
    }
    std::optional<int64_t> speaker, microphone;
    if (last && fresh) {
      auto times = *last;
      // libpulse adds what was written since the answer.
      times.write_index = write * kRate / 1000000;
      speaker = pulse_speaker_us(times, now, kRate);
      pa_timing_info input{};
      input.source_usec = pa_usec_t(record);
      // The worker stood still, and the answer lay unread for so long. Seen
      // on PipeWire: 405 ms, told for one block.
      if (up_to(20) == 0) input.transport_usec = pa_usec_t(up_to(400) * kMs);
      microphone = pulse_microphone_us(input);
    }
    delay.hear(speaker, microphone);
    check(delay.blocks() == ++blocks, "a block was not counted", seed);
    check(delay.ms() >= 0 && delay.ms() <= 500, "an impossible delay", seed);
    if (!speaker || !microphone) {
      check(delay.ms() == before, "no number, and the delay changed", seed);
    } else {
      known = true;
      // From the first fresh answer on it is right, or wrong by just as much
      // as the server. While the speaker stands still, its answer is from
      // before that; so the next one is waited for.
      const auto truth =
          write - played + std::max<int64_t>(device - wrong, 0) + record;
      if (plays && last->playing && truth <= EchoDelay::kMaxUs)
        check(std::abs(delay.ms() - truth / kMs) <= 11,
              "the delay did not come back", seed);
    }
    before = delay.ms();
  }
  check(known, "never a number", seed);
}
}  // namespace

int main() {
  for (uint32_t seed = 1; seed <= 3000; ++seed) history(seed);
  std::printf(
      "The delay in 3000 drawn courses: %d breaks with a right server, %d "
      "servers that report too little, "
      "%d silences, %d changes of device, %d impossible answers\n",
      honest_breaks, wrong_servers, silences, jumps, nonsense);
  check(honest_breaks > 1000 && wrong_servers > 500 && silences > 1000 &&
            jumps > 1000 && nonsense > 1000,
        "too few of a kind", 0);
  std::puts("# pass 1");
}
