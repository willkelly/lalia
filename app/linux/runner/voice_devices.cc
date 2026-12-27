#include "voice_devices.h"

#include <algorithm>
#include <cmath>
#include <utility>

#include "../../../backend/voice/apm.h"

namespace {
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
  // Once the window accepts Apply and mute, a crossing list update must not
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
  const auto read = read_;
  lock.unlock();
  if (read) save_choice(read);
  return true;
}

void VoicePanel::recall(VoiceChoice choice, VoiceSettings::Read read) {
  std::lock_guard<std::mutex> lock(mutex_);
  read_ = std::move(read);
  if (!unsaved_output_) choice_.output = std::move(choice.output);
  if (!unsaved_input_) choice_.input = std::move(choice.input);
}

void VoicePanel::save_choice(const VoiceSettings::Read& read) {
  std::lock_guard<std::mutex> one(file_mutex_);
  VoiceChoice choice;
  bool output, input;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    choice = choice_;
    output = unsaved_output_;
    input = unsaved_input_;
  }
  auto saved = read();
  if (!saved) return;
  const auto change = [&](const char* group,
                          const std::optional<VoiceDevice>& device) {
    if (device) {
      saved->set(group, "name", device->name);
      saved->set(group, "label", device->title());
      saved->set(group, "headset", device->headset ? "true" : "false");
      return true;
    }
    for (const char* key : {"name", "label", "headset"})
      if (!saved->remove_all(group, key)) return false;
    return true;
  };
  if ((output && !change("speaker", choice.output)) ||
      (input && !change("microphone", choice.input)) || !saved->save())
    return;
  // Only the window thread chooses, and it is here.
  std::lock_guard<std::mutex> lock(mutex_);
  unsaved_output_ = unsaved_input_ = false;
}

void VoicePanel::write_down(const VoiceSettings::Read& read) {
  std::map<std::string, float> gains;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    gains = gains_;
  }
  if (gains.empty()) return;
  std::lock_guard<std::mutex> one(file_mutex_);
  if (auto saved = read()) {
    for (const auto& [source, gain] : gains) saved->gain(source, gain);
    saved->save();
  }
}

void VoicePanel::choose(VoiceEffects effects) {
  const auto before = chosen();
  effects.attempt = before.attempt;
  if (!before.wants_strong() && effects.wants_strong()) ++effects.attempt;
  effects_ = effects;
  wake();
}

void VoicePanel::retry_strong() {
  auto effects = chosen();
  if (!effects.wants_strong()) return;
  ++effects.attempt;
  effects_ = effects;
  wake();
}

void VoicePanel::await_effects() {
  auto effects = chosen();
  effects.strong = false;
  effects_ = effects;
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
