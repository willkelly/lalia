#include "voice_devices.h"

#include <glib.h>
#include <glib/gstdio.h>
#include <sys/eventfd.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <cmath>
#include <cstring>
#include <utility>

#include "../../../backend/voice/apm.h"

#ifdef LALIA_VOICE_CHECK
bool fail_device_list();
#endif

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

void signal_fd(int fd) {
  while (eventfd_write(fd, 1) < 0 && errno == EINTR) {
  }
}

void drain(int fd) {
  eventfd_t value;
  while (eventfd_read(fd, &value) < 0 && errno == EINTR) {
  }
}

bool headset(const pa_proplist* about) {
  const auto is = [about](const char* key, const char* value) {
    const auto* said = pa_proplist_gets(about, key);
    return said && std::strcmp(said, value) == 0;
  };
  return is(PA_PROP_DEVICE_BUS, "bluetooth") ||
         is(PA_PROP_DEVICE_FORM_FACTOR, "headset") ||
         is(PA_PROP_DEVICE_FORM_FACTOR, "headphone") ||
         is(PA_PROP_DEVICE_FORM_FACTOR, "hands-free");
}

template <class Info>
VoiceDevice device(const Info& info, bool monitor) {
  const auto* port = info.active_port;
  const auto* map = &info.channel_map;
  return {info.name,
          port ? port->name : "",
          info.description && *info.description ? info.description : info.name,
          pa_channel_map_has_position(map, PA_CHANNEL_POSITION_FRONT_LEFT) &&
              pa_channel_map_has_position(map, PA_CHANNEL_POSITION_FRONT_RIGHT),
          monitor,
          port && port->description ? port->description : "",
          headset(info.proplist)};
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
  constexpr auto none = PA_INVALID_INDEX;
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

VoicePanel::VoicePanel()
    : changed_(eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)),
      apply_(eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)) {}

VoicePanel::~VoicePanel() {
  if (changed_ >= 0) close(changed_);
  if (apply_ >= 0) close(apply_);
}

void VoicePanel::publish(VoiceMenu menu) {
  std::lock_guard<std::mutex> lock(mutex_);
  // Once GTK accepts Apply and mute, a crossing list update must not
  // swallow the mute. The worker looks for both devices before opening.
  if (pending_ && !menu.outputs.empty()) return;
  if (!menu.generation && !menu_.generation) return;
  menu.revision = menu_.revision + 1;
  menu_ = std::move(menu);
  signal_fd(changed_);
}

VoiceMenu VoicePanel::read() {
  std::lock_guard<std::mutex> lock(mutex_);
  drain(changed_);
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
  if ((output != PA_INVALID_INDEX && output != menu_.output &&
       sink == menu_.outputs.end()) ||
      (input != PA_INVALID_INDEX && input != menu_.input &&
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
  signal_fd(apply_);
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
  signal_fd(apply_);
}

void VoicePanel::show(VoiceEffects effects) {
  std::lock_guard<std::mutex> lock(mutex_);
  if (menu_.effects == effects) return;
  menu_.effects = effects;
  if (menu_.generation) signal_fd(changed_);
}

VoiceSigns VoicePanel::signs() {
  std::lock_guard<std::mutex> lock(mutex_);
  return signs_;
}

void VoicePanel::sign(VoiceSigns signs) {
  std::lock_guard<std::mutex> lock(mutex_);
  signs_ = std::move(signs);
  signal_fd(changed_);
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
  drain(apply_);
  wanted = choice_;
  if (!std::exchange(pending_, false)) return false;
  const auto revision = menu_.revision;
  menu_ = {};
  menu_.revision = revision + 1;
  signal_fd(changed_);
  return true;
}

void PulseDevices::start(pa_context* context) {
  context_ = context;
  pa_context_set_subscribe_callback(
      context,
      [](pa_context*, pa_subscription_event_type_t, uint32_t, void* data) {
        static_cast<PulseDevices*>(data)->refresh();
      },
      this);
  const auto mask = static_cast<pa_subscription_mask_t>(
      PA_SUBSCRIPTION_MASK_SINK | PA_SUBSCRIPTION_MASK_SOURCE |
      PA_SUBSCRIPTION_MASK_SERVER);
  auto* op = pa_context_subscribe(
      context, mask,
      [](pa_context*, int success, void* data) {
        if (!success) static_cast<PulseDevices*>(data)->failed_ = true;
      },
      this);
  if (!op) {
    failed_ = true;
    return;
  }
  pa_operation_unref(op);
  // Pulse orders the subscribe and all three questions on the same link.
  refresh();
}

void PulseDevices::refresh() {
  if (reading_) {
    dirty_ = true;
    return;
  }
  reading_ = 3;
  auto* server = pa_context_get_server_info(
      context_,
      [](pa_context*, const pa_server_info* info, void* data) {
        auto& self = *static_cast<PulseDevices*>(data);
        if (!info) return self.finish(-1);
        // PipeWire says "@DEFAULT_SOURCE@" while it knows none.
        const auto name = [](const char* it) {
          return it && *it != '@' ? it : "";
        };
        self.next_.output = name(info->default_sink_name);
        self.next_.input = name(info->default_source_name);
        self.finish(1);
      },
      this);
  auto* sinks = pa_context_get_sink_info_list(
      context_,
      [](pa_context*, const pa_sink_info* info, int end, void* data) {
        auto& self = *static_cast<PulseDevices*>(data);
        if (end) return self.finish(end);
        self.next_.outputs.emplace(info->index, device(*info, false));
      },
      this);
  auto* sources = pa_context_get_source_info_list(
      context_,
      [](pa_context*, const pa_source_info* info, int end, void* data) {
        auto& self = *static_cast<PulseDevices*>(data);
        if (end) return self.finish(end);
        self.next_.inputs.emplace(
            info->index,
            device(*info, info->monitor_of_sink != PA_INVALID_INDEX));
      },
      this);
  if (!server || !sinks || !sources) failed_ = true;
  if (server) pa_operation_unref(server);
  if (sinks) pa_operation_unref(sinks);
  if (sources) pa_operation_unref(sources);
}

void PulseDevices::finish(int end) {
#ifdef LALIA_VOICE_CHECK
  if (fail_device_list()) end = -1;
#endif
  if (end < 0) failed_ = true;
  if (--reading_ || failed_) return;
  if (!dirty_ && !(system_ == next_)) {
    std::swap(system_, next_);
    changed_ = true;
  }
  next_ = {};
  if (std::exchange(dirty_, false)) refresh();
}
