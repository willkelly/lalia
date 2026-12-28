// Two ordinary voice workers, joined by in-memory lines. Only the talker's
// render client stands still. The listener's samples decide what survived.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cinttypes>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#include "made_sound.h"
#include "media_bus.h"
#include "voice_runner.h"
#include "voice_worker.h"

#ifdef _WIN32
#include "wasapi_events.h"
#include "wasapi_sound.h"

VoiceLog voice_log() { return {}; }
void wasapi::mic_failure(MicStage, HRESULT) { wrong("WASAPI microphone"); }
#else
#include <poll.h>
#include <sys/eventfd.h>
#include <unistd.h>
#endif

void wrong(const std::string& why) {
  std::fprintf(stderr, "NOT CHECKED: %s\n", why.c_str());
  std::_Exit(2);
}

namespace {
using namespace std::chrono;
constexpr int marks = 24, word = 80000, stop = 600000, pause_us = 720000;
enum class Case { control, initial, middle };

void require(bool ok, const char* why) {
  if (!ok) wrong(why);
}

// One wake, even if it came before the wait. A pulse every 10 ms gives
// the made ports their clock, including when WASAPI gives no render events.
struct Bell {
#ifdef _WIN32
  wasapi::Event event;
  void ring() { require(SUCCEEDED(event.signal()), "signal"); }
  void wait(int ms = -1) {
    require(WaitForSingleObject(event.handle, static_cast<DWORD>(ms)) != WAIT_FAILED,
            "wait");
  }
#else
  int fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
  ~Bell() { close(fd); }
  void ring() {
    require(eventfd_write(fd, 1) == 0, "signal");
  }
  void wait(int ms = -1) {
    pollfd p{fd, POLLIN, 0};
    const int n = poll(&p, 1, ms);
    eventfd_t value;
    require(n == 0 || (n == 1 && eventfd_read(fd, &value) == 0), "wait");
  }
#endif
};

// Times are microseconds on the port clock. Record successful calls only.
struct Exercise {
  Case which;
  SoundSystem::Clock clock;
  std::atomic<int64_t> press{0};
  int64_t filled = 0, started = 0, stopped = 0, resumed = 0;
  int starts = 0, stops = 0, writes_after = 0;
  bool waiting() const {
    const auto down = press.load();
    return which == Case::initial && (!down || clock() < down + pause_us);
  }
  void wrote() {
    if (resumed || (started && which != Case::middle)) ++writes_after;
  }
  void check() const {
    const auto down = press.load();
    const auto relative = [down](int64_t t) { return t ? t - down : -1; };
    std::printf("filled_us=%" PRId64 " starts=%d start_us=%" PRId64
                " stops=%d stop_us=%" PRId64 " restart_us=%" PRId64
                " writes_after=%d\n", relative(filled), starts, relative(started),
                stops, relative(stopped), relative(resumed), writes_after);
    const bool middle = which == Case::middle;
    require(filled && filled <= down && started && writes_after >= 10 &&
                starts == (middle ? 2 : 1) && stops == (middle ? 1 : 0),
            "render exercise incomplete");
    const auto close = [](int64_t diff) { return diff >= 0 && diff <= 40000; };
    if (which == Case::initial)
      require(close(started - down - pause_us), "first Start not delayed");
    else
      require(started <= down, "output not running before press");
    if (middle)
      require(close(stopped - down - stop) &&
                  close(resumed - down - stop - pause_us),
              "wrong mid-word pause");
  }
};

#ifdef _WIN32
thread_local Exercise* active;
thread_local IAudioClient* original;
#else
int64_t micros() {
  return duration_cast<microseconds>(steady_clock::now().time_since_epoch()).count();
}

void advance(Exercise& e, MadeSound& sound) {
  if (!e.filled && sound.written() >= 6) e.filled = e.clock();
  if (e.filled && !e.started && !e.waiting()) {
    e.started = e.clock();
    ++e.starts;
  }
  const auto down = e.press.load();
  if (e.which == Case::middle && down) {
    if (!e.stopped && e.clock() >= down + stop) {
      e.stopped = e.clock();
      ++e.stops;
    }
    if (!e.resumed && e.clock() >= down + stop + pause_us) {
      e.resumed = e.clock();
      ++e.starts;
    }
  }
  sound.frozen = (e.filled && !e.started) || (e.stopped && !e.resumed);
}
#endif

// One frequency per 80 ms, on distinct 10 ms Fourier bins. A concealed
// continuation of the previous tone cannot stand in for the next word.
double angle(int mark) { return (500 + mark * 200) * 6.283185307179586 / 48000; }

struct Block {
  int64_t time;
  std::array<float, 480> pcm;
  int identify() const {
    double energy = 0;
    for (float v : pcm) energy += v * v;
    if (energy < 480 * 0.003 * 0.003) return -1;
    for (int m = 0; m < marks; ++m) {
      const double k = 2 * std::cos(angle(m));
      double a = 0, b = 0;
      for (float v : pcm) {
        const double next = v + k * a - b;
        b = a;
        a = next;
      }
      if (2 * (a * a + b * b - k * a * b) > 0.55 * 480 * energy)
        return m;
    }
    return -1;
  }
};

std::string number(int64_t n) {
  std::string bytes;
  for (int i = 56; i >= 0; i -= 8) bytes += static_cast<char>(n >> i);
  return bytes;
}

// Node end of one worker line (backend/voice/wire.rs), generation 1.
struct Line {
  LaliaLine local{}, worker{};
  std::string pending;
  void pair(Bell& bell) {
    LaliaLine ends[2];
    lalia_line_pair(ends);
    local = ends[0];
    worker = ends[1];
    local.wakes(local.end, [](void* p) { static_cast<Bell*>(p)->ring(); }, &bell);
  }
  ~Line() { local.drop(local.end); }
  void send(char tag, const std::string& body = {}) {
    const auto n = body.size() + 9;
    const auto frame = std::string{static_cast<char>(n >> 8), static_cast<char>(n), tag} +
                       number(1) + body;
    require(local.write(local.end, reinterpret_cast<const uint8_t*>(frame.data()),
                        frame.size()) == static_cast<intptr_t>(frame.size()),
            "line did not accept a frame");
  }
  template <class Take>
  void drain(Take take) {
    uint8_t bytes[4096];
    for (;;) {
      const auto n = local.read(local.end, bytes, sizeof(bytes));
      require(n != 0, "worker ended early");
      if (n < 0) break;
      pending.append(reinterpret_cast<const char*>(bytes), static_cast<size_t>(n));
    }
    while (pending.size() >= 11) {
      const size_t length = static_cast<uint8_t>(pending[0]) * 256 +
                            static_cast<uint8_t>(pending[1]);
      if (pending.size() < length + 2) break;
      require(length >= 9 && pending.substr(3, 8) == number(1), "wrong generation");
      take(pending[2], pending.substr(11, length - 9));
      pending.erase(0, length + 2);
    }
  }
};

struct Peer {
  Line control, media;
  std::shared_ptr<VoicePanel> panel = std::make_shared<VoicePanel>();
  std::vector<Block> decoded;
  bool ready = false, granted = false, runs = false;
  VoiceRunner runner;

