#include "apm.h"

#include <api/audio/audio_processing.h>

#include <algorithm>
#include <cmath>

using webrtc::AudioProcessing;

struct LaliaApm {
  rtc::scoped_refptr<AudioProcessing> processor;
  const webrtc::StreamConfig mono{48000, 1};
  const bool software_echo;
  bool failed = false;
};

LaliaApm* lalia_apm_create(bool native_echo, bool native_noise,
                           bool native_gain) {
  try {
    AudioProcessing::Config config;
    config.high_pass_filter.enabled = true;
    config.echo_canceller.enabled = !native_echo;
    config.echo_canceller.mobile_mode = false;  // AEC3
    config.noise_suppression.enabled = !native_noise;
    config.noise_suppression.level =
        AudioProcessing::Config::NoiseSuppression::kModerate;
    config.gain_controller1.enabled = false;
    config.gain_controller2.enabled = !native_gain;
    config.gain_controller2.adaptive_digital.enabled = !native_gain;
    // Start at unity until the speech estimator has evidence for gain.
    // The default +15 dB also amplifies residual echo on a quiet mic.
    config.gain_controller2.adaptive_digital.initial_gain_db = 0.f;
    config.gain_controller2.input_volume_controller.enabled = false;
    auto processor =
        webrtc::AudioProcessingBuilder().SetConfig(config).Create();
    webrtc::ProcessingConfig streams;
    for (auto& stream : streams.streams) {
      stream = webrtc::StreamConfig(48000, 1);
    }
    if (!processor ||
        processor->Initialize(streams) != AudioProcessing::kNoError) {
      return nullptr;
    }
    return new LaliaApm{processor, streams.input_stream(), !native_echo};
  } catch (...) {
    return nullptr;
  }
}

void lalia_apm_destroy(LaliaApm* apm) { delete apm; }

// Resampling can overshoot full scale even for finite, normalized input.
// Preserve the caller's render buffer and keep invalid data out of APM.
static bool normalize(const float* input, float* block) {
  if (!input) return false;
  for (int i = 0; i < LALIA_VOICE_SAMPLES; ++i) {
    if (!std::isfinite(input[i])) return false;
    block[i] = std::clamp(input[i], -1.f, 1.f);
  }
  return true;
}

bool lalia_apm_render(LaliaApm* apm, const float* render) {
  if (!apm || apm->failed) return false;
  if (!apm->software_echo) return true;
  apm->failed = true;
  float reference[LALIA_VOICE_SAMPLES];
  const float* reverse = reference;
  try {
    if (!normalize(render, reference) ||
        apm->processor->AnalyzeReverseStream(&reverse, apm->mono) !=
            AudioProcessing::kNoError)
      return false;
    apm->failed = false;
    return true;
  } catch (...) {
    return false;
  }
}

bool lalia_apm_capture(LaliaApm* apm, int delay_ms, const float* capture,
                       float* output) {
  if (!apm || apm->failed) return false;
  // Never pass unprocessed input through on a warning, error or exception.
  apm->failed = true;
  float samples[LALIA_VOICE_SAMPLES];
  if (!output || !normalize(capture, samples)) return false;
  const float* input = samples;
  try {
    auto& processor = *apm->processor;
    const auto& mono = apm->mono;
    if (apm->software_echo) {
      if (delay_ms < 0 || delay_ms > 500 ||
          processor.set_stream_delay_ms(delay_ms) !=
              AudioProcessing::kNoError) {
        return false;
      }
    }
    if (processor.ProcessStream(&input, mono, mono, &output) !=
            AudioProcessing::kNoError ||
        !normalize(output, output)) {
      return false;
    }
    apm->failed = false;
    return true;
  } catch (...) {
    return false;
  }
}
