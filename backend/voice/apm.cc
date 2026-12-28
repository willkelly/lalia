#include "apm.h"
#include "echo_factory.h"
#include "noise.h"

#include <api/audio/audio_processing.h>

#include <algorithm>
#include <cmath>
#include <memory>
#include <utility>

using webrtc::AudioProcessing;
using Block = float[LALIA_VOICE_SAMPLES];

namespace {

// One effect that can be switched while sound goes through it.
class Stage {
 public:
  virtual ~Stage() = default;

  virtual bool ready() const = 0;
  // Before the first sound nothing has to glide.
  void start(bool on) {
    wanted_ = heard_ = on;
    fed_ = on ? kLead : 0;
  }
  void turn(bool on) { wanted_ = on; }
  bool wanted() const { return wanted_; }
  bool runs() const { return wanted_ || fed_ > 0; }

  // Replaces the block by the processed one. A switch glides over one block.
  bool process(Block& block) {
    if (!runs()) return true;
    Block output;
    if (!run(block, output)) return false;
    // Its first sound is still on the way, so go on with the old one.
    if (fed_ < kLead) {
      if (!wanted_) return rinse();
      ++fed_;
      return true;
    }
    for (int i = 0; i < LALIA_VOICE_SAMPLES; ++i) {
      const float step = float(i + 1) / LALIA_VOICE_SAMPLES;
      const float wet =
          wanted_ == heard_ ? float(heard_) : (wanted_ ? step : 1 - step);
      block[i] += wet * (output[i] - block[i]);
    }
    heard_ = wanted_;
    return heard_ || rinse();
  }

  // Its filters hold some milliseconds of sound. Silence replaces it, and is
  // too short to teach them anything.
  bool pause() {
    const Block silence{};
    Block rest;
    for (int i = 0; runs() && i < 5; ++i)
      if (!run(silence, rest)) return false;
    return true;
  }

 private:
  // The slowest effect needs so long until its own sound comes out.
  static constexpr int kLead = Denoiser::kDelay / LALIA_VOICE_SAMPLES + 1;

  virtual bool run(const Block& input, Block& output) = 0;

  bool rinse() {
    if (!pause()) return false;
    fed_ = 0;
    return true;
  }

  bool wanted_ = false, heard_ = false;
  int fed_ = 0;
};

// An effect of WebRTC, with a processor of its own. A processor starts all its
// effects anew when one of them is switched, and would forget what it has
// learned. The price is that sound is split into bands and joined again in
// each stage: a few milliseconds and a little colour. Do not merge them back.
class Processor : public Stage {
 public:
  explicit Processor(
      const AudioProcessing::Config& config,
      std::unique_ptr<webrtc::EchoControlFactory> echo = nullptr)
      : processor_(webrtc::AudioProcessingBuilder()
                       .SetConfig(config)
                       .SetEchoControlFactory(std::move(echo))
                       .Create()) {
    webrtc::ProcessingConfig streams;
    for (auto& stream : streams.streams) stream = mono_;
    if (processor_ &&
        processor_->Initialize(streams) != AudioProcessing::kNoError)
      processor_ = nullptr;
  }

  bool ready() const override { return processor_ != nullptr; }

 protected:
  bool run(const Block& input, Block& output) override {
    const float* from = input;
    float* to = output;
    return processor_->ProcessStream(&from, mono_, mono_, &to) ==
           AudioProcessing::kNoError;
  }

  const webrtc::StreamConfig mono_{48000, 1};
  rtc::scoped_refptr<AudioProcessing> processor_;
};

class Echo : public Processor {
 public:
  Echo() : Processor(config(), lalia_echo_factory(gentle())) {}

  bool render(const float* block) {
    return processor_->AnalyzeReverseStream(&block, mono_) ==
           AudioProcessing::kNoError;
  }
  int delay_ms = 0;

