#include "voice_devices.h"

#include <glib.h>
#include <glib/gstdio.h>

#include <algorithm>
#include <cerrno>
#include <cmath>
#include <utility>

#include "../../../backend/voice/apm.h"

namespace {
constexpr char kGains[] = "gain", kSpeaker[] = "speaker",
               kMicrophone[] = "microphone";

std::optional<VoiceDevice> saved_device(GKeyFile* saved, const char* group) {
  const auto text = [&](const char* key) {
    g_autofree char* value = g_key_file_get_string(saved, group, key, nullptr);
    return std::string(value ? value : "");
  };
  const auto name = text("name"), label = text("label");
  if (name.empty()) return std::nullopt;
  VoiceDevice device{name, "", label.empty() ? name : label, false, false};
  device.headset = g_key_file_get_boolean(saved, group, "headset", nullptr);
  return device;
}

void save_device(GKeyFile* saved, const char* group,
                 const std::optional<VoiceDevice>& device) {
  g_key_file_remove_group(saved, group, nullptr);
  if (!device) return;
  g_key_file_set_string(saved, group, "name", device->name.c_str());
  g_key_file_set_string(saved, group, "label", device->title().c_str());
  g_key_file_set_boolean(saved, group, "headset", device->headset);
}

// Another window may have saved something else meanwhile, and that stays.
template <class Change>
bool change_file(const std::string& file, Change change) {
  g_autoptr(GKeyFile) saved = g_key_file_new();
  g_key_file_load_from_file(saved, file.c_str(), G_KEY_FILE_KEEP_COMMENTS,
                            nullptr);
  change(saved);
  g_autofree char* folder = g_path_get_dirname(file.c_str());
  g_autoptr(GError) error = nullptr;
  if (g_mkdir_with_parents(folder, 0700) == 0 &&
      g_key_file_save_to_file(saved, file.c_str(), &error))
    return true;
  g_warning("voice: the devices and gains were not saved: %s",
            error ? error->message : g_strerror(errno));
  return false;
}

VoicePort find(const VoiceDevices& all, const std::string& name) {
  for (const auto& [index, device] : all)
    if (!device.monitor && device.name == name) return {index, device};
  return {};
}
}  // namespace

VoiceRoute voice_route(const VoiceChoice& wanted, const VoiceSystem& system,
                       const std::optional<VoicePort>& refused,
                       const VoiceRoute& now) {
  constexpr auto none = kNoDevice;
  VoiceRoute next;
  if (wanted.output) {
    const auto chosen = find(system.outputs, wanted.output->name);
    next.other_output = chosen.index == none || (refused && chosen == *refused);
    if (!next.other_output) next.output = chosen;
  }
  if (next.output.index == none) next.default_output = system.output;
  if (!wanted.input) {
    next.default_input = system.input;
    return next;
  }
  next.input = find(system.inputs, wanted.input->name);
  if (next.input.index != none) return next;
  if (wanted.input->headset) {
    if (now.other_input)
      next.input = find(system.inputs, now.input.device.name);
    if (next.input.index == none)
      next.input = find(system.inputs, system.input);
    // It may know none, and never say more. Then it is the first one.
    if (system.input.empty())
      for (const auto& [index, device] : system.inputs) {
        if (next.input.index != none) break;
        if (!device.monitor && !device.headset) next.input = {index, device};
      }
    if (next.input.device.headset) next.input = {};
  }
  next.other_input = next.input.index != none;
  next.missing = !next.other_input;
  return next;
}

void VoicePanel::tells(std::function<void()> changed) {
  changed_.set(std::move(changed));
}

void VoicePanel::wakes(std::function<void()> worker) {
  wake_.set(std::move(worker));
}

void VoicePanel::publish(VoiceMenu menu) {
  std::lock_guard<std::mutex> lock(mutex_);
  // Once GTK accepts Apply and mute, a crossing list update must not
  // swallow the mute. The worker looks for both devices before opening.
  if (pending_ && !menu.outputs.empty()) return;
  if (!menu.generation && !menu_.generation) return;
  menu.revision = menu_.revision + 1;
  menu_ = std::move(menu);
  changed_();
}

VoiceMenu VoicePanel::read() {
  std::lock_guard<std::mutex> lock(mutex_);
  return menu_;
}

