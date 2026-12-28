#include "coreaudio_sound.h"

#import <AVFoundation/AVFoundation.h>
#include <CoreAudio/HostTime.h>

#include "coreaudio_events.h"
#include "coreaudio_packets.h"

namespace coreaudio {
namespace {
uint64_t now() {
  return AudioConvertHostTimeToNanos(AudioGetCurrentHostTime()) / 1000;
}

// Each opening owns its callback context. Stop and dispose the unit before
// releasing that context, including after a partially successful opening.
struct Unit {
  explicit Unit(Events& events) : events(events) {}
  ~Unit() {
    if (!audio) return;
    if (started) AudioOutputUnitStop(audio);
    if (initialized) AudioUnitUninitialize(audio);
    AudioComponentInstanceDispose(audio);
  }

  template <class T>
  bool set(AudioUnitPropertyID key, AudioUnitScope scope, unsigned bus,
           const T& value) {
    return AudioUnitSetProperty(audio, key, scope, bus, &value, sizeof(T)) == noErr;
  }

  bool open(AudioDeviceID id, bool output) {
    AudioComponentDescription type{kAudioUnitType_Output, kAudioUnitSubType_HALOutput,
                                   kAudioUnitManufacturer_Apple, 0, 0};
    auto component = AudioComponentFindNext(nullptr, &type);
    if (!component || AudioComponentInstanceNew(component, &audio)) return false;
    // AUHAL bus 0 plays, bus 1 records. Never couple their clocks or change
    // the device's rate, buffer size or the user's system defaults.
    return set(kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, 0,
               UInt32(output)) &&
           set(kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Input, 1,
               UInt32(!output)) &&
           set(kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, id) &&
           set(kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0,
               UInt32(kMaxSlice));
  }

  bool initialize() {
    initialized = AudioUnitInitialize(audio) == noErr;
    return initialized;
  }
  bool start() {
    started = AudioOutputUnitStart(audio) == noErr;
    return started;
  }
  void signal(bool ok) {
    if (!ok) broken = true;
    tick = true;
    events.wake();
  }
  Events& events;
  AudioUnit audio = nullptr;
  bool initialized = false, started = false;
  std::atomic<bool> broken{false}, tick{false};
};

struct Output {
  explicit Output(Events& events) : unit(events) {}
  Playback packets;
  Unit unit;

  static OSStatus play(void* context, AudioUnitRenderActionFlags*,
                       const AudioTimeStamp*, UInt32, UInt32 frames,
                       AudioBufferList* buffers) {
    auto& out = *static_cast<Output*>(context);
    const bool ok = frames <= kMaxSlice && buffers && buffers->mNumberBuffers == 1 &&
                    buffers->mBuffers[0].mData && buffers->mBuffers[0].mNumberChannels == 2 &&
                    buffers->mBuffers[0].mDataByteSize >= frames * 2 * sizeof(float);
    if (ok)
      out.packets.play(static_cast<float*>(buffers->mBuffers[0].mData), frames);
    out.unit.signal(ok);
    return ok ? noErr : kAudio_ParamError;
  }
  bool prepare(AudioDeviceID id) {
    return unit.open(id, true) &&
           unit.set(kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0,
                    format(kRate, 2)) &&
           unit.set(kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input,
                    0, AURenderCallbackStruct{play, this}) &&
           unit.initialize() && unit.start();
  }
};

struct Input {
  explicit Input(Events& events) : unit(events) {}
  Capture packets;
  float scratch[kMaxSlice]{};
  Unit unit;

