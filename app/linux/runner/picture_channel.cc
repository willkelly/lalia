#include "picture_channel.h"

#include <map>
#include <memory>

#include "video_texture.h"

namespace {
struct Open {
  FlTextureRegistrar* registrar;
  const LaliaFeed* feed = nullptr;
  VideoTexture* texture = video_texture_new();

  // On the decoder's thread.
  static void wake(void* data) {
    auto* self = static_cast<Open*>(data);
    fl_texture_registrar_mark_texture_frame_available(
        self->registrar, FL_TEXTURE(self->texture));
  }

  explicit Open(FlTextureRegistrar* registrar) : registrar(registrar) {}

  void start(const LaliaFeed* next) {
    feed = next;
    video_texture_feed(texture, feed);
    wake(this);  // Clear any old picture even if the first one hasn't arrived.
    feed->listen(feed, wake, this);
  }

  void stop() {
    if (!feed) return;
    feed->listen(feed, nullptr, nullptr);
    video_texture_feed(texture, nullptr);
    feed = nullptr;
    // The next populate drops the planes and shrinks RGBA to one pixel.
    // Flutter may skip it once hidden. Until reuse or context teardown a
    // slot then retains up to 5.5 bytes/pixel (I420 + RGBA), 88 MiB at
    // 4096 square, excluding driver overhead. No feed is kept for that.
    wake(this);
  }

  ~Open() {
    stop();
    g_object_unref(texture);
  }

  Open(const Open&) = delete;
  Open& operator=(const Open&) = delete;
};

struct Pictures {
  FlTextureRegistrar* registrar;
  FlMethodChannel* methods;
  // As for films, unregistering does not fence a borrowed raster pointer.
  // Reuse at most the peak number of simultaneous watches in this view.
  std::map<int64_t, std::unique_ptr<Open>> slots;

  explicit Pictures(FlView* view)
      : registrar(FL_TEXTURE_REGISTRAR(g_object_ref(
            fl_engine_get_texture_registrar(fl_view_get_engine(view))))) {
    g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
    methods = fl_method_channel_new(
        fl_engine_get_binary_messenger(fl_view_get_engine(view)),
        "lalia/pictures", FL_METHOD_CODEC(codec));
    fl_method_channel_set_method_call_handler(methods, action, this, nullptr);
  }

  ~Pictures() {
    fl_method_channel_set_method_call_handler(methods, nullptr, nullptr,
                                              nullptr);
    g_object_unref(methods);
    slots.clear();
    g_object_unref(registrar);
  }

  static void action(FlMethodChannel*, FlMethodCall* call, gpointer data) {
    auto& self = *static_cast<Pictures*>(data);
    auto* method = fl_method_call_get_name(call);
    auto* args = fl_method_call_get_args(call);
    g_autoptr(FlValue) result = nullptr;
    // The app asks once whether this runner has pictures.
    if (g_str_equal(method, "ready")) {
      fl_method_call_respond_success(call, nullptr, nullptr);
      return;
    }
    if (fl_value_get_type(args) != FL_VALUE_TYPE_INT) {
      fl_method_call_respond_not_implemented(call, nullptr);
      return;
    }
    const int64_t number = fl_value_get_int(args);
    if (g_str_equal(method, "open")) {
      auto* feed = reinterpret_cast<const LaliaFeed*>(number);
      for (auto& [id, slot] : self.slots) {
        if (slot->feed) continue;
        slot->start(feed);
        result = fl_value_new_int(id);
        break;
      }
      if (!result) {
        auto made = std::make_unique<Open>(self.registrar);
        if (!fl_texture_registrar_register_texture(self.registrar,
                                                   FL_TEXTURE(made->texture))) {
          feed->release(feed);
          fl_method_call_respond_error(call, "texture", nullptr, nullptr,
                                       nullptr);
          return;
        }
        const int64_t id = fl_texture_get_id(FL_TEXTURE(made->texture));
        made->start(feed);
        self.slots.emplace(id, std::move(made));
        result = fl_value_new_int(id);
      }
    } else if (g_str_equal(method, "close")) {
      auto slot = self.slots.find(number);
      if (slot != self.slots.end()) slot->second->stop();
    } else {
      fl_method_call_respond_not_implemented(call, nullptr);
      return;
    }
    fl_method_call_respond_success(call, result, nullptr);
  }
};
}  // namespace

void register_pictures(FlView* view) {
  g_object_set_data_full(
      G_OBJECT(view), "lalia-pictures", new Pictures(view),
      [](gpointer data) { delete static_cast<Pictures*>(data); });
}
