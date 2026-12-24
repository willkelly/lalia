#include "echo_factory.h"

#include <optional>

#include "modules/audio_processing/aec3/echo_canceller3.h"
#include "rtc_base/system/rtc_export.h"

namespace {

class Factory : public webrtc::EchoControlFactory {
 public:
  explicit Factory(const webrtc::EchoCanceller3Config& config)
      : config_(config) {}

  std::unique_ptr<webrtc::EchoControl> Create(int rate, int render_channels,
                                              int capture_channels) override {
    return std::make_unique<webrtc::EchoCanceller3>(
        config_, std::nullopt, rate, render_channels, capture_channels);
  }

 private:
  const webrtc::EchoCanceller3Config config_;
};

}  // namespace

RTC_EXPORT std::unique_ptr<webrtc::EchoControlFactory> lalia_echo_factory(
    const webrtc::EchoCanceller3Config& config) {
  return std::make_unique<Factory>(config);
}
