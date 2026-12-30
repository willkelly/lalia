// Silent. No engine, window or device. Feed synthetic colour bars through
// the same random access endpoint, demuxer, decoders, mix and surface.
#import <Foundation/Foundation.h>

#include <atomic>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iterator>
#include <mutex>
#include <vector>

#include "../../linux/runner/media_bus.h"
#include "../../player/memory_film.h"
#include "../../player/subtitle_surface.h"
#include "../Runner/FilmPixels.h"
#include "Bars.h"

#ifdef LALIA_FILM_CHECK_TEXTURE
#import "../Runner/LaliaTexture.h"

@interface CheckRegistry : NSObject <FlutterTextureRegistry>
@property(nonatomic, strong) id<FlutterTexture> texture;
@end

@implementation CheckRegistry
- (int64_t)registerTexture:(id<FlutterTexture>)texture {
  self.texture = texture;
  return 73;
}
- (void)textureFrameAvailable:(int64_t)number {}
- (void)unregisterTexture:(int64_t)number {
  if (number == 73) self.texture = nil;
}
@end
#endif

namespace {
void check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "FAILED: %s\n", what);
  std::abort();
}

constexpr int64_t session = (int64_t{1} << 40) + 7;
struct Film {
  explicit Film(GMainContext* context) : context(context) {}
  GMainContext* context;
  std::vector<uint8_t> bytes;
  uint64_t offset = 0;
  uint32_t length = 0;
  bool taken = false;
  std::atomic<bool> stopped{false};
  std::atomic<bool> released{false};
  std::mutex mutex;
  std::condition_variable arrived;
  bool header = true;
  bool loaded = false;

  void supply() {
    std::lock_guard<std::mutex> lock(mutex);
    loaded = true;
    arrived.notify_one();
  }

  // Only the header is here at first. The next pull cannot finish until
  // the control context has serviced another event while the read waits.
  void wait_for_bytes() {
    std::unique_lock<std::mutex> lock(mutex);
    if (header) {
      check(!offset && length == sizeof(FilmStream::header), "header first");
      header = false;
      return;
    }
    if (loaded) return;
    check(!g_main_context_is_owner(context), "blocked pull off the control loop");
    g_autoptr(GSource) source = g_idle_source_new();
    g_source_set_callback(
        source, [](gpointer data) -> gboolean {
          static_cast<Film*>(data)->supply();
          return G_SOURCE_REMOVE;
        },
        this, nullptr);
    g_source_attach(source, context);
    arrived.wait(lock, [&] { return loaded; });
  }
};
Film* current;

LaliaFilmStream take_stream(uint64_t owner, uint32_t number) {
  check(owner == session && number == 17, "film identity");
  if (current->taken) return {};
  current->taken = true;
  return {
      current,
      [](void* state, uint64_t offset, uint32_t length) {
        auto& film = *static_cast<Film*>(state);
        if (film.stopped) return false;
        if (!length) return offset == 0;
        check(!film.length && offset <= film.bytes.size() &&
                  length <= film.bytes.size() - offset,
              "one bounded read");
        film.offset = offset;
        film.length = length;
        return true;
      },
      [](void* state, uint8_t* out, uint32_t length) {
        auto& film = *static_cast<Film*>(state);
        check(film.length == length, "drain the complete answer");
        film.wait_for_bytes();
        std::memcpy(out, film.bytes.data() + film.offset, length);
        film.length = 0;
        return !film.stopped;
      },
      [](void* state) {
        check(!static_cast<Film*>(state)->stopped.exchange(true), "one interrupt");
      },
      [](void* state) {
        auto& film = *static_cast<Film*>(state);
        check(film.stopped && !film.released.exchange(true), "one release after close");
      }};
}

struct View {
  bool direct = false;
  int frames = 0;
  bool clear = false;
  CVPixelBufferRef first = nullptr;
  ~View() {
    if (first) CVPixelBufferRelease(first);
  }
};

