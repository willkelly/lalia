#pragma once

#include <atomic>
#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <utility>
#include <vector>

// Valid within one connection to the sound system. An index alone cannot
// distinguish a headset jack from speakers on the same card.
struct VoiceDevice {
  std::string name, port, label;
  bool stereo, monitor;
  std::string port_label{};
  // Opening its microphone can make its sound poor, and it can run empty.
  bool headset = false;

  std::string title() const {
    return port_label.empty() ? label : label + " · " + port_label;
  }
  bool same_route(const VoiceDevice& other) const {
    return name == other.name && port == other.port && stereo == other.stereo &&
           monitor == other.monitor;
  }
  bool operator==(const VoiceDevice& other) const {
    return same_route(other) && label == other.label &&
           port_label == other.port_label;
  }
};

// No device: the system's default, or none yet.
constexpr uint32_t kNoDevice = UINT32_MAX;

using VoiceDevices = std::map<uint32_t, VoiceDevice>;

struct VoicePort {
  uint32_t index = kNoDevice;
  VoiceDevice device{};

  bool operator==(const VoicePort& other) const {
    return index == other.index && device.same_route(other.device);
  }
  // Null for the system default.
  const char* name() const {
    return index == kNoDevice ? nullptr : device.name.c_str();
  }
};

// What the person wants, none for the system default. They are two choices,
// and only the person changes them. A device is the same one as long as its
// name is, whatever its number, port or form.
struct VoiceChoice {
  std::optional<VoiceDevice> output, input;
};

// What the system has.
struct VoiceSystem {
  VoiceDevices outputs, inputs;
  // The names of its defaults, empty while it says none.
  std::string output, input;

  bool operator==(const VoiceSystem& other) const {
    return outputs == other.outputs && inputs == other.inputs &&
           output == other.output && input == other.input;
  }
};

// What is to be open for a choice now.
struct VoiceRoute {
  VoicePort output, input;
  // The system's default at that time, if nothing else was asked for.
  std::string default_output{}, default_input{};
  // Another one is in use than the chosen one.
  bool other_output = false, other_input = false;
  // The chosen microphone is not there, and none takes its place.
  bool missing = false;
};

// [refused] is what the system would not open as the chosen speaker. [now] is
// in use: a microphone in place of the chosen one is not changed again.
VoiceRoute voice_route(const VoiceChoice& wanted, const VoiceSystem& system,
                       const std::optional<VoicePort>& refused,
                       const VoiceRoute& now);

// The switches of the person. None changes another, and a change of device
// changes none. The echo control is experimental, so it is off until chosen.
// Clang 14 takes the alignment for an atomic access from here.
struct alignas(8) VoiceEffects {
  bool echo = false, noise = true, level = true, positional = true;
  bool strong = true;
  // An explicit retry, or another choice and back, between worker turns.
  // This number is local to the panel and is never shown or saved.
  uint16_t attempt = 0;

  bool wants_strong() const { return noise && strong; }

  bool operator==(const VoiceEffects& other) const {
    return echo == other.echo && noise == other.noise && level == other.level &&
           positional == other.positional && strong == other.strong;
  }
};

// What the ear of the worker is told, on a scale from 0 to 100.
struct alignas(8) VoiceEar {
  int sure = 80;
  // The person looks at the level now.
  bool levels = false;
};

// Signs of this moment, only to look at.
struct VoiceSigns {
  // Of the join.
  uint64_t generation = 0;
  // The opening of the microphone, and whether my voice goes out.
  uint64_t request = 0;
  bool sending = false;
  // Of the strong noise suppression, as in strong.h, or 4 when idle.
  int noise = 0;
  // The microphone that really records, or did last in this join.
  std::string microphone{};
  // Whose voice comes, as 32 bytes each.
  std::vector<std::string> speaking{};
  // How sure the ear is, and how sure it must be. -1 while nobody looks.
  int level = -1, sure = -1;
};

