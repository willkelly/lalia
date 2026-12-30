#include "player_channel.h"

#include <dlfcn.h>

#include <string>
#include <utility>

#include "../../player/player.h"
#ifdef LALIA_SUBTITLES
#include "../../player/subtitles.h"
#endif
#include "film_socket.h"
#include "media_bus.h"
#include "sleep_lock.h"
#include "video_texture.h"

namespace {

PlayerMap read_map(FlValue* args) {
  PlayerMap map;
  if (!args || fl_value_get_type(args) != FL_VALUE_TYPE_MAP) return map;
  for (size_t i = 0; i < fl_value_get_length(args); ++i) {
    auto* key = fl_value_get_map_key(args, i);
    auto* value = fl_value_get_map_value(args, i);
    if (fl_value_get_type(key) != FL_VALUE_TYPE_STRING) continue;
    auto& slot = map[fl_value_get_string(key)];
    switch (fl_value_get_type(value)) {
      case FL_VALUE_TYPE_BOOL:
        slot = !!fl_value_get_bool(value);
        break;
      case FL_VALUE_TYPE_INT:
        slot = int64_t(fl_value_get_int(value));
        break;
      case FL_VALUE_TYPE_STRING:
        slot = std::string(fl_value_get_string(value));
        break;
      default:
        break;
    }
  }
  return map;
}

struct Written {
  FlValue* operator()(std::monostate) const { return fl_value_new_null(); }
  FlValue* operator()(bool value) const { return fl_value_new_bool(value); }
  FlValue* operator()(int64_t value) const { return fl_value_new_int(value); }
  FlValue* operator()(const std::string& value) const {
    return fl_value_new_string(value.c_str());
  }
};

FlValue* write_map(const PlayerMap& map) {
  auto* written = fl_value_new_map();
  for (const auto& [name, value] : map)
    fl_value_set_string_take(written, name.c_str(), std::visit(Written{}, value));
  return written;
}

// Unregistering is not a fence for the raster thread, which looks textures
// up by borrowed pointer. So a texture stays registered and is used again. We
// drop our reference on close. The registrar keeps its own until the engine's
// shutdown has joined that thread.
struct Slot {
  VideoTexture* texture = nullptr;
  VideoTexture* layer = nullptr;
  bool busy = false;
};

class Screen : public PlayerScreen {
 public:
  Screen(FlTextureRegistrar* registrar, Slot& slot)
      : registrar_(registrar), slot_(slot) {
    slot.busy = true;
  }
  ~Screen() override {
    if (slot_.layer) video_texture_clear(slot_.layer);
    slot_.busy = false;
  }
  int64_t id() override {
    return fl_texture_get_id(FL_TEXTURE(slot_.texture));
  }
  bool show(GstSample* sample) override {
    if (!sample) {
      video_texture_clear(slot_.texture);
    } else if (!video_texture_push(slot_.texture, sample, frames)) {
      return false;
    }
    return fl_texture_registrar_mark_texture_frame_available(
        registrar_, FL_TEXTURE(slot_.texture));
  }
  int64_t subtitle_id() override {
    if (!slot_.layer) {
      g_autoptr(VideoTexture) texture = video_texture_new();
      if (!fl_texture_registrar_register_texture(registrar_, FL_TEXTURE(texture)))
        return -1;
      slot_.layer = static_cast<VideoTexture*>(g_object_ref(texture));
    }
    return fl_texture_get_id(FL_TEXTURE(slot_.layer));
  }
  bool subtitle(GstSample* sample, std::function<void()> failed) override {
    if (!slot_.layer) return !sample;
    if (!sample) {
      video_texture_clear(slot_.layer);
    } else if (!video_texture_push(slot_.layer, sample, {}, std::move(failed))) {
      return false;
    }
    return fl_texture_registrar_mark_texture_frame_available(
        registrar_, FL_TEXTURE(slot_.layer));
  }
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
  void evidence(PlayerMap& map) override {
    const auto frame = video_texture_displayed(slot_.texture);
    map["displayed_at_us"] = int64_t(frame.read_at_us);
    if (GST_CLOCK_TIME_IS_VALID(frame.pts)) {
      map["displayed_ns"] = int64_t(frame.pts);
      map["copied_at_us"] = int64_t(frame.copied_at_us);
    }
  }
#endif