  Peer(Bell& bell, Exercise& e, bool talks)
      : runner([this, &e, talks](const VoiceLines& lines) {
          run(lines, e, talks);
        }) {
    control.pair(bell);
    media.pair(bell);
    panel->choose({false, false, false, false, false});
    control.send(1);
    runner.start({control.worker, media.worker});
  }

  void run(const VoiceLines& lines, Exercise& e, bool talks) {
    Bell pulse;
    Draw draw(1);
    MadeSound::Trial trial;
    trial.wait = [&] { pulse.wait(); };
    trial.wake = [&] { pulse.ring(); };
    MadeSound sound(draw, [&] {
#ifndef _WIN32
      if (talks) advance(e, sound);
#endif
    });
    sound.trial = &trial;
    sound.read_clock = e.clock;
    sound.add(true, {"out", "", "Listener", true, false}, false);
    sound.standard(true, "out");
    if (talks) {
      sound.add(false, {"in", "", "Markers", false, false}, false);
      sound.standard(false, "in");
      trial.sample = [&](int64_t n) {
        const auto sample = n - e.press.load() * 48 / 1000;
        if (sample < 0 || sample >= marks * 3840) return 0.f;
        return static_cast<float>(0.12 * std::sin(
            angle(static_cast<int>(sample / 3840)) * (sample % 3840)));
      };
      trial.hear = [&](const auto&) { e.wrote(); };
    } else {
      trial.hear = [&](const auto& block) {
        Block heard{e.clock(), {}};
        for (size_t i = 0; i < 480; ++i) heard.pcm[i] = block[i][0];
        decoded.push_back(heard);
      };
    }
#ifdef _WIN32
    std::unique_ptr<SoundSystem> port;
    if (talks) {
      active = &e;
      port = wasapi_sound();
      require(port->connect(), "WASAPI connect");
      while (port->list() == SoundSystem::List::kReading)
        require(port->wait(true), "WASAPI enumeration");
      require(port->list() == SoundSystem::List::kCurrent &&
                  port->devices().inputs.empty() && !port->devices().output.empty(),
              "expected output only");
      trial.output = port.get();
      trial.wake = [&] { port->wake(); };
    }
#endif
    auto bus = std::make_shared<MediaBus>([this] { panel->wake(); });
    voice_run(lines, bus, panel, sound);
  }

