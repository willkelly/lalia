#pragma once

#include "../../linux/runner/sound.h"
#include "../../linux/runner/voice_delay.h"

#include <CoreAudio/CoreAudio.h>
#include <CoreFoundation/CoreFoundation.h>
#include <dispatch/dispatch.h>

#include <atomic>
#include <cmath>
#include <memory>
#include <optional>
#include <sstream>
#include <utility>
#include <vector>

namespace coreaudio {
namespace inventory {
using Scope = AudioObjectPropertyScope;
using Selector = AudioObjectPropertySelector;
constexpr Scope kGlobal = kAudioObjectPropertyScopeGlobal;

inline Scope direction(bool output) {
  return output ? kAudioObjectPropertyScopeOutput : kAudioObjectPropertyScopeInput;
}

inline AudioObjectPropertyAddress address(Selector selector, Scope scope) {
  return {selector, scope, kAudioObjectPropertyElementMain};
}

template <typename T>
std::optional<T> property(AudioObjectID id, Selector selector,
                          Scope scope = kGlobal) {
  const auto key = address(selector, scope);
  T value{};
  UInt32 bytes = sizeof(value);
  if (AudioObjectGetPropertyData(id, &key, 0, nullptr, &bytes, &value) ||
      bytes != sizeof(value))
    return {};
  return value;
}

inline std::optional<std::vector<AudioObjectID>> objects(
    AudioObjectID id, Selector selector, Scope scope = kGlobal) {
  const auto key = address(selector, scope);
  UInt32 bytes = 0;
  if (AudioObjectGetPropertyDataSize(id, &key, 0, nullptr, &bytes) ||
      bytes % sizeof(AudioObjectID))
    return {};
  std::vector<AudioObjectID> ids(bytes / sizeof(AudioObjectID));
  if (bytes &&
      (AudioObjectGetPropertyData(id, &key, 0, nullptr, &bytes, ids.data()) ||
       bytes != ids.size() * sizeof(AudioObjectID)))
    return {};
  return ids;
}

inline std::string text(AudioObjectID id, Selector selector) {
  auto value = property<CFStringRef>(id, selector).value_or(nullptr);
  if (!value) return {};
  const auto length = CFStringGetLength(value);
  const auto size =
      CFStringGetMaximumSizeForEncoding(length, kCFStringEncodingUTF8);
  if (size <= 0) {
    CFRelease(value);
    return {};
  }
  std::string result(static_cast<size_t>(size), '\0');
  CFIndex used = 0;
  const auto converted = CFStringGetBytes(
      value, CFRangeMake(0, length), kCFStringEncodingUTF8, 0, false,
      reinterpret_cast<UInt8*>(result.data()), size, &used);
  CFRelease(value);
  result.resize(static_cast<size_t>(used));
  if (converted != length || result.find('\0') != std::string::npos) return {};
  return result;
}

// One semaphore credit covers every wake up to the worker taking it.
// The callback only borrows this object; it never copies a shared_ptr.
class Wake {
 public:
  void signal() noexcept {
    if (!pending_.exchange(true)) dispatch_semaphore_signal(semaphore_);
  }

  bool wait(bool sleeps) {
    const auto until = sleeps ? DISPATCH_TIME_FOREVER : DISPATCH_TIME_NOW;
    if (dispatch_semaphore_wait(semaphore_, until)) return !sleeps;
    pending_.exchange(false);
    return true;
  }

