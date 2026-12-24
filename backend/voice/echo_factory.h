#ifndef LALIA_VOICE_ECHO_FACTORY_H
#define LALIA_VOICE_ECHO_FACTORY_H

#include <api/audio/echo_canceller3_config.h>
#include <api/audio/echo_control.h>
#include <rtc_base/system/rtc_export.h>

#include <memory>

// The library takes settings for its echo canceller only from a factory, and
// 2.1 is released without the one that it once had. This one is built into the
// library by tool/echo-factory.sh, because it needs a header from inside.
RTC_EXPORT std::unique_ptr<webrtc::EchoControlFactory> lalia_echo_factory(
    const webrtc::EchoCanceller3Config& config);

#endif
