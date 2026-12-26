#include "picture_channel.h"

#include <map>
#include <memory>

#include "picture_texture.h"

namespace {
struct Open {
  FlTextureRegistrar* registrar;
  const LaliaFeed* feed;
  PictureTexture* texture;

  // On the decoder's thread.
  static void wake(void* data) {
    auto* self = static_cast<Open*>(data);
    fl_texture_registrar_mark_texture_frame_available(
        self->registrar, FL_TEXTURE(self->texture));
  }

  Open(FlTextureRegistrar* registrar, const LaliaFeed* feed)
      : registrar(registrar), feed(feed), texture(picture_texture_new(feed)) {
    fl_texture_registrar_register_texture(registrar, FL_TEXTURE(texture));
    feed->listen(feed, wake, this);
  }

  ~Open() {
    // No wake after this. The feed itself lives as long as the texture,
    // which the render thread may still hold.
    feed->listen(feed, nullptr, nullptr);
    fl_texture_registrar_unregister_texture(registrar, FL_TEXTURE(texture));
    g_object_unref(texture);
  }

  Open(const Open&) = delete;
  Open& operator=(const Open&) = delete;
};

struct Pictures {
  FlTextureRegistrar* registrar;
  FlMethodChannel* methods;
  std::map<int64_t, std::unique_ptr<Open>> open;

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
    open.clear();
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
      // The id is there only after the texture was registered.
      auto made = std::make_unique<Open>(self.registrar, feed);
      const int64_t id = fl_texture_get_id(FL_TEXTURE(made->texture));
      self.open.emplace(id, std::move(made));
      result = fl_value_new_int(id);
    } else if (g_str_equal(method, "close")) {
      self.open.erase(number);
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
