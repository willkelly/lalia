#pragma once

#include <flutter/encodable_value.h>
#include <flutter/method_channel.h>

#include <atomic>
#include <functional>
#include <memory>

#include "voice_devices.h"
#include "voice_runner.h"

#ifdef LALIA_VOICE
#include <windows.h>
class MediaBus;
#endif

// One per window. Only the window thread talks to Flutter. The worker posts
// a notice to that thread when there is a new snapshot to read.
class VoiceChannel {
 public:
#ifdef LALIA_VOICE
  static constexpr UINT kChanged = WM_APP + 1;
  VoiceChannel(flutter::BinaryMessenger* messenger, HWND window,
               std::shared_ptr<MediaBus> bus,
               std::shared_ptr<VoicePanel> panel);
#endif
  using Take = std::function<bool(uint64_t, uint64_t, VoiceLines&)>;
  VoiceChannel(flutter::BinaryMessenger* messenger,
               std::shared_ptr<VoicePanel> panel, std::function<bool()> post,
               Take take, VoiceRunner::Run run);
  ~VoiceChannel();

  void Changed();
  // A failed close can bring the window back.
  void Drain();
  void Show() { draining_ = false; }

 private:
  void Signs();
  void Tell(const char* name, flutter::EncodableList args);

  flutter::MethodChannel<> methods_;
  const std::shared_ptr<VoicePanel> panel_;
  std::atomic<bool> posted_{false};
  bool draining_ = false;
  uint64_t revision_ = 0;
  VoiceEffects effects_;
  VoiceSigns told_;
  VoiceEar ear_;
  VoiceRunner runner_;
};