  static OSStatus record(void* context, AudioUnitRenderActionFlags* flags,
                         const AudioTimeStamp* time, UInt32 bus, UInt32 frames,
                         AudioBufferList*) {
    auto& in = *static_cast<Input*>(context);
    if (!frames) return noErr;
    if (frames > kMaxSlice || !time || !flags) {
      in.unit.signal(false);
      return kAudio_ParamError;
    }
    const uint64_t received = now();
    AudioBufferList buffers{1, {{1, UInt32(frames * sizeof(float)), in.scratch}}};
    OSStatus status = AudioUnitRender(in.unit.audio, flags, time, bus, frames, &buffers);
    if (!status) {
      const uint64_t stamp = time->mFlags & kAudioTimeStampHostTimeValid
                                 ? AudioConvertHostTimeToNanos(time->mHostTime) / 1000
                                 : 0;
      std::optional<double> position;
      if (time->mFlags & kAudioTimeStampSampleTimeValid) position = time->mSampleTime;
      const bool silent = *flags & kAudioUnitRenderAction_OutputIsSilence;
      const auto& data = buffers.mBuffers[0];
      if ((!silent && (!data.mData || data.mDataByteSize < frames * sizeof(float))) ||
          !in.packets.record(silent ? nullptr : static_cast<float*>(data.mData),
                             frames, stamp, received, position))
        status = kAudio_ParamError;
    }
    in.unit.signal(!status);
    return status;
  }
  bool prepare(AudioDeviceID id) {
    if (!unit.open(id, false)) return false;
    AudioStreamBasicDescription device{};
    UInt32 size = sizeof(device);
    return !AudioUnitGetProperty(unit.audio, kAudioUnitProperty_StreamFormat,
                                 kAudioUnitScope_Input, 1, &device, &size) &&
           packets.prepare(device.mSampleRate) &&
           unit.set(kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 1,
                    format(device.mSampleRate, 1)) &&
           unit.set(kAudioOutputUnitProperty_SetInputCallback, kAudioUnitScope_Global,
                    0, AURenderCallbackStruct{record, this}) &&
           unit.initialize();
  }
  bool listen() {
    if (unit.started && AudioOutputUnitStop(unit.audio)) return false;
    unit.started = false;
    return !AudioUnitReset(unit.audio, kAudioUnitScope_Global, 0) &&
           packets.start(now()) && unit.start();
  }
};

template <class Port, class Opening>
class Stream : public Port {
 public:
  using Why = SoundStream::Why;
  explicit Stream(const std::shared_ptr<Events>& events) : events_(events) {}
  void close() override {
    current_.reset();
    opening_ = running_ = false;
    id_ = kNoDevice;
    name_.clear();
    error_.reset();
  }
  bool failed() const override {
    return error_ || (current_ && current_->unit.broken);
  }
  bool ready() const override { return current_ && !opening_ && !failed(); }
  Why why() const override { return error_.value_or(Why::kBroken); }
  bool asleep() const override { return ready() && !current_->unit.tick; }
  uint32_t index() const override { return id_; }
  std::string name() const override { return name_; }
  void runs() override { running_ = true; }
  void complete() {
    // Give follow_devices a chance to compare even a synchronous opening
    // with the current route before the core hears that it is ready.
    opening_ = false;
    if (!running_ || !ready() || !events_->refreshed()) return;
    const auto active = inventory::property<UInt32>(
        id_, kAudioDevicePropertyDeviceIsRunning);
    if (active && !*active) error_ = Why::kBroken;
  }
  bool broke_off() override { return current_ && current_->packets.broke_off(); }

 protected:
  bool select(const char* name, bool output) {
    close();
    const auto& system = events_->devices();
    const auto& devices = output ? system.outputs : system.inputs;
    name_ = name ? name : (output ? system.output : system.input);
    for (const auto& [id, device] : devices) {
      if (device.name == name_) {
        id_ = id;
        latency_ = latency_us(id, output);
        return true;
      }
    }
    error_ = Why::kMissing;
    return false;
  }
  bool prepare() {
    current_ = std::make_unique<Opening>(*events_);
    if (current_->prepare(id_)) {
      opening_ = true;
      events_->wake();
      return true;
    }
    error_ = Why::kBroken;
    current_.reset();
    return false;
  }

