#ifndef RUNNER_PICTURES_H_
#define RUNNER_PICTURES_H_

#include <flutter/flutter_engine.h>
#include <flutter/method_channel.h>
#include <flutter_texture_registrar.h>

#include <map>
#include <memory>

struct LaliaFeed;

// The method channel lalia/pictures: `open` takes the address of a LaliaFeed,
// which it owns from then on, and answers with a texture; `close` ends both.
class Pictures {
 public:
  explicit Pictures(flutter::FlutterEngine* engine);
  ~Pictures();

  // The player hands over its feed directly. Both callers transfer ownership
  // even when registration fails and the returned texture id is negative.
  int64_t OpenFeed(const LaliaFeed* feed);
  void CloseFeed(int64_t id);

 private:
  class Open;
  const FlutterDesktopTextureRegistrarRef textures_;
  flutter::MethodChannel<> methods_;
  std::map<int64_t, std::unique_ptr<Open>> open_;
};

#endif  // RUNNER_PICTURES_H_