 private:
  static AudioProcessing::Config config() {
    AudioProcessing::Config config;
    config.echo_canceller.enabled = true;  // AEC3
    config.echo_canceller.enforce_high_pass_filtering = false;
    return config;
  }
  // While I speak, more echo may stand beside my voice than it would allow by
  // itself, at all pitches. The owner chose this sound; the default cuts
  // holes into my voice while both talk.
  static webrtc::EchoCanceller3Config gentle() {
    using Suppressor = webrtc::EchoCanceller3Config::Suppressor;
    using Thresholds = Suppressor::MaskingThresholds;
    webrtc::EchoCanceller3Config config;
    config.suppressor.nearend_tuning =
        Suppressor::Tuning(Thresholds(2.f, 3.f, .3f), Thresholds(.5f, 1.f, .3f),
                           2.f, .25f);
    return config;
  }
  bool run(const Block& input, Block& output) override {
    return processor_->set_stream_delay_ms(delay_ms) ==
               AudioProcessing::kNoError &&
           Processor::run(input, output);
  }
};

// It runs all the time, because it also says when I speak. The switch only
// chooses whether its sound is taken.
class Noise : public Stage {
 public:
  bool ready() const override { return denoiser_.ready(); }

  explicit Noise(LaliaNoise* strong) : denoiser_(strong) {}
  void hear(const Block& input) {
    sure = denoiser_.run(wanted(), input, quiet_);
  }
  // Its own silence, and not the one of the stage.
  void forget() {
    denoiser_.pause();
    std::fill_n(quiet_, LALIA_VOICE_SAMPLES, 0.f);
    sure = 0;
  }
  float sure = 0;

 private:
  bool run(const Block&, Block& output) override {
    std::copy_n(quiet_, LALIA_VOICE_SAMPLES, output);
    return true;
  }

  Denoiser denoiser_;
  Block quiet_{};
};

// Against rumble below any voice: 24 dB for each octave below 80 Hz. It has no
// switch and no delay. The canceller hears it as a part of the room.
class LowCut {
 public:
  LowCut() {
    const double turn = 2 * std::acos(-1.) * 80 / 48000;
    // Two filters that are flat together (Butterworth).
    const double sharpness[] = {0.541196, 1.306563};
    for (int i = 0; i < 2; ++i) {
      const double alpha = std::sin(turn) / (2 * sharpness[i]);
      Part& part = parts_[i];
      part.b = (1 + std::cos(turn)) / 2 / (1 + alpha);
      part.a1 = -2 * std::cos(turn) / (1 + alpha);
      part.a2 = (1 - alpha) / (1 + alpha);
    }
  }

  void process(Block& block) {
    for (float& sample : block) {
      double value = sample;
      for (Part& part : parts_) {
        const double in = part.b * value;
        value = in + part.one;
        part.one = -2 * in - part.a1 * value + part.two;
        part.two = in - part.a2 * value;
      }
      sample = float(value);
    }
  }

  void forget() {
    for (Part& part : parts_) part.one = part.two = 0;
  }

 private:
  struct Part {
    double b, a1, a2, one = 0, two = 0;
  } parts_[2];
};

// A slow gain, which learns how loud this person is, and behind it a quick
// compressor for the first loud words that it has not learned yet. It leaves
// speech at its usual level alone, so nothing pumps between the words.
class Gain : public Processor {
 public:
  explicit Gain(float begin_db)
      : Processor(config(begin_db)) {}

  // What the slow gain did at the last words, no number before there were any.
  // In a pause it goes down when the room is loud, and that says nothing about
  // the voice.
  float learned_db = NAN;
  bool voice = false;

 private:
  static AudioProcessing::Config config(float begin_db) {
    AudioProcessing::Config config;
    config.gain_controller2.enabled = true;
    config.gain_controller2.adaptive_digital.enabled = true;
    // At 0 dB the first seconds of each call are too quiet. Beside the echo
    // control the worker still begins there, because more gain raises what is
    // left of the echo. That is an experiment and off by default.
    config.gain_controller2.adaptive_digital.initial_gain_db = begin_db;
    // It would hold back where it raises the room, and takes the quietest
    // sound for that. The noise suppression leaves nothing in the pauses, so
    // that would be the voice itself, and a call that begins with a long word
    // would get quieter from there on. At 0 it is out of reach.
    config.gain_controller2.adaptive_digital.max_output_noise_level_dbfs = 0;
    return config;
  }

