#ifndef RUNNER_PICTURES_H_
#define RUNNER_PICTURES_H_

#include <flutter/flutter_engine.h>
#include <flutter/method_channel.h>
#include <flutter_texture_registrar.h>

#include <map>
#include <memory>

// The method channel lalia/pictures: `open` takes the address of a LaliaFeed,
// which it owns from then on, and answers with a texture; `close` ends both.
class Pictures {
 public:
  explicit Pictures(flutter::FlutterEngine* engine);
  ~Pictures();

 private:
  class Open;
  const FlutterDesktopTextureRegistrarRef textures_;
  flutter::MethodChannel<> methods_;
  std::map<int64_t, std::unique_ptr<Open>> open_;
};

#endif  // RUNNER_PICTURES_H_
