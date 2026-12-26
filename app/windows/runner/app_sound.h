#pragma once

#include <cstdint>
#include <memory>

namespace flutter {
class BinaryMessenger;
}

// Local to the picker and runner. Pass the actual app owner of a hosted
// window, or (0, 0) if unknown, replaced or closed. No peer sees either.
extern "C" __declspec(dllexport) void lalia_picked_window(uint32_t pid,
                                                          uint64_t created);

class AppSound {
 public:
  explicit AppSound(flutter::BinaryMessenger* messenger);
  ~AppSound();

 private:
  class Channel;
  std::unique_ptr<Channel> channel_;
};