 private:
  FlTextureRegistrar* registrar_;
  Slot& slot_;
};

// The player of one view.
class Channel : public PlayerSystem {
 public:
  Channel(FlEngine* engine, std::function<void()> wake)
      : audio(std::make_shared<MediaBus>(std::move(wake))),
        registrar_(FL_TEXTURE_REGISTRAR(
            g_object_ref(fl_engine_get_texture_registrar(engine)))) {
    auto* messenger = fl_engine_get_binary_messenger(engine);
    g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
    methods_ =
        fl_method_channel_new(messenger, "lalia/player", FL_METHOD_CODEC(codec));
    events_ = fl_event_channel_new(messenger, "lalia/player/events",
                                   FL_METHOD_CODEC(codec));
    fl_method_channel_set_method_call_handler(methods_, call, this, nullptr);
    fl_event_channel_set_stream_handlers(events_, listen<true>, listen<false>,
                                         this, nullptr);
  }
  ~Channel() override {
    players_.reset();
    fl_method_channel_set_method_call_handler(methods_, nullptr, nullptr,
                                              nullptr);
    fl_event_channel_set_stream_handlers(events_, nullptr, nullptr, nullptr,
                                         nullptr);
    for (auto& slot : slots_) {
      g_clear_object(&slot.texture);
      g_clear_object(&slot.layer);
    }
    g_object_unref(events_);
    g_object_unref(methods_);
    g_object_unref(registrar_);
  }

  std::unique_ptr<PlayerScreen> screen() override {
    for (auto& slot : slots_) {
      if (slot.busy) continue;
      if (!slot.texture) {
        g_autoptr(VideoTexture) texture = video_texture_new();
        if (!fl_texture_registrar_register_texture(registrar_,
                                                   FL_TEXTURE(texture)))
          return nullptr;
        slot.texture = static_cast<VideoTexture*>(g_object_ref(texture));
      }
      return std::make_unique<Screen>(registrar_, slot);
    }
    return nullptr;
  }
  bool tell(PlayerMap event) override {
    g_autoptr(FlValue) value = write_map(event);
    return fl_event_channel_send(events_, value, nullptr, nullptr);
  }
  void hold(bool on) override { on ? sleep_.hold() : sleep_.release(); }
  // Dart has loaded the core before.
  std::unique_ptr<FilmStream> take(int64_t session, int64_t film) override {
    using Take = int (*)(uint64_t, uint32_t);
    static const auto take = [] {
      auto* core = dlopen("liblalia_api.so", RTLD_NOW | RTLD_NOLOAD);
      return core ? reinterpret_cast<Take>(dlsym(core, "lalia_take_film"))
                  : nullptr;
    }();
    int fd = take ? take(session, film) : -1;
    return fd < 0 ? nullptr : std::make_unique<FilmSocket>(fd);
  }

  const std::shared_ptr<MediaBus> audio;

 private:
#ifdef LALIA_SUBTITLES
  std::shared_ptr<const subtitles::Fonts> fonts_;
  bool reported_face_ = false;

  // The app passes only its verified reading faces before opening a film.
  // A public build needs just the same public asset already used by Flutter.
  void reading_faces(FlValue* list) {
    auto fonts = std::make_shared<subtitles::Fonts>();
    g_autofree char* program = g_file_read_link("/proc/self/exe", nullptr);
    if (program) {
      g_autofree char* folder = g_path_get_dirname(program);
      g_autofree char* asset = g_build_filename(
          folder, "data", "flutter_assets", "fonts", "DejaVuSans.ttf", nullptr);
      fonts->fallback = asset;
    }
    fonts_ = fonts;
    if (!list || fl_value_get_type(list) != FL_VALUE_TYPE_LIST) return;
    std::vector<std::string> faces;
    size_t room = 16 << 20;
    for (size_t i = 0; i < fl_value_get_length(list); ++i) {
      auto* item = fl_value_get_list_value(list, i);
      if (fl_value_get_type(item) != FL_VALUE_TYPE_UINT8_LIST) return;
      const auto size = fl_value_get_length(item);
      if (!size || size > room) return;
      room -= size;
      faces.emplace_back(
          reinterpret_cast<const char*>(fl_value_get_uint8_list(item)), size);
    }
    fonts->reading(std::move(faces));
  }

