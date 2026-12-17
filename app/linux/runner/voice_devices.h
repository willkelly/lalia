#pragma once

#include <pulse/pulseaudio.h>

#include <map>
#include <mutex>
#include <string>
#include <utility>

// Valid within one Pulse connection. An index alone cannot distinguish
// a headset jack from speakers on the same card.
struct VoiceDevice {
  std::string name, port, label;
  bool stereo, monitor;
  std::string port_label{};

  bool same_route(const VoiceDevice& other) const {
    return name == other.name && port == other.port && stereo == other.stereo &&
           monitor == other.monitor;
  }
  bool operator==(const VoiceDevice& other) const {
    return same_route(other) && label == other.label &&
           port_label == other.port_label;
  }
};

using VoiceDevices = std::map<uint32_t, VoiceDevice>;

struct VoicePort {
  uint32_t index = PA_INVALID_INDEX;
  VoiceDevice device{};

  bool matches(const VoiceDevices& devices) const {
    if (index == PA_INVALID_INDEX) return true;  // System default.
    auto it = devices.find(index);
    return it != devices.end() && device.same_route(it->second);
  }
  const char* name() const {
    return index == PA_INVALID_INDEX ? nullptr : device.name.c_str();
  }
};

struct VoiceSelection {
  VoicePort output, input;
  bool headphones = false;
};

struct VoiceMenu {
  uint64_t revision = 0, generation = 0;
  VoiceDevices outputs, inputs;
  uint32_t output = PA_INVALID_INDEX, input = PA_INVALID_INDEX;
  bool headphones = false;
  bool read_failed = false, fallback = false;
};

// A single, replaceable list and at most one selection, local to this
// window. No Pulse or Flutter objects cross the thread boundary.
class VoicePanel {
 public:
  VoicePanel();
  ~VoicePanel();
  // GTK thread.
  int changed_fd() const { return changed_; }
  VoiceMenu read();
  bool apply(uint64_t generation, uint64_t revision, uint32_t output,
             uint32_t input, bool headphones);
  // Worker thread. Closing the route cancels any outstanding choice.
  int apply_fd() const { return apply_; }
  void publish(VoiceMenu menu);
  bool take(VoiceSelection& selection);

 private:
  int changed_, apply_;
  std::mutex mutex_;
  VoiceMenu menu_;
  VoiceSelection choice_;
  bool pending_ = false;
};

// Subscribe before reading the first list. A notification during a read
// invalidates that read; never open a gate against a partial list.
class PulseDevices {
 public:
  void start(pa_context* context);
  bool failed() const { return failed_; }
  bool current() const { return context_ && !reading_; }
  bool changed() { return std::exchange(changed_, false); }
  const VoiceDevices& outputs() const { return outputs_; }
  const VoiceDevices& inputs() const { return inputs_; }

 private:
  void refresh();
  void finish(int end);
  pa_context* context_ = nullptr;
  VoiceDevices outputs_, inputs_, sinks_, sources_;
  int reading_ = 0;
  bool dirty_ = false;
  bool changed_ = false;
  bool failed_ = false;
};
