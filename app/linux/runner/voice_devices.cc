#include "voice_devices.h"

#include <sys/eventfd.h>
#include <unistd.h>

#include <cerrno>
#include <utility>

#ifdef LALIA_VOICE_CHECK
bool fail_device_list();
#endif

namespace {
void signal_fd(int fd) {
  while (eventfd_write(fd, 1) < 0 && errno == EINTR) {
  }
}

void drain(int fd) {
  eventfd_t value;
  while (eventfd_read(fd, &value) < 0 && errno == EINTR) {
  }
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
          port && port->description ? port->description : ""};
}
}  // namespace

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
  // swallow the mute. The worker checks both ports again before opening.
  if (pending_ && !menu.outputs.empty()) return;
  if (!menu.generation && !menu_.generation) return;
  menu.revision = menu_.revision + 1;
  menu_ = std::move(menu);
  pending_ = false;
  choice_ = {};
  signal_fd(changed_);
}

VoiceMenu VoicePanel::read() {
  std::lock_guard<std::mutex> lock(mutex_);
  drain(changed_);
  return menu_;
}

bool VoicePanel::apply(uint64_t generation, uint64_t revision, uint32_t output,
                       uint32_t input, bool headphones) {
  std::lock_guard<std::mutex> lock(mutex_);
  if (pending_ || !generation || generation != menu_.generation ||
      revision != menu_.revision ||
      (menu_.input == input && menu_.output == output &&
       menu_.headphones == headphones))
    return false;
  const auto sink = menu_.outputs.find(output);
  const auto source = menu_.inputs.find(input);
  if (sink == menu_.outputs.end() || (headphones && !sink->second.stereo) ||
      (input != PA_INVALID_INDEX &&
       (source == menu_.inputs.end() || source->second.monitor)))
    return false;
  choice_ = {{output, sink->second}, {}, headphones};
  if (input != PA_INVALID_INDEX) choice_.input = {input, source->second};
  pending_ = true;
  signal_fd(apply_);
  return true;
}

bool VoicePanel::take(VoiceSelection& selection) {
  std::lock_guard<std::mutex> lock(mutex_);
  drain(apply_);
  if (!std::exchange(pending_, false)) return false;
  selection = std::move(choice_);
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
      PA_SUBSCRIPTION_MASK_SINK | PA_SUBSCRIPTION_MASK_SOURCE);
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
  // Pulse orders the subscribe and both list requests on the same link.
  refresh();
}

void PulseDevices::refresh() {
  if (reading_) {
    dirty_ = true;
    return;
  }
  reading_ = 2;
  auto* sinks = pa_context_get_sink_info_list(
      context_,
      [](pa_context*, const pa_sink_info* info, int end, void* data) {
        auto& self = *static_cast<PulseDevices*>(data);
        if (end) return self.finish(end);
        self.sinks_.emplace(info->index, device(*info, false));
      },
      this);
  auto* sources = pa_context_get_source_info_list(
      context_,
      [](pa_context*, const pa_source_info* info, int end, void* data) {
        auto& self = *static_cast<PulseDevices*>(data);
        if (end) return self.finish(end);
        self.sources_.emplace(
            info->index,
            device(*info, info->monitor_of_sink != PA_INVALID_INDEX));
      },
      this);
  if (!sinks || !sources) failed_ = true;
  if (sinks) pa_operation_unref(sinks);
  if (sources) pa_operation_unref(sources);
}

void PulseDevices::finish(int end) {
#ifdef LALIA_VOICE_CHECK
  if (fail_device_list()) end = -1;
#endif
  if (end < 0) failed_ = true;
  if (--reading_ || failed_) return;
  if (!dirty_ && (outputs_ != sinks_ || inputs_ != sources_)) {
    outputs_.swap(sinks_);
    inputs_.swap(sources_);
    changed_ = true;
  }
  sinks_.clear();
  sources_.clear();
  if (std::exchange(dirty_, false)) refresh();
}