  std::shared_ptr<Events> events_;
  std::unique_ptr<Opening> current_;
  AudioDeviceID id_ = kNoDevice;
  std::string name_;
  std::optional<Why> error_;
  std::optional<int64_t> latency_;
  bool opening_ = false, running_ = false;
};

class Speakers final : public Stream<Speaker, Output> {
 public:
  using Stream::Stream;
  bool open(const char* name) override { return select(name, true) && prepare(); }
  std::optional<size_t> room() override {
    if (!ready()) return {};
    return current_->packets.room();
  }
  bool write(const float (&block)[480][2]) override {
    return ready() && current_->packets.write(block);
  }
  bool measure() override {
    if (!ready()) return false;
    current_->unit.tick = false;
    latency_ = latency_us(id_, true);
    return true;
  }
  bool measured() const override { return ready() && current_->unit.tick; }
  std::optional<int64_t> delay_us() const override {
    if (!measured()) return {};
    return current_->packets.delay(latency_);
  }
};

class Mic final : public Stream<Microphone, Input> {
 public:
  using Stream::Stream;
  bool open(const char* name) override {
    if (!select(name, false)) return false;
    @autoreleasepool {
      if (access() == AVAuthorizationStatusNotDetermined) {
        auto reply = permission_.ask(events_);
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio
                               completionHandler:^(BOOL allowed) {
          reply(allowed);
        }];
        return true;
      }
      return allowed() && prepare();
    }
  }
  void close() override {
    permission_.cancel();
    Stream::close();
  }
  void complete() {
    Stream::complete();
    if (auto answer = permission_.answer()) {
      if (*answer == Permission::Answer::waiting ||
          events_->list() != SoundSystem::List::kCurrent) return;
      permission_.cancel();
      if (*answer == Permission::Answer::refused) {
        error_ = Why::kRefused;
        return;
      }
      auto& inputs = events_->devices().inputs;
      const auto found = inputs.find(id_);
      if (found == inputs.end() || found->second.name != name_) {
        error_ = Why::kMissing;
        return;
      }
      if (allowed()) prepare();
    } else if (current_ && !error_) {
      allowed();
    }
  }
  bool refused() const override { return why() == Why::kRefused; }
  bool listen() override { return ready() && current_->listen(); }
  bool flush() override { return ready() && current_->unit.started && listen(); }
  bool measure() override {
    if (!ready()) return false;
    current_->packets.measure();
    latency_ = latency_us(id_, false);
    return true;
  }
  bool measured() const override { return ready() && current_->packets.measured(); }
  std::optional<int64_t> delay_us() const override {
    if (!measured()) return {};
    return current_->packets.delay(now(), latency_);
  }
  std::optional<size_t> waiting() override {
    if (!ready()) return {};
    return current_->packets.waiting();
  }
  std::optional<Piece> piece() override {
    if (!ready()) return {};
    return current_->packets.piece();
  }
  bool next() override {
    if (!ready() || !current_->packets.next()) return false;
    if (current_->packets.pending()) events_->wake();
    return true;
  }

 private:
  static AVAuthorizationStatus access() {
    return [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
  }
  bool allowed() {
    const auto status = access();
    if (status == AVAuthorizationStatusAuthorized) return true;
    error_ = status == AVAuthorizationStatusDenied ||
                     status == AVAuthorizationStatusRestricted
                 ? Why::kRefused : Why::kBroken;
    return false;
  }
  Permission permission_;
};

class System final : public SoundSystem {
 public:
  Clock clock() const override {
    return [] { return static_cast<int64_t>(now()); };
  }
  ~System() override { disconnect(); }
  bool connect() override {
    connected_ = events_->connect();
    return connected_;
  }
  void disconnect() override {
    input_.close();
    output_.close();
    events_->disconnect();
    connected_ = false;
  }
  Link link() const override {
    if (events_->gone()) return Link::kGone;
    return connected_ ? Link::kReady : Link::kNone;
  }
  Speaker& speaker() override { return output_; }
  Microphone& microphone() override { return input_; }
  List list() const override { return events_->list(); }
  const VoiceSystem& devices() const override { return events_->devices(); }
  bool changed() override { return events_->changed(); }
  void look_again() override { events_->look_again(); }
  void wake() override { events_->wake(); }
  bool wait(bool sleeps) override {
    @autoreleasepool {
      if (!events_->wait(sleeps)) return false;
      if (!events_->gone()) {
        output_.complete();
        input_.complete();
      }
      return true;
    }
  }

 private:
  bool connected_ = false;
  std::shared_ptr<Events> events_ = std::make_shared<Events>();
  Speakers output_{events_};
  Mic input_{events_};
};
}  // namespace
}  // namespace coreaudio

std::unique_ptr<SoundSystem> coreaudio_sound() {
  return std::make_unique<coreaudio::System>();
}