 private:
  static_assert(std::atomic<bool>::is_always_lock_free);
  std::atomic<bool> pending_{false};
  dispatch_semaphore_t semaphore_ = dispatch_semaphore_create(0);
};

// Listen across elements: a change can be reported on an individual channel
// or for a whole direction. Ignore volume and clock drift.
inline bool affects_list(Selector selector) {
  constexpr Selector properties[] = {
      kAudioObjectPropertySelectorWildcard,
      kAudioHardwarePropertyDevices,
      kAudioHardwarePropertyDefaultOutputDevice,
      kAudioHardwarePropertyDefaultInputDevice,
      kAudioHardwarePropertyServiceRestarted,
      kAudioObjectPropertyName,
      kAudioDevicePropertyDeviceUID,
      kAudioDevicePropertyDeviceIsAlive,
      kAudioDevicePropertyDeviceIsRunning,
      kAudioDevicePropertyTransportType,
      kAudioDevicePropertyStreams,
      kAudioDevicePropertyStreamConfiguration,
      kAudioDevicePropertyNominalSampleRate,
      kAudioDevicePropertyBufferFrameSize,
      kAudioDevicePropertyUsesVariableBufferFrameSizes,
      kAudioDevicePropertyLatency,
      kAudioDevicePropertySafetyOffset,
      kAudioDevicePropertyJackIsConnected,
      kAudioDevicePropertyDataSource,
      kAudioStreamPropertyTerminalType,
      kAudioStreamPropertyVirtualFormat,
      kAudioStreamPropertyPhysicalFormat,
      kAudioStreamPropertyLatency};
  for (auto property : properties)
    if (property == selector) return true;
  return false;
}

inline bool headset(UInt32 transport, UInt32 terminal) {
  return transport == kAudioDeviceTransportTypeBluetooth ||
         transport == kAudioDeviceTransportTypeBluetoothLE ||
         terminal == kAudioStreamTerminalTypeHeadphones ||
         terminal == kAudioStreamTerminalTypeHeadsetMicrophone;
}

inline void format(std::ostream& port, const AudioStreamBasicDescription& f) {
  port << ':' << std::hexfloat << f.mSampleRate << ':' << f.mFormatID << ':'
       << f.mFormatFlags << ':' << f.mBytesPerPacket << ':' << f.mFramesPerPacket
       << ':' << f.mBytesPerFrame << ':' << f.mChannelsPerFrame << ':'
       << f.mBitsPerChannel;
}

// Each read installs its own listeners before inspecting the objects. A block
// already queued at removal owns only its old flag and the worker's wake.
class Inventory {
 public:
  explicit Inventory(std::shared_ptr<Wake> wake) {
    auto flag = dirty_;
    auto restart = restarted_;
    listener_ = ^(UInt32 count, const AudioObjectPropertyAddress* changes) {
      bool refresh = false;
      for (UInt32 i = 0; i < count; ++i) {
        const auto selector = changes[i].mSelector;
        if (selector == kAudioHardwarePropertyServiceRestarted) *restart = true;
        refresh |= affects_list(selector);
      }
      if (refresh && !flag->exchange(true)) wake->signal();
    };
  }
  Inventory(const Inventory&) = delete;
  Inventory& operator=(const Inventory&) = delete;
  ~Inventory() {
    for (auto id : watched_)
      AudioObjectRemovePropertyListenerBlock(id, &all_, queue_, listener_);
  }
  bool dirty() const { return *dirty_; }
  bool restarted() const { return *restarted_; }

  bool read(VoiceSystem& system) {
    constexpr auto root = kAudioObjectSystemObject;
    if (!watch(root)) return false;
    const auto output =
        property<AudioDeviceID>(root, kAudioHardwarePropertyDefaultOutputDevice);
    const auto input =
        property<AudioDeviceID>(root, kAudioHardwarePropertyDefaultInputDevice);
    const auto devices = objects(root, kAudioHardwarePropertyDevices);
    if (!devices || !output || !input) return false;
    for (auto id : *devices) {
      if (!id || id >= kNotConnected || !watch(id)) return false;
      const auto alive = property<UInt32>(id, kAudioDevicePropertyDeviceIsAlive);
      if (!alive) return false;
      if (!*alive) continue;
      VoiceDevice device{};
      device.name = text(id, kAudioDevicePropertyDeviceUID);
      if (device.name.empty()) return false;
      device.label = text(id, kAudioObjectPropertyName);
      if (device.label.empty()) device.label = device.name;
      if (!describe(id, device, true, system.outputs) ||
          !describe(id, device, false, system.inputs))
        return false;
      if (id == *output && system.outputs.count(id)) system.output = device.name;
      if (id == *input && system.inputs.count(id)) system.input = device.name;
    }
    return true;
  }