  bool run(const Block& input, Block& output) override {
    if (!Processor::run(input, output)) return false;
    if (voice) learn(input, output);
    for (float& sample : output) {
      const double now = double(sample) * sample;
      power_ += (now - power_) * (now > power_ ? kDown : kUp);
      // Above the level, 10 dB more come out as 1 dB more.
      const double wanted =
          power_ > kLevel ? std::pow(kLevel / power_, 0.45) : 1.;
      gain_ += std::clamp(wanted - gain_, -1. / 96, 1. / 480);
      sample = ceiling(float(sample * gain_));
    }
    return true;
  }

  // WebRTC does not tell its gain, so compare what goes in and comes out.
  void learn(const Block& input, const Block& output) {
    constexpr int kBlocks = 20;  // 200 ms, far longer than its delay.
    double in = 0, out = 0;
    for (float sample : input) in += double(sample) * sample;
    for (float sample : output) out += double(sample) * sample;
    in_ += (in / LALIA_VOICE_SAMPLES - in_) / kBlocks;
    out_ += (out / LALIA_VOICE_SAMPLES - out_) / kBlocks;
    heard_ += heard_ < kBlocks;
    if (heard_ == kBlocks && in_ > 1e-7)
      learned_db = float(10 * std::log10(out_ / in_));
  }

  // The first moment of a loud word comes before the gain is down.
  static float ceiling(float sample) {
    constexpr float kKnee = 0.8f, kRoom = 0.19f;
    const float over = std::abs(sample) - kKnee;
    if (over <= 0) return sample;
    return std::copysign(kKnee + kRoom * std::tanh(over / kRoom), sample);
  }

  static constexpr double kLevel = 0.0316;  // -15 dB, of the power.
  // How fast it notices more, and less: 10 and 400 ms.
  static constexpr double kDown = 1. / 480, kUp = 1. / 19200;
  double power_ = 0, gain_ = 1, in_ = 0, out_ = 0;
  int heard_ = 0;
};

// Resampling can overshoot full scale even for finite, normalized input.
// Preserve the caller's render buffer and keep invalid data out of APM.
bool normalize(const float* input, float* block) {
  if (!input) return false;
  for (int i = 0; i < LALIA_VOICE_SAMPLES; ++i) {
    if (!std::isfinite(input[i])) return false;
    block[i] = std::clamp(input[i], -1.f, 1.f);
  }
  return true;
}

}  // namespace

constexpr size_t kPlayed = 5;
// The canceller needs a few steps to turn down after silence. Until then a
// short piece of echo comes through, and that is a click.
constexpr int kDeaf = 3;

// The canceller needs the sound as the microphone gave it, and the gain must
// not raise noise, so this order.
struct LaliaApm {
  LaliaApm(LaliaNoise* strong, float gain_db) : noise(strong), gain(gain_db) {}

  LowCut low_cut;
  Echo echo;
  Noise noise;
  Gain gain;
  bool paused = true;
  bool failed = false;
  // Opening history, the oldest at `next`. Its echo is still in the room.
  Block played[kPlayed]{};
  size_t next = 0;
  // Blocks since the microphone opened, up to kDeaf.
  int open = 0;

  // Show it to the canceller beside a silent microphone, the newest block
  // beside the one that has come now.
  bool catch_up() {
    if (!paused || !echo.runs()) return true;
    for (size_t i = 0; i < kPlayed; ++i) {
      if (!echo.render(played[(next + i) % kPlayed])) return false;
      std::fill_n(played[(next + i) % kPlayed], LALIA_VOICE_SAMPLES, 0.f);
      Block silence{};
      if (i + 1 < kPlayed && !echo.process(silence)) return false;
    }
    return true;
  }
};

