// The echo canceller of WebRTC, with settings from our factory: what the
// loudspeaker plays goes, and what a person beside it says stays.
#include <api/audio/audio_processing.h>
#include <echo_factory.h>

#include "sound.h"

int main() {
  webrtc::AudioProcessing::Config config;
  config.echo_canceller.enabled = true;
  auto processor =
      webrtc::AudioProcessingBuilder()
          .SetConfig(config)
          .SetEchoControlFactory(
              lalia_echo_factory(webrtc::EchoCanceller3Config()))
          .Create();
  check(processor != nullptr, "no processor");

  // The other person speaks for 8 s, then this one for 4 s.
  Sound played = voice(170, 0.2, 12), said = voice(110, 0.1, 12);
  for (size_t i = 0; i < played.size(); ++i)
    (i < 8 * kSecond ? said : played)[i] = 0;
  const Sound room = hiss(0.0003, 12);
  Sound heard(played.size()), out(played.size());
  constexpr int kDelay = 40 * 48;
  for (size_t i = 0; i < heard.size(); ++i)
    heard[i] = said[i] + room[i] + (i < kDelay ? 0 : 0.4f * played[i - kDelay]);

  const webrtc::StreamConfig mono(kSecond, 1);
  for (size_t at = 0; at < heard.size(); at += kBlock) {
    const float* speaker = &played[at];
    const float* microphone = &heard[at];
    float* result = &out[at];
    check(processor->AnalyzeReverseStream(&speaker, mono) == 0 &&
              processor->set_stream_delay_ms(40) == 0 &&
              processor->ProcessStream(&microphone, mono, mono, &result) == 0,
          "a block is refused");
  }
  const double echo = loudness(out, 5, 8) - loudness(heard, 5, 8);
  const double voice = loudness(out, 9, 12) - loudness(heard, 9, 12);
  std::printf("WebRTC: echo %.1f dB, voice %.1f dB\n", echo, voice);
  check(echo < -20, "the echo stays");
  check(voice > -3 && voice < 3, "the voice does not stay as it is");
}