 private:
  bool watch(AudioObjectID id) {
    if (AudioObjectAddPropertyListenerBlock(id, &all_, queue_, listener_))
      return false;
    watched_.push_back(id);
    return true;
  }

  bool describe(AudioDeviceID id, VoiceDevice device, bool output,
                VoiceDevices& devices) {
    const auto scope = direction(output);
    const auto streams = objects(id, kAudioDevicePropertyStreams, scope);
    if (!streams) return false;
    if (streams->empty()) return true;

    // Only the UID persists. The port distinguishes two forms of the same
    // device, including a different physical format behind the same client
    // format. Missing optional properties differ from a reported zero.
    std::ostringstream port;
    const auto field = [&](AudioObjectID object, Selector selector,
                           Scope where = kGlobal) {
      port << ':';
      const auto value = property<UInt32>(object, selector, where);
      if (value) port << *value;
      return value.value_or(0);
    };
    const auto rate =
        property<Float64>(id, kAudioDevicePropertyNominalSampleRate);
    if (rate) port << std::hexfloat << *rate;
    const auto transport = field(id, kAudioDevicePropertyTransportType);
    field(id, kAudioDevicePropertyBufferFrameSize);
    field(id, kAudioDevicePropertyUsesVariableBufferFrameSizes);
    field(id, kAudioDevicePropertyLatency, scope);
    field(id, kAudioDevicePropertySafetyOffset, scope);
    field(id, kAudioDevicePropertyJackIsConnected, scope);
    field(id, kAudioDevicePropertyDataSource, scope);
    uint64_t channels = 0;
    for (auto stream : *streams) {
      if (!watch(stream)) return false;
      port << '/' << stream;
      const auto terminal = field(stream, kAudioStreamPropertyTerminalType);
      device.headset |= headset(transport, terminal);
      field(stream, kAudioStreamPropertyLatency);
      const auto layout = property<AudioStreamBasicDescription>(
          stream, kAudioStreamPropertyVirtualFormat);
      if (!layout) return false;
      channels += layout->mChannelsPerFrame;
      format(port, *layout);
      if (auto physical = property<AudioStreamBasicDescription>(
              stream, kAudioStreamPropertyPhysicalFormat))
        format(port, *physical);
    }
    if (!channels) return true;
    device.stereo = channels >= 2;
    device.port = port.str();
    return devices.emplace(id, std::move(device)).second;
  }

  static constexpr AudioObjectPropertyAddress all_{
      kAudioObjectPropertySelectorWildcard, kAudioObjectPropertyScopeWildcard,
      kAudioObjectPropertyElementWildcard};
  dispatch_queue_t queue_ = dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0);
  AudioObjectPropertyListenerBlock listener_;
  std::shared_ptr<std::atomic<bool>> dirty_ =
      std::make_shared<std::atomic<bool>>(false);
  std::shared_ptr<std::atomic<bool>> restarted_ =
      std::make_shared<std::atomic<bool>>(false);
  std::vector<AudioObjectID> watched_;
};

inline std::optional<int64_t> delay_us(Float64 rate, UInt32 block,
                                       UInt32 latency, UInt32 safety,
                                       UInt32 stream) {
  if (!std::isfinite(rate) || rate <= 0 || !block) return {};
  const auto frames = uint64_t{block} + latency + safety + stream;
  const auto us = static_cast<double>(frames) * 1000000 / rate;
  if (us > EchoDelay::kMaxUs) return {};
  return static_cast<int64_t>(us);
}
}  // namespace inventory