bool VoicePanel::apply(uint64_t generation, uint64_t revision, uint32_t output,
                       uint32_t input) {
  std::unique_lock<std::mutex> lock(mutex_);
  if (pending_ || !generation || generation != menu_.generation ||
      revision != menu_.revision ||
      (menu_.input == input && menu_.output == output))
    return false;
  const auto sink = menu_.outputs.find(output);
  const auto source = menu_.inputs.find(input);
  if ((output != kNoDevice && output != menu_.output &&
       sink == menu_.outputs.end()) ||
      (input != kNoDevice && input != menu_.input &&
       (source == menu_.inputs.end() || source->second.monitor)))
    return false;
  // What shows as before was not chosen now.
  if (output != menu_.output) {
    choice_.output.reset();
    if (sink != menu_.outputs.end()) choice_.output = sink->second;
    unsaved_output_ = true;
  }
  if (input != menu_.input) {
    choice_.input.reset();
    if (source != menu_.inputs.end()) choice_.input = source->second;
    unsaved_input_ = true;
  }
  pending_ = true;
  wake_();
  lock.unlock();
  save_choice();
  return true;
}

void VoicePanel::save_choice() {
  std::lock_guard<std::mutex> one(file_mutex_);
  VoiceChoice choice;
  std::string file;
  bool output, input;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    choice = choice_;
    file = file_;
    output = unsaved_output_;
    input = unsaved_input_;
  }
  if (file.empty() || !change_file(file, [&](GKeyFile* saved) {
        if (output) save_device(saved, kSpeaker, choice.output);
        if (input) save_device(saved, kMicrophone, choice.input);
      }))
    return;
  // Only the thread of the window chooses, and it is here.
  std::lock_guard<std::mutex> lock(mutex_);
  unsaved_output_ = unsaved_input_ = false;
}

void VoicePanel::recall(const std::string& file) {
  g_autoptr(GKeyFile) saved = g_key_file_new();
  g_key_file_load_from_file(saved, file.c_str(), G_KEY_FILE_NONE, nullptr);
  std::lock_guard<std::mutex> lock(mutex_);
  file_ = file;
  if (!unsaved_output_) choice_.output = saved_device(saved, kSpeaker);
  if (!unsaved_input_) choice_.input = saved_device(saved, kMicrophone);
}

void VoicePanel::choose(VoiceEffects effects) {
  effects_ = effects;
  wake();
}

void VoicePanel::wake() { wake_(); }

void VoicePanel::show(VoiceEffects effects) {
  std::lock_guard<std::mutex> lock(mutex_);
  if (menu_.effects == effects) return;
  menu_.effects = effects;
  if (menu_.generation) changed_();
}

VoiceSigns VoicePanel::signs() {
  std::lock_guard<std::mutex> lock(mutex_);
  return signs_;
}

void VoicePanel::sign(VoiceSigns signs) {
  std::lock_guard<std::mutex> lock(mutex_);
  signs_ = std::move(signs);
  changed_();
}

std::optional<float> VoicePanel::gain(const std::string& source) {
  std::lock_guard<std::mutex> lock(mutex_);
  const auto it = gains_.find(source);
  if (it == gains_.end()) return std::nullopt;
  return it->second;
}

void VoicePanel::learned(const std::string& source, float gain_db) {
  std::lock_guard<std::mutex> lock(mutex_);
  // Without a word nothing was learned.
  if (std::isfinite(gain_db))
    gains_[source] = std::clamp(gain_db, 0.f, LALIA_VOICE_MOST_GAIN_DB);
}

void VoicePanel::remember(const std::string& file) {
  g_autoptr(GKeyFile) saved = g_key_file_new();
  if (!g_key_file_load_from_file(saved, file.c_str(), G_KEY_FILE_NONE, nullptr))
    return;
  g_auto(GStrv) keys = g_key_file_get_keys(saved, kGains, nullptr, nullptr);
  for (char** key = keys; key && *key; ++key) {
    g_autoptr(GError) error = nullptr;
    const auto gain = g_key_file_get_double(saved, kGains, *key, &error);
    g_autofree char* source = g_uri_unescape_string(*key, nullptr);
    if (!error && source && gain >= 0 && gain <= LALIA_VOICE_MOST_GAIN_DB)
      learned(source, static_cast<float>(gain));
  }
}

void VoicePanel::write_down(const std::string& file) {
  std::map<std::string, float> gains;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    gains = gains_;
  }
  if (gains.empty()) return;
  std::lock_guard<std::mutex> one(file_mutex_);
  change_file(file, [&](GKeyFile* saved) {
    for (const auto& [source, gain] : gains) {
      g_autofree char* key =
          g_uri_escape_string(source.c_str(), nullptr, FALSE);
      if (*key) g_key_file_set_double(saved, kGains, key, gain);
    }
  });
}

bool VoicePanel::take(VoiceChoice& wanted) {
  std::lock_guard<std::mutex> lock(mutex_);
  wanted = choice_;
  if (!std::exchange(pending_, false)) return false;
  const auto revision = menu_.revision;
  menu_ = {};
  menu_.revision = revision + 1;
  changed_();
  return true;
}