struct VoiceMenu {
  uint64_t revision = 0, generation = 0;
  VoiceDevices outputs, inputs;
  // What is chosen: a device, kNoDevice for the system default, or
  // kNotConnected.
  uint32_t output = kNoDevice, input = kNoDevice;
  // The speaker in use.
  uint32_t plays = kNoDevice;
  // What the worker does, not what was asked for.
  VoiceEffects effects{};
  bool read_failed = false, fallback = false;
  // The names of the chosen devices that are not connected.
  std::string gone_output{}, gone_input{};
  // No microphone takes the place of the chosen one.
  bool missing = false;
};

constexpr uint32_t kNotConnected = kNoDevice - 1;

// An editable copy from a fresh read. The file adapter keeps unknown fields,
// translations and comments. An I/O error gives no copy and no write.
struct VoiceSettings {
  using Read = std::function<std::unique_ptr<VoiceSettings>()>;
  virtual ~VoiceSettings() = default;
  virtual void set(const char* group, const char* key,
                   const std::string& value) = 0;
  virtual bool remove_all(const char* group, const char* key) = 0;
  virtual void gain(const std::string& source, float db) = 0;
  virtual bool save() = 0;
};

// A single, replaceable list and the choice of the person, local to this
// window. No sound system or Flutter objects cross the thread boundary.
class VoicePanel {
 public:
  // Window thread. Who is told, from any thread, that read() or signs() may say
  // something else. That may neither wait nor use the panel.
  void tells(std::function<void()> changed);
  VoiceMenu read();
  bool apply(uint64_t generation, uint64_t revision, uint32_t output,
             uint32_t input);
  // They belong to no device and no join, so they take effect at once.
  void choose(VoiceEffects effects);
  void retry_strong();
  // The new join's choices arrive from Dart after it takes the lines.
  void await_effects();
  // Any thread. The worker looks again at all that it waits for.
  void wake();
  // Worker thread. Who is woken from now on, or nobody. The same holds for it.
  void wakes(std::function<void()> worker);
  void publish(VoiceMenu menu);
  // Always gives the whole choice, which stays, whatever becomes of the route,
  // and whether it is a new one.
  bool take(VoiceChoice& wanted);
  VoiceEffects chosen() const { return effects_; }
  // The same list of devices with other effects keeps its revision.
  void show(VoiceEffects effects);
  // Window thread.
  void listen(VoiceEar ear) { ear_ = ear; }
  VoiceSigns signs();
  // Worker thread.
  VoiceEar ear() const { return ear_; }
  void sign(VoiceSigns signs);
  // How much louder my voice had to be made at a source the last time. It
  // outlives the join, so the next one does not begin too quiet.
  std::optional<float> gain(const std::string& source);
  void learned(const std::string& source, float gain_db);
  // Between two starts of the app, on this device only. What cannot be read or
  // is no such gain counts as never learned.
  void remember(const std::string& file);
  void write_down(const std::string& file);
  // Before a join: what was chosen last on this computer, in any window. From
  // then on each choice is saved there at once.
  void recall(const std::string& file);
  void recall(VoiceChoice choice, VoiceSettings::Read read);
  void write_down(const VoiceSettings::Read& read);

 private:
  void save_choice(const VoiceSettings::Read& read);
  // Its lock is never held while something else is taken.
  struct Caller {
    std::mutex mutex;
    std::function<void()> call;
    void set(std::function<void()> next) {
      std::lock_guard<std::mutex> lock(mutex);
      call = std::move(next);
    }
    void operator()() {
      std::lock_guard<std::mutex> lock(mutex);
      if (call) call();
    }
  };
  Caller changed_, wake_;
  // One change of the file at a time, never while mutex_ is held.
  // The windows of this program have one file.
  static inline std::mutex file_mutex_;
  std::mutex mutex_;
  VoiceSettings::Read read_;
  // This window knows more than the file.
  bool unsaved_output_ = false, unsaved_input_ = false;
  VoiceMenu menu_;
  VoiceChoice choice_;
  bool pending_ = false;
  std::atomic<VoiceEffects> effects_{VoiceEffects{}};
  std::atomic<VoiceEar> ear_{VoiceEar{}};
  VoiceSigns signs_;
  std::map<std::string, float> gains_;
};
