// Optional Windows player. The Unix runner uses its own channel and fd.
#if defined(_WIN32) || defined(LALIA_PLAYER_LIBRARY_CHECK)
#include "library.h"

#include <mutex>
#include <queue>
#include <utility>

#include "flat_map.h"
#include "memory_film.h"
#ifdef LALIA_SUBTITLE_MODULE
#include "subtitle_module.h"
#endif

namespace {

class Library final : public PlayerSystem {
 public:
  Library(LaliaPlayerPost post, LaliaTakeFilmStream take, const char* folder,
          MediaBus* bus, const LaliaPlayerSubtitles* captions)
      : post_(post), take_(take), folder_(folder), bus_(bus) {
#ifdef LALIA_SUBTITLE_MODULE
    if (!captions) return;
    source_.lookup = captions->lookup;
    source_.file = captions->file;
    source_.dvd = captions->dvd;
    for (size_t i = 0; i < captions->count; ++i) {
      const auto& face = captions->faces[i];
      files_.emplace_back(face.bytes, face.size);
    }
#endif
  }
  ~Library() override { g_main_context_unref(context_); }

  void run() {
    g_main_context_push_thread_default(context_);
    init_player(folder_.c_str());
#ifdef LALIA_SUBTITLE_MODULE
    auto fonts = std::make_shared<subtitles::Fonts>();
    g_autofree char* fallback = g_build_filename(folder_.c_str(), "data",
        "flutter_assets", "fonts", "DejaVuSans.ttf", nullptr);
    fonts->fallback = fallback;
    if (!files_.empty()) subtitles::module().reading(*fonts, std::move(files_));
    source_.fonts = std::move(fonts);
#endif
    // The runner owns this same bus for the lifetime of the process.
    std::shared_ptr<MediaBus> borrowed(bus_, [](MediaBus*) {});
    players_ = make_players(*this, std::move(borrowed));
    listen_to_players(*players_, true);
    g_autoptr(GMainLoop) loop = g_main_loop_new(context_, FALSE);
    g_main_loop_run(loop);
  }

  void call(const uint8_t* bytes, size_t size) {
    std::lock_guard<std::mutex> lock(mutex_);
    calls_.emplace(bytes, bytes + size);
    if (calls_.size() != 1) return;
    g_autoptr(GSource) source = g_idle_source_new();
    g_source_set_priority(source, G_PRIORITY_DEFAULT);
    g_source_set_callback(
        source,
        [](gpointer data) -> gboolean {
          auto& self = *static_cast<Library*>(data);
          std::unique_lock<std::mutex> lock(self.mutex_);
          // Leave the front slot until the reply handler returns. A call
          // arriving meanwhile will use this same source, in order.
          auto bytes = std::move(self.calls_.front());
          lock.unlock();
          self.answer(bytes);
          lock.lock();
          self.calls_.pop();
          return !self.calls_.empty();
        },
        this, nullptr);
    g_source_attach(source, context_);
  }

  std::unique_ptr<PlayerScreen> screen() override { return make_film_screen(); }
  bool tell(PlayerMap event) override {
    const auto bytes = FlatMap::write(event);
    return post_(bytes.data(), bytes.size());
  }
  void hold(bool) override {}  // The window owns the sleep notification.
  std::unique_ptr<FilmStream> take(int64_t session, int64_t film) override {
    return MemoryFilm::take(take_, session, film);
  }
#ifdef LALIA_SUBTITLE_MODULE
  void subtitle_source(subtitles::Source& source) override {
    source.fonts = source_.fonts;
    if (!source.session) return;
    source.lookup = source_.lookup;
    source.file = source_.file;
    source.dvd = source_.dvd;
  }
#endif

 private:
  void answer(const std::vector<uint8_t>& bytes) {
    const auto args = FlatMap::read(bytes.data(), bytes.size());
    if (!args) return;
    const auto number = args->find("call");
    const auto method = args->find("method");
    if (number == args->end() || method == args->end()) return;
    const auto* name = std::get_if<std::string>(&method->second);
    const auto reply = [this, call = number->second](const char* refused,
                                                     PlayerMap answer) {
      answer["call"] = call;
      if (refused) answer["refused"] = std::string(refused);
      tell(std::move(answer));
    };
    if (name && *name == "sleep") {
      sleep_players(*players_);
      return;
    }
    if (!name || !knows_method(*name)) return reply("unknown", {});
    call_players(*players_, *name, *args, reply);
  }

  const LaliaPlayerPost post_;
  const LaliaTakeFilmStream take_;
  const std::string folder_;
  MediaBus* const bus_;
#ifdef LALIA_SUBTITLE_MODULE
  subtitles::Source source_;
  std::vector<std::string> files_;
#endif
  GMainContext* const context_ = g_main_context_new();
  std::unique_ptr<Players, void (*)(Players*)> players_{nullptr, nullptr};
  std::mutex mutex_;
  std::queue<std::vector<uint8_t>> calls_;
};

// Only the window thread starts the loop and submits commands.
Library* library = nullptr;

}  // namespace

bool lalia_player_start_windows(LaliaPlayerPost post, LaliaTakeFilmStream take,
                                const char* folder, MediaBus* bus,
                                const LaliaPlayerSubtitles* captions) {
  if (library || !post || !take || !folder || !*folder || !bus) return false;
  auto made = std::make_unique<Library>(post, take, folder, bus, captions);
  g_autoptr(GThread) thread = g_thread_try_new(
      "film-player",
      [](gpointer data) -> gpointer {
        static_cast<Library*>(data)->run();
        return nullptr;
      },
      made.get(), nullptr);
  if (!thread) return false;
  library = made.release();
  return true;
}

void lalia_player_call(const uint8_t* bytes, size_t size) {
  if (library && bytes && size) library->call(bytes, size);
}
#endif