  void notes(bool talks) {
    control.drain([&](char tag, const std::string& body) {
      if (tag == 16 && !ready) {
        ready = true;
        if (!talks) control.send(4, number(1) + std::string(32, 'a') + '\1');
      } else if (tag == 17 && talks && body.size() == 9 &&
                 body.substr(0, 8) == number(1)) {
        if (body[8] == 1 && !granted) {
          granted = true;
          control.send(3, number(1) + '\1');
        } else {
          require(body[8] == 2 && granted && !runs, "microphone interrupted");
          runs = true;
        }
      } else {
        require(tag == 20, "unexpected worker event");
      }
    });
  }
};

bool play(Case which, int round) {
#ifdef _WIN32
  Exercise e{which, wasapi_sound()->clock()};
  const char* output = "WASAPI";
#else
  Exercise e{which, micros};
  const char* output = "made";
#endif
  const char* name = which == Case::initial ? "initial" :
                     which == Case::middle ? "middle" : "control";
  std::printf("case=%s round=%d talker=%s listener=made-unpaused "
              "noise=none echo=off\n", name, round, output);
  Bell bell;
  Peer listener(bell, e, false), talker(bell, e, true);
  int64_t ready = 0, first_packet = 0;
  int packets = 0;
  const auto began = e.clock();
  auto pulse = began;
  while (true) {
    const auto now = e.clock();
    require(now - began < 10000000, "worker did not complete");
    if (now >= pulse) {
      talker.panel->wake();
      listener.panel->wake();
      pulse += ((now - pulse) / 10000 + 1) * 10000;
    }
    listener.notes(false);
    talker.notes(true);
    if (!ready && listener.ready && talker.ready) ready = now;
    if (ready && !e.press && now >= ready + 200000) {
      e.press = e.clock();
      talker.control.send(2, number(1) + '\1');
    }
    talker.media.drain([&](char tag, const std::string& body) {
#ifdef TRIAL_OLD_WIRE
      constexpr int offset = 8;
#else
      constexpr int offset = 16;
#endif
      require(tag == 33 && body.size() > offset + 4 &&
                  body.substr(0, 8) == number(1), "wrong packet or request");
      if (!packets++) first_packet = e.clock() - e.press.load();
      listener.media.send(32, number(1) + number(e.clock()) + body.substr(offset));
    });
    if (e.press && now >= e.press + marks * word + 400000) break;
    const auto left = pulse - e.clock();
    if (left > 0) bell.wait(static_cast<int>((left + 999) / 1000));
  }
  require(talker.runs && talker.panel->signs().request == 1,
          "press did not survive");
  talker.control.send(3, number(1) + '\0');
  talker.runner.finish();
  listener.runner.finish();
  e.check();
  std::array<int, marks> hits{};
  int first_block = -1, block = 0, last = -1, gap = 0, previous = 0;
  int64_t first_us = -1;
  for (const auto& heard : listener.decoded) {
    if (heard.time < e.press) continue;
    ++block;
    const int mark = heard.identify();
    if (mark < 0 || mark < last) continue;
    if (first_block < 0) {
      first_block = block;
      first_us = heard.time - e.press;
    } else {
      gap = std::max(gap, (block - previous - 1) * 10);
    }
    previous = block;
    last = mark;
    ++hits[mark];
  }
  int lost = 0;
  std::printf("first_packet_us=%" PRId64 " packets=%d first_block=%d first_us=%" PRId64
              " gap_ms=%d request=1 hits=", first_packet, packets,
              first_block, first_us, gap);
  for (int n : hits) std::printf("%d,", n);
  std::printf(" missing=");
  for (int i = 0; i < marks; ++i) {
    if (hits[i] >= 2) continue;
    std::printf("%d,", i + 1);
    ++lost;
  }
  const bool ok = !lost && gap <= 80 && first_us >= 0 && first_us <= 250000;
  std::printf(" lost=%d tail=%d %s\n", lost, hits.back() >= 2, ok ? "PASS" : "FAIL");
  return ok;
}
}  // namespace

#ifdef _WIN32
namespace wasapi {
void trial_write(IAudioClient& client) {
  if (!original) original = &client;
  require(original == &client, "render client replaced");
  active->wrote();
}

bool trial_defer() {
  active->filled = active->clock();
  return active->waiting();
}

void trial_started() {
  active->started = active->clock();
  ++active->starts;
}

void trial_render(IAudioClient& client, bool& started) {
  auto& e = *active;
  if (!e.filled) return;
  require(original == &client, "different client at restart");
  if (!started && !e.waiting()) {
    require(client.Start() == S_OK, "delayed Start");
    started = true;
    trial_started();
  }
  const auto down = e.press.load();
  if (e.which != Case::middle || !down) return;
  if (!e.stopped && e.clock() >= down + stop) {
    require(client.Stop() == S_OK, "Stop");
    e.stopped = e.clock();
    ++e.stops;
  }
  if (!e.resumed && e.clock() >= down + stop + pause_us) {
    require(client.Start() == S_OK, "restart");
    e.resumed = e.clock();
    ++e.starts;
  }
}
}  // namespace wasapi
#endif

int main() {
  std::setvbuf(stdout, nullptr, _IONBF, 0);
  int failures = 0;
  for (const auto which : {Case::control, Case::initial, Case::middle})
    for (int round = 1; round <= 5; ++round)
      if (!play(which, round)) ++failures;
  std::printf("cases=15 failures=%d\n", failures);
  return failures ? 1 : 0;
}
