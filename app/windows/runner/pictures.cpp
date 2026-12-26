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
    const auto& next = buffer.Newest();
    if (!next.rgba) return nullptr;
    pixels.buffer = next.rgba.get();
    pixels.width = next.width;
    pixels.height = next.height;
    return &pixels;
  }
};

// A Windows runner can have the channel but no support for textures.
// Probe with no feed, before taking a viewer's place on the sender.
int64_t Register(FlutterDesktopTextureRegistrarRef textures, Shown* shown) {
  if (!textures) return -1;
  FlutterDesktopTextureInfo info{};
  info.type = kFlutterDesktopPixelBufferTexture;
  info.pixel_buffer_config.callback = [](size_t, size_t, void* data) {
    return data ? static_cast<Shown*>(data)->Newest() : nullptr;
  };
  info.pixel_buffer_config.user_data = shown;
  return FlutterDesktopTextureRegistrarRegisterExternalTexture(textures, &info);
}
}  // namespace

class Pictures::Open {
 public:
  Open(FlutterDesktopTextureRegistrarRef textures, const LaliaFeed* feed)
      : textures_(textures), shown_(std::make_unique<Shown>(feed)) {
    id_ = Register(textures, shown_.get());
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
    if (call.method_name() == "ready") {
      const int64_t probe = Register(textures_, nullptr);
      if (probe < 0) return result->Error("texture");
      FlutterDesktopTextureRegistrarUnregisterExternalTexture(
          textures_, probe, nullptr, nullptr);
      return result->Success();
    }
    // Dart sends a small number in 32 bits.
    const auto* value = call.arguments();
    if (!value || !(std::holds_alternative<int32_t>(*value) ||
                    std::holds_alternative<int64_t>(*value)))
      return result->NotImplemented();
    const int64_t number = value->LongValue();
    if (call.method_name() == "open") {
      if (number <= 0) return result->Error("texture");
      const auto id = OpenFeed(reinterpret_cast<const LaliaFeed*>(number));
      if (id < 0) return result->Error("texture");
      return result->Success(flutter::EncodableValue(id));
    }
    if (call.method_name() != "close") return result->NotImplemented();
    CloseFeed(number);
    result->Success();
  });
}

Pictures::~Pictures() { methods_.SetMethodCallHandler(nullptr); }

int64_t Pictures::OpenFeed(const LaliaFeed* feed) {
  if (!feed) return -1;
  auto made = std::make_unique<Open>(textures_, feed);
  const auto id = made->id();
  if (id >= 0) open_.emplace(id, std::move(made));
  return id;
}

void Pictures::CloseFeed(int64_t id) { open_.erase(id); }