LaliaApm* lalia_apm_create(bool native_echo, bool native_noise,
                           bool native_gain, float gain_db,
                           LaliaNoise* strong) {
  try {
    auto apm = std::make_unique<LaliaApm>(
        strong, std::isfinite(gain_db) ? std::clamp(gain_db, 0.f, LALIA_VOICE_MOST_GAIN_DB)
                                       : LALIA_VOICE_FIRST_GAIN_DB);
    if (!apm->echo.ready() || !apm->noise.ready() || !apm->gain.ready())
      return nullptr;
    apm->echo.start(!native_echo);
    apm->noise.start(!native_noise);
    apm->gain.start(!native_gain);
    return apm.release();
  } catch (...) {
    return nullptr;
  }
}

void lalia_apm_destroy(LaliaApm* apm) { delete apm; }

void lalia_apm_switch(LaliaApm* apm, bool echo, bool noise, bool gain) {
  apm->echo.turn(echo);
  apm->noise.turn(noise);
  apm->gain.turn(gain);
}

float lalia_apm_sure(const LaliaApm* apm) { return apm->noise.sure; }

float lalia_apm_gain(const LaliaApm* apm) { return apm->gain.learned_db; }

bool lalia_apm_pause(LaliaApm* apm) {
  if (!apm || apm->failed) return false;
  apm->failed = true;
  try {
    const Block silence{};
    for (int i = 0; apm->echo.runs() && i < 5; ++i)
      if (!apm->echo.render(silence)) return false;
    if (!apm->echo.pause() || !apm->gain.pause()) return false;
    apm->noise.forget();
    apm->low_cut.forget();
    for (auto& block : apm->played)
      std::fill_n(block, LALIA_VOICE_SAMPLES, 0.f);
    apm->paused = true;
    apm->open = 0;
    apm->failed = false;
    return true;
  } catch (...) {
    return false;
  }
}

bool lalia_apm_render(LaliaApm* apm, const float* render) {
  if (!apm || apm->failed) return false;
  if (!apm->echo.runs()) return true;
  apm->failed = true;
  if (apm->paused) {
    if (!normalize(render, apm->played[apm->next])) return false;
    apm->next = (apm->next + 1) % kPlayed;
    apm->failed = false;
    return true;
  }
  Block reference;
  try {
    if (!normalize(render, reference) || !apm->echo.render(reference))
      return false;
    apm->failed = false;
    return true;
  } catch (...) {
    return false;
  }
}

bool lalia_apm_capture(LaliaApm* apm, LaliaDelay delay, const float* capture,
                       float* output) {
  if (!apm || apm->failed) return false;
  // Never pass unprocessed input through on a warning, error or exception.
  apm->failed = true;
  Block samples;
  if (!output || !normalize(capture, samples)) return false;
  if (apm->echo.runs()) {
    if (delay.reference_ms < 0 || delay.reference_ms > delay.total_ms ||
        delay.total_ms > 500)
      return false;
    apm->echo.delay_ms = delay.total_ms - delay.reference_ms;
  }
  // It follows on silence.
  for (int i = 0; apm->paused && i < LALIA_VOICE_SAMPLES; ++i)
    samples[i] *= float(i) / LALIA_VOICE_SAMPLES;
  try {
    if (!apm->catch_up()) return false;
    apm->paused = false;
    apm->low_cut.process(samples);
    if (!apm->echo.process(samples)) return false;
    if (apm->open < kDeaf) {
      const bool last = ++apm->open == kDeaf;
      for (int i = 0; apm->echo.runs() && i < LALIA_VOICE_SAMPLES; ++i)
        samples[i] *= last ? float(i) / LALIA_VOICE_SAMPLES : 0;
    }
    apm->noise.hear(samples);
    apm->gain.voice = apm->noise.sure > 0.5f;
    if (!apm->noise.process(samples) || !apm->gain.process(samples) || !normalize(samples, output))
      return false;
    apm->failed = false;
    return true;
  } catch (...) {
    return false;
  }
}