struct Screen final : PlayerScreen {
  View& seen;
  FilmPixels pixels;
#ifdef LALIA_FILM_CHECK_TEXTURE
  CheckRegistry* registry = [[CheckRegistry alloc] init];
  LaliaTexture* texture = [[LaliaTexture alloc] initWithRegistry:registry];
  ~Screen() override {
    [texture close];
    check(!registry.texture, "Flutter unregistered the texture");
  }
#endif
  explicit Screen(View& view) : seen(view) {}
  int64_t id() override { return 73; }
  bool show(GstSample* sample) override {
    seen.clear = sample == nullptr;
    if (!sample) {
#ifdef LALIA_FILM_CHECK_TEXTURE
      [texture publish:nullptr];
      check(![registry.texture copyPixelBuffer], "Flutter saw the clear");
#endif
      return true;
    }
    auto picture = pixels.frame(sample);
    check(picture && CVPixelBufferGetIOSurface(picture), "Metal surface");
    const auto format = CVPixelBufferGetPixelFormatType(picture);
    if (!seen.frames) {
      auto* caps = gst_caps_get_structure(gst_sample_get_caps(sample), 0);
      std::printf("decoder=%s surface=%c%c%c%c\n",
                  gst_structure_get_string(caps, "format"), int(format >> 24),
                  int(format >> 16 & 255), int(format >> 8 & 255), int(format & 255));
    }
    check(format == kCVPixelFormatType_32BGRA, "BGRA surface");
#ifdef LALIA_FILM_CHECK_TEXTURE
    [texture publish:picture];
    auto displayed = [registry.texture copyPixelBuffer];
    check(displayed == picture, "Flutter received the identical buffer");
    CVPixelBufferRelease(displayed);
#endif
    auto* buffer = gst_sample_get_buffer(sample);
    auto native = FilmPixels::native(buffer);
    if (!seen.frames && !native) {
      // Only fixed type names and lengths, never addresses or media tags.
      gpointer cursor = nullptr;
      while (auto* meta = gst_buffer_iterate_meta(buffer, &cursor))
        std::printf("  %s: %zu bytes\n", g_type_name(meta->info->type),
                    meta->info->size);
    }
    if (native) {
      check(native == picture, "the identical decoder surface");
      seen.direct = true;
    }
    if (!seen.frames++) seen.first = CVPixelBufferRetain(picture);
    CVPixelBufferRelease(picture);
    return true;
  }
};

struct Window final : PlayerSystem {
  View view;
  bool held = false;
  int64_t aligned = -1;
  bool asleep = false;
  std::unique_ptr<PlayerScreen> screen() override {
    return std::make_unique<Screen>(view);
  }
  bool tell(PlayerMap event) override {
    const auto& name = std::get<std::string>(event.at("event"));
    if (name == "aligned") {
      aligned = std::get<int64_t>(event.at("revision"));
      check(aligned == 2 || aligned == 3, "no superseded alignment");
      check(std::get<int64_t>(event.at("rate_milli")) == 1250, "chosen speed");
      check(std::get<bool>(event.at("playing")) == (aligned == 3), "room target");
    }
    if (name == "error") {
      check(std::get<std::string>(event.at("kind")) == "asleep", "sleep refusal");
      asleep = true;
    }
    return true;
  }
  void hold(bool on) override { held = on; }
  std::unique_ptr<FilmStream> take(int64_t owner, int64_t number) override {
    return MemoryFilm::take(take_stream, owner, number);
  }
};