  void subtitle_source(subtitles::Source& source) override {
    if (!fonts_) reading_faces(nullptr);
    if (!reported_face_) {
      g_message("Subtitles: %s", fonts_->faces.empty() ? "public face" : "reading face");
      reported_face_ = true;
    }
    source.fonts = fonts_;
    if (!source.session) return;
    static auto* core = dlopen("liblalia_api.so", RTLD_NOW | RTLD_NOLOAD);
    if (core) {
      source.lookup = reinterpret_cast<decltype(source.lookup)>(
          dlsym(core, "lalia_film_subtitles_through"));
      source.file = reinterpret_cast<decltype(source.file)>(
          dlsym(core, "lalia_subtitle_file"));
      source.dvd = reinterpret_cast<decltype(source.dvd)>(
          dlsym(core, "lalia_subtitle_dvd"));
    }
  }
#endif

  static void call(FlMethodChannel*, FlMethodCall* request, gpointer data) {
    const std::string method = fl_method_call_get_name(request);
#ifdef LALIA_SUBTITLES
    if (method == "readingFaces") {
      static_cast<Channel*>(data)->reading_faces(fl_method_call_get_args(request));
      fl_method_call_respond_success(request, nullptr, nullptr);
      return;
    }
#endif
    if (!knows_method(method)) {
      fl_method_call_respond_not_implemented(request, nullptr);
      return;
    }
    const std::shared_ptr<FlMethodCall> asked(
        FL_METHOD_CALL(g_object_ref(request)), g_object_unref);
    call_players(
        *static_cast<Channel*>(data)->players_, method,
        read_map(fl_method_call_get_args(request)),
        [asked](const char* refused, PlayerMap answer) {
          if (refused) {
            const auto detail =
                answer.find(answer.count("sound") ? "sound" : "format");
            g_autoptr(FlValue) value =
                detail == answer.end() ? nullptr
                                       : std::visit(Written{}, detail->second);
            fl_method_call_respond_error(asked.get(), refused, nullptr, value,
                                         nullptr);
          } else {
            g_autoptr(FlValue) value =
                answer.empty() ? nullptr : write_map(answer);
            fl_method_call_respond_success(asked.get(), value, nullptr);
          }
        });
  }

  template <bool on>
  static FlMethodErrorResponse* listen(FlEventChannel*, FlValue*,
                                       gpointer data) {
    listen_to_players(*static_cast<Channel*>(data)->players_, on);
    return nullptr;
  }

  FlTextureRegistrar* registrar_;
  FlMethodChannel* methods_;
  FlEventChannel* events_;
  Slot slots_[2];
  SleepLock sleep_{[this] { sleep_players(*players_); }};
  std::unique_ptr<Players, void (*)(Players*)> players_ =
      make_players(*this, audio);
};

}  // namespace

std::shared_ptr<MediaBus> register_player(FlView* view,
                                          std::function<void()> wake) {
  auto* channel = new Channel(fl_view_get_engine(view), std::move(wake));
  g_object_set_data_full(G_OBJECT(view), "lalia-players", channel,
                         [](gpointer data) { delete static_cast<Channel*>(data); });
  g_signal_connect(view, "destroy", G_CALLBACK(close_players), nullptr);
  return channel->audio;
}

void close_players(FlView* view) {
  g_object_set_data(G_OBJECT(view), "lalia-players", nullptr);
}
