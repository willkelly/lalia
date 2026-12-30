// Run beside the staged DLL: player_dll_check ABSOLUTE-EXE-FOLDER FILM...
// Use the runner's end of the ABI, without Flutter, the core or a device.
#include "library.h"

#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <fstream>
#include <iterator>
#include <mutex>

#include "../../../app/linux/runner/media_bus.h"
#include "../../../backend/screen/feed.h"
#include "flat_map.h"

namespace {
void check(bool good, const char* what) {
  if (good) return;
  std::fprintf(stderr, "FAILED: %s\n", what);
  std::_Exit(1);
}

std::mutex mutex;
std::condition_variable changed;
std::deque<PlayerMap> messages;

struct Film {
  std::vector<uint8_t> bytes;
  uint64_t offset = 0;
  uint32_t pending = 0;
  std::atomic<bool> stopped{false};
  bool released = false;
};
Film* current;
constexpr int64_t session = (int64_t{1} << 40) + 7;

LaliaFilmStream take(uint64_t owner, uint32_t number) {
  check(owner == session && number == 17, "film identity");
  return {
      current,
      [](void* state, uint64_t offset, uint32_t length) {
        auto& film = *static_cast<Film*>(state);
        if (film.stopped) return false;
        if (!length) return offset == 0;  // Bytes are already available.
        check(!film.pending && offset <= film.bytes.size() &&
                  length <= film.bytes.size() - offset,
              "bounded request");
        film.offset = offset;
        film.pending = length;
        return true;
      },
      [](void* state, uint8_t* out, uint32_t length) {
        auto& film = *static_cast<Film*>(state);
        check(length == film.pending, "complete answer");
        std::memcpy(out, film.bytes.data() + film.offset, length);
        film.pending = 0;
        return !film.stopped;
      },
      [](void* state) {
        check(!static_cast<Film*>(state)->stopped.exchange(true), "one interrupt");
      },
      [](void* state) {
        auto& film = *static_cast<Film*>(state);
        std::lock_guard<std::mutex> lock(mutex);
        check(film.stopped && !film.released, "one release after interrupt");
        film.released = true;
        changed.notify_one();
      }};
}

bool post(const uint8_t* bytes, size_t size) {
  auto message = FlatMap::read(bytes, size);
  check(message.has_value(), "standard codec reply");
  if (message->count("refused"))
    check(false, std::get<std::string>(message->at("refused")).c_str());
  if (message->count("event")) {
    const auto& event = std::get<std::string>(message->at("event"));
    check(event != "error", "playback error");
    if (event != "aligned" && event != "ended") return true;
  }
  std::lock_guard<std::mutex> lock(mutex);
  messages.push_back(std::move(*message));
  changed.notify_one();
  return true;
}

PlayerMap next() {
  std::unique_lock<std::mutex> lock(mutex);
  changed.wait(lock, [] { return !messages.empty(); });
  auto message = std::move(messages.front());
  messages.pop_front();
  return message;
}

PlayerMap call(const char* method, PlayerMap args = {}) {
  static int64_t number = 0;
  args["method"] = std::string(method);
  args["call"] = ++number;
  args["player"] = int64_t{1};
  const auto bytes = FlatMap::write(args);
  lalia_player_call(bytes.data(), bytes.size());
  auto reply = next();
  check(reply["call"] == PlayerValue(number), "ordered reply");
  return reply;
}

int listen(MediaBus& bus) {
  call("target", {{"revision", int64_t{2}}, {"position_ms", int64_t{0}},
                  {"rate_milli", int64_t{1000}}, {"playing", true}});
  auto aligned = next();
  check(aligned["revision"] == PlayerValue(int64_t{2}) &&
            aligned["rate_milli"] == PlayerValue(int64_t{1000}) &&
            aligned["playing"] == PlayerValue(true),
        "playing at normal speed");

  // Supply the voice worker's clock: one stereo block per 10 ms until EOS.
  // Measure separate 100 ms windows (44 cycles) so silence at either end
  // or an underrun needn't spoil the measurement of the whole film.
  int tones = 0, count = 0;
  double power = 0, in = 0, across = 0;
  for (;;) {
    {
      std::unique_lock<std::mutex> lock(mutex);
      if (changed.wait_for(lock, std::chrono::milliseconds(10),
                           [] { return !messages.empty(); }))
        break;
    }
    float block[480][2]{};
    bus.mix(block, 0);
    for (const auto& sample : block) {
      const double angle = 2 * G_PI * 440 * count++ / 48000;
      power += sample[0] * sample[0];
      in += sample[0] * std::cos(angle);
      across += sample[0] * std::sin(angle);
    }
    if (count == 4800) {
      const double level = std::sqrt(power / count);
      const double tone = std::sqrt(2 * (in * in + across * across)) / count;
      if (level > .05 && tone > .95 * level) ++tones;
      count = 0;
      power = in = across = 0;
    }
  }
  check(next()["event"] == PlayerValue(std::string("ended")), "end of film");
  return tones * 100;
}

void play(MediaBus& bus, const char* path, bool keep_feed) {
  std::printf("%s\n", path);
  std::ifstream file(path, std::ios::binary);
  Film film;
  film.bytes.assign(std::istreambuf_iterator<char>(file), {});
  check(!film.bytes.empty(), "fixture readable");
  current = &film;
  auto opened = call("open", {{"session", session}, {"film", int64_t{17}},
                              {"size", int64_t(film.bytes.size())},
                              {"revision", int64_t{0}}});
  check(opened["audio"] == PlayerValue(std::string("available")), "mixed audio");
  const bool available = !std::getenv("LALIA_MISSING_RENDERER");
  check((opened["has_subtitles"] == PlayerValue(true)) == available,
        "optional subtitle renderer");
  if (available) {
    const auto listed = call("subtitleTracks");
    const auto* overlay = reinterpret_cast<const LaliaFeed*>(
        std::get<int64_t>(listed.at("subtitle_texture")));
    check(overlay && listed.count("subtitle_languages"), "independent subtitle feed");
    overlay->release(overlay);
  }
  const auto* feed = reinterpret_cast<const LaliaFeed*>(
      std::get<int64_t>(opened.at("texture")));
  check(feed, "feed");
  std::atomic<int> wakes{0};
  feed->listen(feed, [](void* data) { ++*static_cast<std::atomic<int>*>(data); },
               &wakes);
  LaliaPicture first{}, second{};
  check(wakes == 1 && feed->take(feed, &first) && first.owner &&
            first.width == 160 && first.height == 90 && first.rgba &&
            !feed->take(feed, &second),
        "one pending preroll");

  // The EXE walks the track vector populated by the DLL and invokes its
  // route callbacks. Return to Mixed before starting playback.
  bus.route(MediaBus::Route::Handoff);
  check(bus.ready(), "handoff while paused");
  bus.route(MediaBus::Route::Mixed);
  call("target", {{"revision", int64_t{1}}, {"position_ms", int64_t{200}},
                  {"rate_milli", int64_t{1250}}, {"playing", false}});
  check(next()["revision"] == PlayerValue(int64_t{1}) && wakes == 2 &&
            feed->take(feed, &second) && second.owner && second.width == 160 &&
            second.height == 90,
        "new picture after seek");
  const auto drop = feed->drop;
  drop(second);
  // Either side can close first. A late open reply still owns the feed.
  if (keep_feed)
    feed->listen(feed, nullptr, nullptr);
  else
    feed->release(feed);
  const int tone_ms = listen(bus);
  call("close");
  {
    std::unique_lock<std::mutex> lock(mutex);
    changed.wait(lock, [&] { return film.released; });
  }
  check(wakes == 2, "no wake after disconnect");
  if (keep_feed) {
    LaliaPicture clear{};
    check(feed->take(feed, &clear) && clear.owner && clear.width == 1 &&
              clear.height == 1 && clear.rgba && clear.rgba[3] == 0,
          "transparent clear after player close");
    feed->release(feed);
    drop(clear);
  }
  const auto* row = first.rgba + 30 * 160 * 4;
  check(row[10 * 4 + 1] > 140 && row[150 * 4 + 1] < 60 &&
            row[150 * 4 + 2] > 140,
        "packed RGBA bars after decoder and feed release");
  drop(first);
  std::printf("  %d ms of 440 Hz in the mixed output\n", tone_ms);
  check(tone_ms >= 300, "at least 300 ms of mixed 440 Hz audio");
}
}  // namespace

int main(int argc, char** argv) {
  std::setvbuf(stdout, nullptr, _IONBF, 0);
  check(argc >= 3, "player_dll_check ABSOLUTE-EXE-FOLDER FILM...");
  static MediaBus bus([] {});
  bus.route(MediaBus::Route::Mixed);
  LaliaPlayerSubtitles captions{};
  captions.file = [](uint64_t, uint32_t, uint32_t, void*, LaliaSubtitleScript,
                     LaliaSubtitleLine) { return false; };
  check(lalia_player_start_windows(post, take, argv[1], &bus, &captions), "start DLL");
  for (int i = 2; i < argc; ++i) play(bus, argv[i], i % 2 == 0);
  std::puts("PASS: player DLL, mixed 440 Hz, preroll, seek and retained pixels");
  std::_Exit(0);  // As in the runner, the control loop lives until exit.
}