void edge() {
  g_autoptr(GstSample) sample = nullptr;
  check(subtitles::surface(2, 1, 0, sample, [](guint8* p) {
    p[0] = 128;
    p[1] = 64;
    p[3] = 128;
    return true;
  }), "half-transparent subtitle sample");
  FilmPixels pixels;
  auto frame = pixels.frame(sample);
  check(frame && CVPixelBufferGetPixelFormatType(frame) == kCVPixelFormatType_32BGRA &&
            CVPixelBufferLockBaseAddress(frame, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess,
        "subtitle BGRA texture");
  const auto* p = static_cast<const uint8_t*>(CVPixelBufferGetBaseAddress(frame));
  check(p && p[3] == 128 && !p[4] && !p[5] && !p[6] && !p[7], "alpha and clear pixel");
  for (int background : {0, 255}) {
    const int behind = (255 - p[3]) * background / 255;
    check(p[0] + behind == (background ? 127 : 0) &&
              p[1] + behind == (background ? 191 : 64) &&
              p[2] + behind == (background ? 255 : 128), "premultiplied edge");
  }
  CVPixelBufferUnlockBaseAddress(frame, kCVPixelBufferLock_ReadOnly);
  CVPixelBufferRelease(frame);
}

void play(GMainContext* context, const std::string& path, bool bars) {
  Film film(context);
  std::ifstream file(path, std::ios::binary);
  film.bytes.assign(std::istreambuf_iterator<char>(file), {});
  check(!film.bytes.empty(), "fixture readable");
  current = &film;
  Window window;
  auto bus = std::make_shared<MediaBus>([] {});
  bus->route(MediaBus::Route::Mixed);
  auto players = make_players(window, bus);
  listen_to_players(*players, true);
  bool opened = false;
  call_players(*players, "open",
               {{"player", int64_t{1}}, {"session", session}, {"film", int64_t{17}},
                {"size", int64_t(film.bytes.size())}, {"revision", int64_t{0}}},
               [&](const char* code, PlayerMap reply) {
                 check(!code, code);
#ifdef LALIA_PACKED_CHECK
                 check((reply.count("has_subtitles") && std::get<bool>(reply.at("has_subtitles"))) ==
                           !std::getenv("LALIA_MISSING_RENDERER"), "optional subtitle renderer");
#endif
                 check(std::get<int64_t>(reply.at("texture")) == 73 &&
                           std::get<int64_t>(reply.at("width")) == (bars ? 512 : 160) &&
                           std::get<int64_t>(reply.at("height")) == (bars ? 256 : 90),
                       "texture and display aspect ratio");
                 check(std::get<std::string>(reply.at("audio")) ==
                           (bars ? "none" : "available"),
                       "expected sound track status");
                 opened = true;
               });
  while (!opened) g_main_context_iteration(context, TRUE);
  check(window.held && window.view.frames == 1 && film.taken && film.loaded,
        "preroll after the missing bytes arrived");
  if (bars) {
    auto first = window.view.first;
    check(CVPixelBufferGetWidth(first) == 512 && CVPixelBufferGetHeight(first) == 256 &&
              CVPixelBufferLockBaseAddress(first, kCVPixelBufferLock_ReadOnly) ==
                  kCVReturnSuccess,
          "read the colour bars");
    const auto stride = CVPixelBufferGetBytesPerRow(first);
    const auto* data = static_cast<const uint8_t*>(CVPixelBufferGetBaseAddress(first));
    check(data && stride >= 512 * 4, "packed BGRA");
    std::printf("path=%s\n", window.view.direct ? "direct" : "converted");
    print_bars(data, stride, true);
    CVPixelBufferUnlockBaseAddress(first, kCVPixelBufferLock_ReadOnly);
    players.reset();
    check(window.view.clear && film.released, "colour film released");
    return;
  }
  const auto target = [&](int64_t revision, int64_t ms, bool play) {
    call_players(*players, "target",
                 {{"player", int64_t{1}}, {"revision", revision},
                  {"position_ms", ms}, {"rate_milli", int64_t{1250}}, {"playing", play}},
                 [](const char* code, PlayerMap) { check(!code, code); });
  };
  target(1, 500, false);
  target(2, 200, false);
  while (window.aligned < 2) g_main_context_iteration(context, TRUE);
  check(window.view.frames >= 2 && !window.view.clear, "replacement seek");
  target(3, 200, true);
  while (window.aligned < 3) g_main_context_iteration(context, TRUE);
  sleep_players(*players);
  players.reset();
  check(window.asleep && !window.held && window.view.clear && film.released,
        "sleep clears and releases the film");
  auto first = window.view.first;
  check(CVPixelBufferLockBaseAddress(first, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess,
        "retain a picture beyond decoder teardown");
  // Leftmost grey and rightmost blue, in the upper two thirds of SMPTE bars.
  const auto* row = static_cast<const uint8_t*>(CVPixelBufferGetBaseAddress(first)) +
                    30 * CVPixelBufferGetBytesPerRow(first);
  check(row[10 * 4 + 1] > 140 && row[150 * 4 + 1] < 60 && row[150 * 4] > 140,
        "colour bars after release");
  CVPixelBufferUnlockBaseAddress(first, kCVPixelBufferLock_ReadOnly);
  const auto name = path.substr(path.find_last_of('/') + 1);
  std::printf("%s: %s\n", name.c_str(), window.view.direct ? "native" : "converted");
#ifdef LALIA_FILM_CHECK_SOFTWARE
  check(!window.view.direct, "forced software");
#else
  if (name == "H264-AAC.mp4" || name == "HEVC-AC3.mkv")
    check(window.view.direct, "VideoToolbox handed its actual surface to the screen");
#endif
}
}  // namespace

int main(int argc, char** argv) {
  std::setvbuf(stdout, nullptr, _IONBF, 0);
  check(argc >= 3, "film_check PLUGIN-DIRECTORY [--bars] FILM...");
  const bool bars = std::strcmp(argv[2], "--bars") == 0;
  check(!bars || argc == 4, "one colour film");
  @autoreleasepool {
    check(init_player(argv[1]), "pinned registry");
    edge();
    if (!bars) {
      for (auto name : {"avdec_h264", "avdec_h265", "dcaparse", "avdec_dca",
                        "avdec_truehd", "ac3parse", "avdec_ac3", "avdec_eac3"}) {
        g_autoptr(GstElementFactory) factory = gst_element_factory_find(name);
        check(factory, name);
      }
    }
#ifndef LALIA_PACKED_CHECK
    check(!gst_element_factory_find("osxaudiosink"), "no audio device plugin");
#endif
#ifdef LALIA_FILM_CHECK_SOFTWARE
    check(!gst_element_factory_find("vtdec"), "software registry");
#endif
    g_autoptr(GMainContext) context = g_main_context_new();
    g_main_context_push_thread_default(context);
    for (int i = bars ? 3 : 2; i < argc; ++i) {
      @autoreleasepool {
        play(context, argv[i], bars);
      }
    }
    g_main_context_pop_thread_default(context);
  }
  if (!bars)
    std::puts("PASS: in-memory preroll, replacement seek, play, sleep and release");
}
