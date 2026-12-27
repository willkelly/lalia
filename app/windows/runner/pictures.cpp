#include "pictures.h"

#include <flutter/standard_method_codec.h>

#include <variant>

#include "picture_buffer.h"

namespace {
struct Shown {
  explicit Shown(const LaliaFeed* feed) : buffer(feed) {}
  PictureBuffer buffer;
  FlutterDesktopPixelBuffer pixels{};

  // Null, thus nothing is drawn, before the first picture.
  const FlutterDesktopPixelBuffer* Newest() {
    const auto next = buffer.Newest();
    if (!next.owner) return nullptr;
    pixels.buffer = next.rgba;
    pixels.width = next.width;
    pixels.height = next.height;
    return &pixels;
  }
};
}  // namespace

class Pictures::Open {
 public:
  Open(FlutterDesktopTextureRegistrarRef textures, const LaliaFeed* feed)
      : textures_(textures), shown_(std::make_unique<Shown>(feed)) {
    FlutterDesktopTextureInfo info{};
    info.type = kFlutterDesktopPixelBufferTexture;
    info.pixel_buffer_config.callback = [](size_t, size_t, void* data) {
      return static_cast<Shown*>(data)->Newest();
    };
    info.pixel_buffer_config.user_data = shown_.get();
    id_ = FlutterDesktopTextureRegistrarRegisterExternalTexture(textures, &info);
    if (id_ < 0) return;
    // On the decoder's thread. Flutter takes this from any thread.
    feed->listen(
        feed,
        [](void* data) {
          auto* self = static_cast<Open*>(data);
          FlutterDesktopTextureRegistrarMarkExternalTextureFrameAvailable(
              self->textures_, self->id_);
        },
        this);
  }

  ~Open() {
    if (id_ < 0) return;
    // No wake after this. The rest lives until the render thread is done.
    shown_->buffer.Close();
    FlutterDesktopTextureRegistrarUnregisterExternalTexture(
        textures_, id_, [](void* data) { delete static_cast<Shown*>(data); },
        shown_.release());
  }

  Open(const Open&) = delete;
  Open& operator=(const Open&) = delete;

  int64_t id() const { return id_; }

 private:
  const FlutterDesktopTextureRegistrarRef textures_;
  std::unique_ptr<Shown> shown_;
  int64_t id_;
};

Pictures::Pictures(flutter::FlutterEngine* engine)
    : textures_(FlutterDesktopRegistrarGetTextureRegistrar(
          engine->GetRegistrarForPlugin("LaliaPictures"))),
      methods_(engine->messenger(), "lalia/pictures",
               &flutter::StandardMethodCodec::GetInstance()) {
  methods_.SetMethodCallHandler([this](const auto& call, auto result) {
    // The app asks once whether this runner has pictures.
    if (call.method_name() == "ready") return result->Success();
    // Dart sends a small number in 32 bits.
    const auto* value = call.arguments();
    if (!value || !(std::holds_alternative<int32_t>(*value) ||
                    std::holds_alternative<int64_t>(*value)))
      return result->NotImplemented();
    const int64_t number = value->LongValue();
    if (call.method_name() == "open") {
      auto made = std::make_unique<Open>(
          textures_, reinterpret_cast<const LaliaFeed*>(number));
      const int64_t id = made->id();
      // Without a graphics card there are no textures.
      if (id < 0) return result->Error("texture");
      open_.emplace(id, std::move(made));
      return result->Success(flutter::EncodableValue(id));
    }
    if (call.method_name() != "close") return result->NotImplemented();
    open_.erase(number);
    result->Success();
  });
}

Pictures::~Pictures() { methods_.SetMethodCallHandler(nullptr); }
