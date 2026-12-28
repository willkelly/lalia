#include "pulse_sound.h"

#include <glib.h>
#include <pulse/pulseaudio.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>

#include <cstring>
#include <map>
#include <optional>
#include <utility>

#include "bell.h"
#include "pulse_delay.h"

#ifdef LALIA_VOICE_CHECK
bool fail_device_list();
#endif

namespace {
constexpr pa_sample_spec mono{PA_SAMPLE_FLOAT32NE, 48000, 1};
constexpr pa_sample_spec stereo{PA_SAMPLE_FLOAT32NE, 48000, 2};
constexpr uint32_t kMonoBlock = 480 * sizeof(float),
                   kStereoBlock = 2 * kMonoBlock;
constexpr auto flags = static_cast<pa_stream_flags_t>(
    PA_STREAM_AUTO_TIMING_UPDATE | PA_STREAM_INTERPOLATE_TIMING |
    PA_STREAM_ADJUST_LATENCY | PA_STREAM_DONT_MOVE);

bool issued(pa_operation* op) {
  if (!op) return false;
  pa_operation_unref(op);
  return true;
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

// Subscribe before reading the first list. A notification during a read
// invalidates that read; never open a gate against a partial list.
class PulseDevices {
 public:
  void start(pa_context* context);
  bool failed() const { return failed_; }
  bool current() const { return context_ && !reading_; }
  bool changed() { return std::exchange(changed_, false); }
  const VoiceSystem& system() const { return system_; }
  // Looks again. Not current until that is done.
  void refresh();

 private:
  void finish(int end);
  pa_context* context_ = nullptr;
  VoiceSystem system_, next_;
  int reading_ = 0;
  bool dirty_ = false;
  bool changed_ = false;
  bool failed_ = false;
};

// What the speaker and the microphone have in common. It outlives each of its
// streams, since libpulse can still call for one that was closed.
template <class Kind>
class PulseStream : public Kind {
 public:
  void close() override {
    timing_.reset();
    if (handle_) {
      pa_stream_disconnect(handle_);
      pa_stream_unref(handle_);
      handle_ = nullptr;
    }
    interrupted_ = running_ = glitch_ = false;
  }
  bool ready() const override {
    return handle_ && pa_stream_get_state(handle_) == PA_STREAM_READY;
  }
  bool failed() const override {
    return handle_ &&
           (interrupted_ || !PA_STREAM_IS_GOOD(pa_stream_get_state(handle_)));
  }
  // The code belongs to the last call that failed, so it only counts for a
  // stream that the sound system has just refused.
  SoundStream::Why why() const override {
    if (!handle_ || pa_stream_get_state(handle_) != PA_STREAM_FAILED)
      return SoundStream::Why::kBroken;
    const int code = pa_context_errno(context_);
    return code == PA_ERR_NOENTITY ? SoundStream::Why::kMissing
           : code == PA_ERR_ACCESS ? SoundStream::Why::kRefused
                                   : SoundStream::Why::kBroken;
  }
  bool asleep() const override { return pa_stream_is_suspended(handle_) != 0; }
  uint32_t index() const override {
    return handle_ ? pa_stream_get_device_index(handle_) : kNoDevice;
  }
  std::string name() const override {
    const char* name = handle_ ? pa_stream_get_device_name(handle_) : nullptr;
    return name ? name : "";
  }
  void runs() override { running_ = true; }
  bool broke_off() override { return std::exchange(glitch_, false); }
  bool measure() override {
    timing_.reset(pa_stream_update_timing_info(handle_, completed, this));
    return timing_ != nullptr;
  }
  bool measured() const override {
    return !timing_ ||
           pa_operation_get_state(timing_.get()) == PA_OPERATION_DONE;
  }

  void use(pa_context* context) { context_ = context; }

 protected:
  ~PulseStream() = default;

  bool create(const char* title, const pa_sample_spec& format) {
    handle_ = pa_stream_new(context_, title, &format, nullptr);
    if (!handle_) return false;
    pa_stream_set_moved_callback(handle_, interrupt, this);
    pa_stream_set_suspended_callback(handle_, suspended, this);
    return true;
  }
  // Only what was answered after the last question. A break asks anew.
  const pa_timing_info* times() const {
    return handle_ && measured() ? pa_stream_get_timing_info(handle_) : nullptr;
  }

  static void interrupt(pa_stream* stream, void* data) {
    auto* current = static_cast<PulseStream*>(data);
    if (stream == current->handle_) current->interrupted_ = true;
  }
  static void suspended(pa_stream* stream, void* data) {
    // Pulse reports both edges. An idle sink can start suspended, and a
    // corked microphone is not expected to keep its source awake.
    auto* current = static_cast<PulseStream*>(data);
    if (current->running_ && pa_stream_is_suspended(stream) != 0)
      interrupt(stream, data);
  }
  static void underflow(pa_stream* stream, void* data) {
    auto* current = static_cast<PulseStream*>(data);
    if (stream == current->handle_ && current->running_)
      current->glitch_ = true;
  }
  static void overflow(pa_stream* stream, void* data) {
    auto* current = static_cast<PulseStream*>(data);
    if (stream == current->handle_) current->glitch_ = true;
  }
  static void completed(pa_stream* stream, int success, void* data) {
    if (!success) interrupt(stream, data);
  }

  pa_context* context_ = nullptr;
  pa_stream* handle_ = nullptr;

 private:
  std::unique_ptr<pa_operation, decltype(&pa_operation_unref)> timing_{
      nullptr, pa_operation_unref};
  bool interrupted_ = false, running_ = false, glitch_ = false;
};

class PulseSpeaker final : public PulseStream<Speaker> {
 public:
  bool open(const char* name) override {
    if (!create("Voice", stereo)) return false;
    pa_stream_set_underflow_callback(handle_, underflow, this);
    // 60 ms wait for the speaker. With 40 ms a busy computer made it run dry.
    const pa_buffer_attr attr{10 * kStereoBlock, 6 * kStereoBlock,
                              5 * kStereoBlock, kStereoBlock, UINT32_MAX};
    return pa_stream_connect_playback(handle_, name, &attr, flags, nullptr,
                                      nullptr) >= 0;
  }
  std::optional<int64_t> delay_us() const override {
    const auto* now = times();
    if (!now) return {};
    return pulse_speaker_us(*now, g_get_real_time(),
                            pa_bytes_per_second(&stereo));
  }
  std::optional<size_t> room() override {
    const auto bytes = pa_stream_writable_size(handle_);
    if (bytes == size_t(-1)) return {};
    return bytes / pa_frame_size(&stereo);
  }
  bool write(const float (&block)[480][2]) override {
    return pa_stream_write(handle_, block, sizeof(block), nullptr, 0,
                           PA_SEEK_RELATIVE) >= 0;
  }
};

class PulseMicrophone final : public PulseStream<Microphone> {
 public:
  bool open(const char* name) override {
    flushing_ = 0;
    if (!create("Microphone", mono)) return false;
    pa_stream_set_overflow_callback(handle_, overflow, this);
    const pa_buffer_attr attr{12 * kMonoBlock, UINT32_MAX, UINT32_MAX,
                              UINT32_MAX, kMonoBlock};
    return pa_stream_connect_record(handle_, name, &attr,
                                    static_cast<pa_stream_flags_t>(
                                        flags | PA_STREAM_START_CORKED)) >= 0;
  }
  std::optional<int64_t> delay_us() const override {
    const auto* now = times();
    if (!now) return {};
    return pulse_microphone_us(*now);
  }
  bool listen() override {
    return issued(pa_stream_cork(handle_, 0, completed, this)) && flush();
  }
  bool flush() override {
    if (!issued(pa_stream_flush(handle_, flushed, this))) return false;
    ++flushing_;
    return true;
  }
  std::optional<size_t> waiting() override {
    // Neither clock's timing reply is a barrier for an earlier recording.
    if (flushing_) return 0;
    const auto bytes = pa_stream_readable_size(handle_);
    if (bytes == size_t(-1) || bytes % sizeof(float)) return {};
    return bytes / sizeof(float);
  }
  std::optional<Piece> piece() override {
    const void* data = nullptr;
    size_t bytes = 0;
    if (pa_stream_peek(handle_, &data, &bytes) < 0 || !bytes ||
        bytes % sizeof(float))
      return {};
    return Piece{static_cast<const float*>(data), bytes / sizeof(float)};
  }
  bool next() override { return pa_stream_drop(handle_) >= 0; }

 private:
  unsigned flushing_ = 0;

  // The server sends everything in order, so what is here now is older than
  // the flush. If the worker stood still, sound that came later may follow
  // before it looks.
  static void flushed(pa_stream* stream, int success, void* data) {
    auto* current = static_cast<PulseMicrophone*>(data);
    if (stream != current->handle_) return;
    --current->flushing_;
    while (success) {
      const auto left = current->waiting();
      if (!left) {
        success = 0;
        break;
      }
      if (!*left) break;
      success = current->piece() && current->next();
    }
    completed(stream, success, data);
  }
};

class PulseSound final : public SoundSystem {
 public:
  PulseSound() : loop_(pa_mainloop_new()) {
    if (!loop_ || bell_.file() < 0) return;
    auto* api = pa_mainloop_get_api(loop_);
    hears_ = api->io_new(
        api, bell_.file(), PA_IO_EVENT_INPUT,
        [](pa_mainloop_api*, pa_io_event*, int, pa_io_event_flags_t,
           void* data) { static_cast<Bell*>(data)->hear(); },
        &bell_);
  }
  ~PulseSound() override {
    disconnect();
    if (loop_) pa_mainloop_free(loop_);
    if (timer_ >= 0) close(timer_);
  }

  bool connect() override {
    if (!loop_) return false;
    context_ = pa_context_new(pa_mainloop_get_api(loop_), "Lalia");
    speaker_.use(context_);
    microphone_.use(context_);
    return context_ && pa_context_connect(context_, nullptr,
                                          PA_CONTEXT_NOAUTOSPAWN, nullptr) >= 0;
  }
  void disconnect() override {
    microphone_.close();
    speaker_.close();
    if (!context_) return;
    pa_context_disconnect(context_);
    pa_context_unref(context_);
    context_ = nullptr;
    devices_.reset();
  }
  Link link() const override {
    if (!context_) return Link::kNone;
    const auto state = pa_context_get_state(context_);
    if (!PA_CONTEXT_IS_GOOD(state)) return Link::kGone;
    return state == PA_CONTEXT_READY ? Link::kReady : Link::kComing;
  }
  Speaker& speaker() override { return speaker_; }
  Microphone& microphone() override { return microphone_; }

  List list() const override {
    if (devices_ && devices_->failed()) return List::kFailed;
    return devices_ && devices_->current() ? List::kCurrent : List::kReading;
  }
  const VoiceSystem& devices() const override {
    static const VoiceSystem none;
    return devices_ ? devices_->system() : none;
  }
  bool changed() override { return devices_ && devices_->changed(); }
  void look_again() override {
    if (devices_) devices_->refresh();
  }

  Clock clock() const override {
    // LinkClock::micros and the desktop key event use this same origin.
    return []() -> int64_t {
      timespec now{};
      if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) return -1;
      return int64_t{now.tv_sec} * 1000000 + now.tv_nsec / 1000;
    };
  }

  bool deadline(int64_t us) override {
    if (us == deadline_) return true;
    if (!loop_) return false;
    if (timer_ < 0) {
      timer_ = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC);
      if (timer_ < 0) return false;
      auto* api = pa_mainloop_get_api(loop_);
      if (!api->io_new(
              api, timer_, PA_IO_EVENT_INPUT,
              [](pa_mainloop_api*, pa_io_event*, int fd, pa_io_event_flags_t,
                 void*) {
                uint64_t count;
                // Returning to the worker is the notification.
                const auto bytes = read(fd, &count, sizeof count);
                (void)bytes;
              },
              nullptr))
        return false;
    }
    itimerspec timer{};
    timer.it_value.tv_sec = us / 1000000;
    timer.it_value.tv_nsec = us % 1000000 * 1000;
    if (timerfd_settime(timer_, TFD_TIMER_ABSTIME, &timer, nullptr) < 0)
      return false;
    deadline_ = us;
    return true;
  }

  bool wait(bool sleeps) override {
    if (!hears_ || pa_mainloop_iterate(loop_, sleeps, nullptr) < 0) return false;
    if (!devices_ && link() == Link::kReady) devices_.emplace().start(context_);
    return true;
  }
  // What pa_mainloop_wakeup says before the loop begins to wait is lost.
  void wake() override { bell_.ring(); }

 private:
  pa_mainloop* loop_;
  pa_context* context_ = nullptr;
  std::optional<PulseDevices> devices_;
  Bell bell_;
  int timer_ = -1;
  int64_t deadline_ = 0;
  bool hears_ = false;
  PulseSpeaker speaker_;
  PulseMicrophone microphone_;
};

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
}  // namespace

std::unique_ptr<SoundSystem> pulse_sound() {
  return std::make_unique<PulseSound>();
}