// Worker only. These are device frames, before any conversion to 48 kHz.
inline std::optional<int64_t> latency_us(AudioDeviceID id, bool output) {
  using inventory::property;
  const auto scope = inventory::direction(output);
  const auto variable = inventory::address(
      kAudioDevicePropertyUsesVariableBufferFrameSizes, inventory::kGlobal);
  if (AudioObjectHasProperty(id, &variable) &&
      property<UInt32>(id, variable.mSelector).value_or(1))
    return {};
  const auto actual = inventory::address(kAudioDevicePropertyActualSampleRate,
                                         inventory::kGlobal);
  const auto rate = AudioObjectHasProperty(id, &actual)
                        ? property<Float64>(id, actual.mSelector)
                        : property<Float64>(id, kAudioDevicePropertyNominalSampleRate);
  const auto block = property<UInt32>(id, kAudioDevicePropertyBufferFrameSize);
  const auto latency = property<UInt32>(id, kAudioDevicePropertyLatency, scope);
  const auto safety =
      property<UInt32>(id, kAudioDevicePropertySafetyOffset, scope);
  const auto streams = inventory::objects(id, kAudioDevicePropertyStreams, scope);
  if (!rate || !block || !latency || !safety || !streams) return {};
  // Without a channel map, different stream delays give no single answer.
  std::optional<UInt32> delay;
  for (auto stream : *streams) {
    auto value = property<UInt32>(stream, kAudioStreamPropertyLatency);
    if (!value || (delay && delay != value)) return {};
    delay = value;
  }
  if (!delay) return {};
  return inventory::delay_us(*rate, *block, *latency, *safety, *delay);
}

class Events {
 public:
  Events() = default;
  Events(const Events&) = delete;
  Events& operator=(const Events&) = delete;

  bool connect() {
    connected_ = true;
    look_again();
    return true;
  }
  void disconnect() {
    inventory_.reset();
    connected_ = changed_ = false;
    devices_ = {};
    list_ = List::kReading;
  }
  void wake() noexcept { wake_->signal(); }
  bool gone() const { return inventory_ && inventory_->restarted(); }
  bool refreshed() const { return refreshed_; }
  bool wait(bool sleeps) {
    refreshed_ = false;
    if (!wake_->wait(sleeps)) return false;
    if (connected_ && !gone() && (list_ == List::kReading || inventory_->dirty()))
      refresh();
    return true;
  }
  void look_again() {
    if (!connected_) return;
    list_ = List::kReading;
    wake();
  }
  SoundSystem::List list() const { return list_; }
  const VoiceSystem& devices() const { return devices_; }
  bool changed() { return std::exchange(changed_, false); }

 private:
  using List = SoundSystem::List;

  void refresh() {
    // Keep the previous set subscribed until the new one has read every
    // device. A restart invalidates all IDs, even if the list looks equal.
    auto reading = std::make_unique<inventory::Inventory>(wake_);
    VoiceSystem next;
    const bool ok = reading->read(next);
    if (gone()) return;
    inventory_ = std::move(reading);
    if (inventory_->dirty()) {
      list_ = List::kReading;
    } else if (!ok) {
      list_ = List::kFailed;
    } else {
      refreshed_ = true;
      changed_ |= !(next == devices_);
      devices_ = std::move(next);
      list_ = List::kCurrent;
    }
  }

  const std::shared_ptr<inventory::Wake> wake_ =
      std::make_shared<inventory::Wake>();
  std::unique_ptr<inventory::Inventory> inventory_;
  VoiceSystem devices_;
  List list_ = List::kReading;
  bool connected_ = false, changed_ = false, refreshed_ = false;
};

// Permission belongs to one opening. A reply from the system can outlive
// both that press and the worker, and cannot revive either of them.
class Permission {
 public:
  enum class Answer { waiting, granted, refused };
  auto ask(const std::shared_ptr<Events>& events) {
    answer_ = std::make_shared<std::atomic<Answer>>(Answer::waiting);
    return [answer = answer_, wake = std::weak_ptr<Events>(events)](bool granted) {
      answer->store(granted ? Answer::granted : Answer::refused);
      if (auto worker = wake.lock()) worker->wake();
    };
  }
  void cancel() { answer_.reset(); }
  std::optional<Answer> answer() const {
    if (!answer_) return {};
    return answer_->load();
  }

 private:
  std::shared_ptr<std::atomic<Answer>> answer_;
};
}  // namespace coreaudio
