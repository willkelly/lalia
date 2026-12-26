#include "voice_worker.h"

#include <glib.h>
#include <pulse/pulseaudio.h>
#include <sys/socket.h>

#include <algorithm>
#include <array>
#include <cinttypes>
#include <cmath>
#include <cstdint>
#include <memory>
#include <numeric>
#include <optional>
#include <string>
#include <utility>
#include <vector>

// Only worker_check injects Pulse failures and underruns. Keep test
// environment switches out of the installed worker.
#ifdef LALIA_VOICE_CHECK
#include <cstdio>
#include <cstdlib>

void check_menu(VoicePanel& panel);
#endif

#include "apm.h"
#include "device.h"
#include "media_bus.h"
#include "voice_delay.h"
#include "voice_devices.h"

namespace {
constexpr size_t samples = LALIA_VOICE_SAMPLES;
using Mono = float[samples];
using Stereo = float[samples][2];
constexpr pa_sample_spec format{PA_SAMPLE_FLOAT32NE, 48000, 1};
constexpr pa_sample_spec stereo{PA_SAMPLE_FLOAT32NE, 48000, 2};
constexpr uint32_t block = sizeof(Mono);
constexpr auto flags = static_cast<pa_stream_flags_t>(
    PA_STREAM_AUTO_TIMING_UPDATE | PA_STREAM_INTERPOLATE_TIMING |
    PA_STREAM_ADJUST_LATENCY | PA_STREAM_DONT_MOVE);

// No processing inside libpulse callbacks. A single event loop dispatches
// pulse and both private sockets; the worker pumps controls between blocks.
void wake(pa_mainloop_api*, pa_io_event*, int, pa_io_event_flags_t, void*) {}

// Why the sound of an open microphone broke off.
enum Break { kDry, kBusy, kHole, kClocks, kBreaks };

struct Stream {
  pa_stream* handle = nullptr;
  std::unique_ptr<pa_operation, decltype(&pa_operation_unref)> timing{
      nullptr, pa_operation_unref};
  LaliaDeviceState token{};
  bool interrupted = false;
  bool running = false;
  bool glitch = false;
  uint32_t index = PA_INVALID_INDEX;
  VoiceDevice device{};
  // As it was opened: the name asked for, or none and the system's default as
  // it was known then, and whether that is in place of the chosen device.
  std::string asked{}, standard{};
  bool other = false;

  static void interrupt(pa_stream* stream, void* data) {
    auto* current = static_cast<Stream*>(data);
    if (stream == current->handle) current->interrupted = true;
  }

  static void suspended(pa_stream* stream, void* data) {
    // Pulse reports both edges. An idle sink can start suspended, and a
    // corked microphone is not expected to keep its source awake.
    auto* current = static_cast<Stream*>(data);
    if (current->running && pa_stream_is_suspended(stream) != 0)
      interrupt(stream, data);
  }

  static void underflow(pa_stream* stream, void* data) {
    auto* current = static_cast<Stream*>(data);
    if (stream == current->handle && current->running) current->glitch = true;
  }

  static void overflow(pa_stream* stream, void* data) {
    auto* current = static_cast<Stream*>(data);
    if (stream == current->handle) current->glitch = true;
  }

  static void completed(pa_stream* stream, int success, void* data) {
    auto* current = static_cast<Stream*>(data);
    if (!success && stream == current->handle) current->interrupted = true;
  }

  bool create(pa_context* context, const LaliaDeviceState& state, bool input,
              const VoicePort& port, const std::string& standard_now,
              bool in_place) {
    token = state;
    index = port.index;
    device = port.device;
    asked = device.name;
    standard = standard_now;
    other = in_place;
    handle = pa_stream_new(context, input ? "Microphone" : "Voice",
                           input ? &format : &stereo, nullptr);
    if (!handle) return false;
    pa_stream_set_moved_callback(handle, interrupt, this);
    pa_stream_set_suspended_callback(handle, suspended, this);
    if (input) {
      // A prepared stream must not record pre-gate speech.
      pa_stream_set_overflow_callback(handle, overflow, this);
      const pa_buffer_attr attr{12 * block, UINT32_MAX, UINT32_MAX, UINT32_MAX,
                                block};
      return pa_stream_connect_record(handle, port.name(), &attr,
                                      static_cast<pa_stream_flags_t>(
                                          flags | PA_STREAM_START_CORKED)) >= 0;
    }
    pa_stream_set_underflow_callback(handle, underflow, this);
    const uint32_t bytes = sizeof(Stereo);
    // 60 ms wait for the speaker. With 40 ms a busy computer made it run dry.
    const pa_buffer_attr attr{10 * bytes, 6 * bytes, 5 * bytes, bytes,
                              UINT32_MAX};
    return pa_stream_connect_playback(handle, port.name(), &attr, flags,
                                      nullptr, nullptr) >= 0;
  }

  bool failed() const {
    return handle &&
           (interrupted || !PA_STREAM_IS_GOOD(pa_stream_get_state(handle)));
  }

  bool ready() const {
    return handle && pa_stream_get_state(handle) == PA_STREAM_READY;
  }

  // Pulse can switch the active port without moving the stream or
  // changing the server index. Pin the port before the first Ready.
  bool matches(const VoiceDevices& devices) {
    if (!ready()) return true;
    const auto current = pa_stream_get_device_index(handle);
    const auto* name = pa_stream_get_device_name(handle);
    const auto item = devices.find(current);
    if (item == devices.end() || !name || item->second.name != name)
      return false;
    if (index == PA_INVALID_INDEX) {
      index = current;
      device = item->second;
    }
    return index == current && device.same_route(item->second);
  }

  // Whether another device is to be used now. The number and form of this one
  // are the business of matches(), which comes first. A default that the stream
  // has already, that is not in the list yet, or none, is no reason to leave.
  bool replaced(const VoicePort& now, const std::string& standard_now,
                const VoiceDevices& devices) {
    if (asked != now.device.name) return true;
    if (!asked.empty() || !ready() || standard == standard_now) return false;
    if (device.name == standard_now) {
      standard = standard_now;
#ifdef LALIA_VOICE_CHECK
      std::fprintf(stderr, "Stream stays: %s\n", device.name.c_str());
#endif
      return false;
    }
    return std::any_of(devices.begin(), devices.end(), [&](const auto& item) {
      return item.second.name == standard_now;
    });
  }

  bool remeasure() {
    timing.reset(pa_stream_update_timing_info(handle, completed, this));
    return timing != nullptr;
  }

  // Only what was answered after the last question. A break asks anew.
  std::optional<int64_t> queued_us() const {
    const auto* times = handle ? pa_stream_get_timing_info(handle) : nullptr;
    if (!times || !measured()) return {};
    return EchoDelay::speaker_us(*times, g_get_real_time(),
                                 pa_bytes_per_second(&stereo));
  }

  bool measured() const {
    return !timing || pa_operation_get_state(timing.get()) == PA_OPERATION_DONE;
  }

  void close() {
    timing.reset();
    if (handle) {
      pa_stream_disconnect(handle);
      pa_stream_unref(handle);
      handle = nullptr;
    }
    interrupted = false;
    running = false;
    glitch = false;
    index = PA_INVALID_INDEX;
    device = {};
    asked = standard = {};
    other = false;
    token = {};
  }
};

bool issued(pa_operation* op) {
  if (!op) return false;
  pa_operation_unref(op);
  return true;
}

class Worker {
 public:
  Worker(int control, int media, MediaBus& bus, VoicePanel& panel)
      : bus_(bus),
        panel_(panel),
        device_(lalia_device_create(control, media)),
        loop_(pa_mainloop_new()) {}
  ~Worker() {
    close_output();
    tell_call();
    if (loop_) pa_mainloop_free(loop_);
    lalia_device_destroy(device_);
  }

  void run(int control, int media) {
    if (!device_ || !loop_) return;
    api_ = pa_mainloop_get_api(loop_);
    auto* commands =
        api_->io_new(api_, control, PA_IO_EVENT_INPUT, wake, nullptr);
    auto* packets = api_->io_new(api_, media, PA_IO_EVENT_INPUT, wake, nullptr);
    if (panel_.apply_fd() >= 0 && panel_.changed_fd() >= 0) {
      menu_enabled_ = api_->io_new(
                          api_, panel_.apply_fd(), PA_IO_EVENT_INPUT,
                          [](pa_mainloop_api*, pa_io_event*, int,
                             pa_io_event_flags_t, void* data) {
                            auto& worker = *static_cast<Worker*>(data);
                            worker.chosen_ |=
                                worker.panel_.take(worker.wanted_);
                          },
                          this) != nullptr;
    }
    if (!commands || !packets || bus_.wake_fd() < 0 ||
        !api_->io_new(api_, bus_.wake_fd(), PA_IO_EVENT_INPUT, wake, nullptr))
      return;
    // An earlier call of this window may have left a choice.
    panel_.take(wanted_);
    bool controls = false, audio = false;
    while (true) {
      // A move, suspension or disconnect takes priority over any queued
      // packet. Report it using the token that opened the affected stream.
      if (!follow_devices()) return;
      if (!lalia_device_pump(device_, &state_)) return;
      again_ = false;
      if (!process()) return;
      show_signs();
      watch(commands, controls, state_.write_control);
      watch(packets, audio, state_.write_media);
      // Dispatch pending device events even during a long sink refill.
      if (pa_mainloop_iterate(loop_, !again_, nullptr) < 0) return;
    }
  }

 private:
  // Whether to go on. What is open must be what the choice and the system's
  // devices ask for now. Every new opening needs a change of one of them, so
  // it comes to rest.
  bool follow_devices() {
    if ((context_ && !PA_CONTEXT_IS_GOOD(pa_context_get_state(context_))) ||
        output_.failed() || (devices_ && devices_->failed()))
      return fail_output();
    if (input_.failed() && !asked_) {
      // Is it gone, or broken? The list may not say so yet.
      asked_ = true;
      devices_->refresh();
    }
    if (!devices_ || !devices_->current()) return true;
    const auto& system = devices_->system();
    const auto before =
        std::exchange(open_, voice_route(wanted_, system, refused_, open_));
    if (refused_ && !open_.other_output) refused_.reset();
#ifdef LALIA_VOICE_CHECK
    if (open_.other_output && !before.other_output)
      std::fputs("Selection lost\n", stderr);
#endif
    if (!output_.handle || chosen_) return true;
    // Also back to the chosen one, or on to the next default.
    if (!output_.matches(system.outputs) ||
        output_.replaced(open_.output, open_.default_output, system.outputs))
      return open_again();
    if (open_.missing) {
      if (!before.missing) stale_ = true;
      return !input_.handle || fail_input(LALIA_MIC_MISSING);
    }
    if (missed_) return chosen_ = true;
    if (!input_.handle) {
      if (before.missing || before.other_input != open_.other_input)
        stale_ = true;
      return true;
    }
    if (!input_.matches(system.inputs)) return open_again();
    if (input_.replaced(open_.input, open_.default_input, system.inputs)) {
#ifdef LALIA_VOICE_CHECK
      std::fprintf(stderr, "Microphone left: %s\n", source().c_str());
#endif
      if (input_.other && !open_.other_input) return chosen_ = true;
      return open_again();
    }
    return !input_.failed() || fail_input();
  }

  // The system's devices have changed, so what is open or opens must go.
  bool open_again() {
#ifdef LALIA_VOICE_CHECK
    std::fputs("Opens again\n", stderr);
#endif
    if (output_.running) return fail_output();
    drop_speaker();
    return again_ = true;
  }

  // An open microphone stays open while the speaker is made anew, and nobody
  // hears it. A headset can change its form when its microphone opens or
  // closes, and with it its speaker: closing both would change it back, and so
  // on without an end.
  void drop_speaker() {
    const auto good = [&] {
      if (!input_.handle || input_.failed() || switching_ || !devices_ ||
          devices_->failed() ||
          !PA_CONTEXT_IS_GOOD(pa_context_get_state(context_)))
        return false;
      if (!devices_->current()) return true;
      const auto& inputs = devices_->system().inputs;
      return !open_.missing && input_.matches(inputs) &&
             !input_.replaced(open_.input, open_.default_input, inputs);
    };
    if (!good()) return close_output();
    if (!keeps_) {
      end_press();
      press_.start = g_get_monotonic_time();
    }
    keeps_ = true;
    input_ready_ = false;
    close_speaker();
    bus_.route(MediaBus::Route::Standalone);
  }

  void watch(pa_io_event* event, bool& previous, bool writable) {
    if (previous == writable) return;
    previous = writable;
    api_->io_enable(
        event, writable ? static_cast<pa_io_event_flags_t>(PA_IO_EVENT_INPUT |
                                                           PA_IO_EVENT_OUTPUT)
                        : PA_IO_EVENT_INPUT);
  }

  bool notify(const LaliaDeviceState& token, uint8_t event) {
    again_ = true;
    return lalia_device_event(device_, &token, event);
  }

  // Beside the program.
  static std::string model() {
    g_autofree gchar* program = g_file_read_link("/proc/self/exe", nullptr);
    if (!program) return "";
    g_autofree gchar* folder = g_path_get_dirname(program);
    return std::string(folder) + "/data/noise";
  }

  // It needs seconds to learn the echo, the noise and my level. Until then it
  // takes words away, so it stays for as long as both devices do.
  bool ready_apm() {
    if (hears_input()) return true;
    heard_ = input_.index;
    heard_device_ = input_.device;
    apm_.reset(lalia_apm_create(
        !effects_.echo, !effects_.noise, !effects_.level,
        // It would raise what the echo control leaves of the echo as well.
        effects_.echo
            ? 0
            : panel_.gain(source()).value_or(LALIA_VOICE_FIRST_GAIN_DB),
        noise_.get()));
    return apm_ != nullptr;
  }

  // Whether what the processor has learned is of this microphone.
  bool hears_input() const {
    return apm_ && heard_ == input_.index &&
           heard_device_.same_route(input_.device);
  }

  // The one that really records, also behind the default of the system.
  std::string source() const {
    const char* name =
        input_.handle ? pa_stream_get_device_name(input_.handle) : nullptr;
    return name ? name : "";
  }

  // Not even a press ends when a switch moves. Only what is done is shown.
  void follow_switches() {
    effects_ = panel_.chosen();
    if (apm_)
      lalia_apm_switch(apm_.get(), effects_.echo, effects_.noise,
                       effects_.level);
    lalia_noise_turn(noise_.get(), effects_.noise);
    lalia_device_sure(device_, panel_.ear().sure / 100.f);
    lalia_device_echoes(device_, effects_.echo);
    lalia_device_positional(device_,
                            effects_.positional && output_.device.stereo);
    panel_.show(effects_);
  }

  void show_signs() {
    VoiceSigns now;
    if (state_.live) now.generation = state_.generation;
    if (state_.capture) now.request = state_.request;
    now.sending = state_.sending;
    now.noise = lalia_noise_state(noise_.get());
    if (now.noise != signs_.noise) {
      constexpr const char* names[] = {"loading", "strong", "too slow",
                                       "broken"};
      uint32_t us[4];
      lalia_noise_slowest(noise_.get(), us);
      g_message(
          "voice noise suppression: %s (slowest blocks of 10 ms: %u, %u, %u, "
          "%u us)",
          names[now.noise], us[0], us[1], us[2], us[3]);
    }
    if (now.generation && now.generation == signs_.generation)
      now.microphone = signs_.microphone;
    if (state_.capture && input_.handle) {
      const auto& all = devices_->inputs();
      const auto it = all.find(pa_stream_get_device_index(input_.handle));
      if (it != all.end()) now.microphone = it->second.title();
    }
    uint8_t ids[64][32];
    const auto count = lalia_device_speaking(device_, ids);
    for (size_t i = 0; i < count; ++i)
      now.speaking.emplace_back(reinterpret_cast<const char*>(ids[i]), 32);
    const auto ear = panel_.ear();
    // The bar moves 14 times in a second.
    const bool bar = ear.levels && now.request && rendered_ - barred_ >= 70000;
    if (now.generation == signs_.generation && now.request == signs_.request &&
        now.sending == signs_.sending && now.noise == signs_.noise &&
        now.speaking == signs_.speaking &&
        now.microphone == signs_.microphone && !bar)
      return;
    signs_ = now;
    if (bar) {
      barred_ = rendered_;
      now.level = static_cast<int>(loudest_ * 100 + 0.5f);
      now.sure = ear.sure;
      loudest_ = 0;
    }
    panel_.sign(std::move(now));
  }

  void show_menu() {
    if (!menu_enabled_ || !(devices_->changed() || stale_)) return;
    // This list was read, whatever happened to an earlier one in this call.
    stale_ = read_failed_ = false;
    VoiceMenu menu;
    menu.generation = state_.generation;
    menu.outputs = devices_->outputs();
    menu.inputs = devices_->inputs();
    menu.output = open_.other_output ? kNotConnected : open_.output.index;
    menu.input =
        open_.missing || open_.other_input ? kNotConnected : open_.input.index;
    menu.plays = output_.index;
    menu.effects = effects_;
    menu.fallback = open_.other_output || open_.other_input;
    if (menu.output == kNotConnected)
      menu.gone_output = wanted_.output->title();
    if (menu.input == kNotConnected) menu.gone_input = wanted_.input->title();
    menu.missing = open_.missing;
    panel_.publish(std::move(menu));
#ifdef LALIA_VOICE_CHECK
    check_menu(panel_);
#endif
  }

  // Where the start of a word goes, in ms after the press. No content.
  void tell_press() {
    if (!press_.start) return;
#ifdef LALIA_VOICE_CHECK
    if (lost_ || std::any_of(breaks_.begin(), breaks_.end(),
                             [](int count) { return count != 0; })) {
      std::fputs("A break before the first packet was counted as one.\n",
                 stderr);
      std::abort();
    }
#endif
    const auto ms = [](gint64 at) {
      return at < 0 ? std::string("never") : std::to_string(at) + " ms";
    };
    auto block = ms(press_.block);
    if (press_.dropped >= samples)
      block +=
          " (" + std::to_string(press_.dropped / samples) + " thrown away)";
    g_message("voice press: open %s, first block %s, %s",
              ms(press_.open).c_str(), block.c_str(),
              press_.packet < 0
                  ? "no packet"
                  : ("first packet " + ms(press_.packet)).c_str());
    call_.started += press_.dropped;
    press_ = {};
  }

  // Nothing of it is heard later.
  void end_press() {
    tell_press();
    tell_breaks();
    gate_ = {};
    waiting_.clear();
    if (input_.handle && hears_input() && effects_.level)
      panel_.learned(source(), lalia_apm_gain(apm_.get()));
    if (apm_ && !lalia_apm_pause(apm_.get())) apm_.reset();
  }

  void close_input() {
    end_press();
#ifdef LALIA_VOICE_CHECK
    if (bursts_ && worked_most_)
      std::fprintf(stderr, "Pulse turns: %d\n", worked_most_);
    worked_most_ = 0;
    if (input_.handle) std::fputs("Microphone closed\n", stderr);
#endif
    input_.close();
    input_ready_ = asked_ = keeps_ = false;
  }

  void close_streams() {
    close_input();
    close_speaker();
  }

  void close_speaker() {
    apm_.reset();
    tell_speaker();
    output_.close();
    playback_frames_ = 0;
    panel_.publish({});
  }

  void close_output() {
    close_streams();
    bus_.route(MediaBus::Route::Standalone);
    switching_ = false;
    if (context_) {
      pa_context_disconnect(context_);
      pa_context_unref(context_);
      context_ = nullptr;
      devices_.reset();
    }
  }

  bool fail_output() {
    // A choice has already interrupted the call, so look once more on the
    // same recovery token. Discard the Pulse context too: its device list may
    // have failed.
    if (devices_ && devices_->failed()) read_failed_ = true;
#ifdef LALIA_VOICE_CHECK
    if (switching_ && read_failed_) std::fputs("Selection lost\n", stderr);
#endif
    bool again = switching_;
    if (output_.handle && !output_.running && !read_failed_ &&
        PA_CONTEXT_IS_GOOD(pa_context_get_state(context_))) {
      // It went while it was opened. The system's own takes the place of a
      // chosen one. That itself is opened again only if the list has changed.
      if (opening_.index != PA_INVALID_INDEX)
        refused_ = opening_;
      else
        tried_ = devices_->system();
      stale_ = true;
      again = true;
    }
    // Pulse may interrupt immediately after Ready, before the next pump
    // reports live. Use the stream that actually issued Ready.
    const bool ok =
        again || notify(route_, output_.running ? LALIA_OUTPUT_LOST
                                                : LALIA_OUTPUT_FAILED);
    drop_speaker();
    if (read_failed_ && menu_enabled_) {
      VoiceMenu error;
      error.generation = route_.generation;
      error.effects = effects_;
      error.read_failed = true;
      panel_.publish(std::move(error));
      // The next list that is read takes its place, also an empty one.
      stale_ = true;
#ifdef LALIA_VOICE_CHECK
      check_menu(panel_);
#endif
    }
    again_ = true;
    return ok;
  }

  // The code belongs to the last call that failed, so it only counts for a
  // stream that the sound system has just refused.
  bool fail_input(uint8_t why = LALIA_MIC_FAILED) {
    if (why == LALIA_MIC_FAILED && input_.handle && !input_ready_ &&
        pa_stream_get_state(input_.handle) == PA_STREAM_FAILED) {
      const int code = pa_context_errno(context_);
      if (code == PA_ERR_NOENTITY) why = LALIA_MIC_MISSING;
      if (code == PA_ERR_ACCESS) why = LALIA_MIC_REFUSED;
    }
    const bool ok = notify(input_.token, why);
    missed_ = open_.missing;
    close_input();
    apm_.reset();
    return ok;
  }

  // One path for every break in the sound. It never ends a press: only the
  // person and the sound system do. What waits is thrown away, not spliced,
  // and the sound starts again with fresh times of both streams.
  bool restart_input(Break why) {
    // Before the first packet there is nothing that could break off: the
    // speaker still starts, and the press says what was lost by that.
    const bool starts = press_.start;
    if (!starts) ++breaks_[why];
#ifdef LALIA_VOICE_CHECK
    told_ += "DBHC"[why];
#endif
    size_t lost = waiting_.size() + queued_;
    waiting_.clear();
    queued_ = 0;
    drawn_ = false;
    if (!throw_away(lost)) return fail_input();
    if (starts) {
      press_.dropped += lost;
    } else {
      lost_ += lost;
      longest_lost_ = std::max(longest_lost_, lost);
    }
    if (!lalia_apm_pause(apm_.get()) ||
        !issued(pa_stream_flush(input_.handle, Stream::completed, &input_)) ||
        !input_.remeasure() || !output_.remeasure())
      return fail_input();
    return notify(gate_, LALIA_REBUFFER);
  }

  // What the open microphone has.
  bool throw_away(size_t& lost) {
    while (const auto size = pa_stream_readable_size(input_.handle)) {
      const void* data = nullptr;
      size_t part = 0;
      if (size == size_t(-1) ||
          pa_stream_peek(input_.handle, &data, &part) < 0 || !part ||
          pa_stream_drop(input_.handle) < 0)
        return false;
      lost += part / sizeof(float);
    }
    return true;
  }

  // Shows a poor device. Numbers only.
  void tell_breaks() {
    const auto all = std::accumulate(breaks_.begin(), breaks_.end(), 0);
    if (all)
      g_message(
          "voice press broke off %d times (speaker ran dry %d, computer busy "
          "%d, hole %d, clocks apart %d), %zu ms thrown away, at most %zu at "
          "once",
          all, breaks_[kDry], breaks_[kBusy], breaks_[kHole], breaks_[kClocks],
          lost_ * 1000 / format.rate, longest_lost_ * 1000 / format.rate);
    if (delay_.blocks())
      g_message("voice delay for the echo control %d ms, missing in %" PRIu64
                " of %" PRIu64 " blocks",
                delay_.ms(), delay_.missing(), delay_.blocks());
    call_.breaks += all;
    call_.lost += lost_;
    call_.longest = std::max(call_.longest, longest_lost_);
    call_.blocks += delay_.blocks();
    delay_.count_anew();
    breaks_ = {};
    lost_ = longest_lost_ = queued_ = 0;
    drawn_ = false;
  }

  // The same for the whole call. It stays in the log of this computer.
  void tell_call() {
    if (call_.blocks)
      g_message(
          "voice call: microphone open for %" PRIu64
          " s, broke off %d times, %zu ms thrown away, at most %zu at once; "
          "%zu ms before the first packets",
          call_.blocks / 100, call_.breaks, call_.lost * 1000 / format.rate,
          call_.longest * 1000 / format.rate,
          call_.started * 1000 / format.rate);
    call_ = {};
  }

  void tell_speaker() {
    if (stills_)
      g_message(
          "voice speaker stood still for more than 100 ms %d times, at most "
          "%zu ms",
          stills_, longest_ms_);
    stills_ = 0;
    longest_ms_ = 0;
    rendered_ = 0;
  }

#ifdef LALIA_VOICE_CHECK
  // What happened inside, so that a round that goes wrong or is cut off
  // explains itself. Each 10 ms played is '+' or, if hardly to be heard, '.',
  // the delay for the echo control is in <ms>, and a break is the first letter
  // of its reason (Dry, Busy, Hole, Clocks). A line that stops growing shows
  // where the worker stands.
  void trace() {
    const auto now = g_get_monotonic_time();
    if (now - traced_ < 500000) return;
    traced_ = now;
    g_message(
        "voice trace: request %llu open %d, played [%s], readable %zd waiting "
        "%zu, measured %d %d, delay %d, speaker %lld us",
        static_cast<unsigned long long>(state_.request), gate_.capture,
        told_.c_str(),
        input_.ready() ? ssize_t(pa_stream_readable_size(input_.handle)) : -1,
        waiting_.size(), input_.measured(), output_.measured(), delay_.ms(),
        static_cast<long long>(output_.queued_us().value_or(-1)));
    told_.clear();
  }
#endif

  bool process() {
#ifdef LALIA_VOICE_CHECK
    trace();
#endif
    follow_switches();
    // Nobody waits for it, so it goes without a word.
    if (keeps_ && input_.ready() && !throw_away(press_.dropped)) close_input();
    // A deliberate change interrupts the same call once. Only the peer's
    // recovery barrier can authorize opening the replacement streams.
    if (state_.generation != route_.generation) {
      read_failed_ = chosen_ = missed_ = false;
      tried_.reset();
      refused_.reset();
    } else if (switching_) {
      if (!state_.recovery) return true;
      route_ = state_;
    }
    if (!state_.generation || (state_.loss && !state_.recovery)) {
      if (context_ && !(state_.generation && keeps_)) close_output();
      if (!state_.generation) tell_call();
      return true;
    }
    if (keeps_ && state_.generation == route_.generation &&
        state_.recovery != route_.recovery) {
      // The core has said by now whether it wants the microphone. If so, the
      // open one goes on under the new number, and otherwise it closes below.
      route_ = state_;
      if (state_.request) input_.token = state_;
    }
    if (context_ &&
        (state_.generation != route_.generation || state_.loss != route_.loss ||
         state_.recovery != route_.recovery))
      close_output();
    if (!context_) {
      if (state_.generation != route_.generation) tell_call();
      route_ = state_;
      context_ = pa_context_new(api_, "Lalia");
      if (!context_ || pa_context_connect(context_, nullptr,
                                          PA_CONTEXT_NOAUTOSPAWN, nullptr) < 0)
        return fail_output();
    }
    if (pa_context_get_state(context_) != PA_CONTEXT_READY) return true;
    if (!devices_) {
      devices_ = std::make_unique<PulseDevices>();
      devices_->start(context_);
      if (devices_->failed()) return fail_output();
    }
    if (std::exchange(chosen_, false)) {
      close_streams();
      refused_.reset();
      tried_.reset();
      read_failed_ = missed_ = false;
      switching_ = true;
      return notify(route_, LALIA_OUTPUT_CHOSEN);
    }
    // Also while the devices are read: the system shows an open microphone.
    if (input_.handle && input_.token.request != state_.request) close_input();
    if (!devices_->current()) return true;
#ifdef LALIA_VOICE_CHECK
    // Order a real unplug immediately before stream creation, on the
    // same Pulse connection, after receiving the peer's recovery token.
    if (switching_ && !output_.handle) {
      if (const char* module = std::getenv("LALIA_TEST_UNPLUG")) {
        if (!issued(pa_context_unload_module(context_, std::stoul(module),
                                             nullptr, nullptr)))
          return false;
      }
    }
#endif
    if (!output_.handle) {
      opening_ = open_.output;
      if (opening_.index == PA_INVALID_INDEX && tried_ &&
          *tried_ == devices_->system()) {
        // While one form of a headset gives way to the other there can be no
        // speaker at all. A call that had one waits for the system's next
        // word, or for another choice.
        if (!state_.loss) return fail_output();
        show_menu();
        return true;
      }
      if (!output_.create(context_, state_, false, opening_,
                          open_.default_output, open_.other_output))
        return fail_output();
    }
    if (!output_.ready()) return true;
    if (pa_stream_is_suspended(output_.handle) != 0) return true;
    if (!state_.live) {
      bus_.route(MediaBus::Route::Handoff);
      if (!bus_.ready()) return true;
      output_.running = true;
      switching_ = false;
      tried_.reset();
      return notify(route_, LALIA_DUPLEX);
    }
    if (!route_.live) stale_ = true;
    show_menu();
    if (!route_.live) {
      route_.live = true;
      bus_.route(MediaBus::Route::Mixed);
      g_message("voice plays");
    }
    if (output_.glitch) {
      output_.glitch = false;
      if (gate_.capture) {
#ifdef LALIA_VOICE_CHECK
        if (stall_ == 0) {
          stall_ = -1;
          std::fputs("Pulse underrun\n", stderr);
        }
#endif
        return restart_input(kDry);
      }
    }
    if (input_.glitch) {
      input_.glitch = false;
      if (gate_.capture) return restart_input(kBusy);
    }
    if (state_.request) {
      if (open_.missing) {
        missed_ = true;
        return notify(state_, LALIA_MIC_MISSING);
      }
      if (!input_.handle) {
        press_ = {};
        press_.start = g_get_monotonic_time();
        if (!input_.create(context_, state_, true, open_.input,
                           open_.default_input, open_.other_input))
          return fail_input();
      }
      if (input_.ready() && !input_ready_) {
        input_ready_ = true;
        press_.reached(press_.open);
        g_message("voice listens");
#ifdef LALIA_VOICE_CHECK
        std::fprintf(stderr, "Default known: %s\nMicrophone: %s\n",
                     input_.standard.c_str(), source().c_str());
#endif
        return notify(input_.token, LALIA_MIC_READY);
      }
      if (state_.capture) {
        if (!gate_.capture) {
          gate_ = state_;
          input_.glitch = false;
          if (!ready_apm() ||
              !issued(pa_stream_cork(input_.handle, 0, Stream::completed,
                                     &input_)) ||
              !issued(
                  pa_stream_flush(input_.handle, Stream::completed, &input_)))
            return fail_input();
          // A new one was silent until now, but this one was open.
          if (std::exchange(keeps_, false) && !input_.remeasure())
            return fail_input();
        }
        if (pa_stream_is_suspended(input_.handle) == 0 && !read_input())
          return fail_input();
      }
    }
    const auto room = pa_stream_writable_size(output_.handle);
    if (room == size_t(-1)) return fail_output();
#ifdef LALIA_VOICE_CHECK
    worked_ = 0;
#endif
    if (room < sizeof(Stereo)) return true;
#ifdef LALIA_VOICE_CHECK
    if (gate_.request == 2 && forced_ < 48 && ++calm_ == 25) {
      calm_ = 0;
      break_off(static_cast<Break>(++forced_ % kBreaks));
    }
    // A speaker that takes nothing until 100 ms of the first press are lost.
    // A break falls into that time too.
    if (late_ && gate_.request == 1 && press_.start &&
        press_.dropped < 10 * samples) {
      if (press_.dropped && !std::exchange(broke_late_, true)) break_off(kBusy);
      return true;
    }
    // Skip writes until the actual server underflow callback fires. Keep
    // servicing the control lane and microphone during the interruption.
    if (stall_ == 0) return true;
#endif
    return render();
  }

  // Takes all that the microphone has, and works on one block of it. The
  // speaker comes next: work on a whole burst would make it run dry. False
  // ends the microphone, a break starts it again.
  bool read_input() {
    auto pending = pa_stream_readable_size(input_.handle);
    if (pending % sizeof(float)) return false;
    if (pending + waiting_.size() * sizeof(float) > 12 * block)
      return restart_input(kBusy);
#ifdef LALIA_VOICE_CHECK
    // A microphone that gives 110 ms at once.
    if (bursts_ && pending >= 11 * block) std::fputs("Pulse burst\n", stderr);
    if (bursts_ && waiting_.size() < samples && pending < 11 * block)
      return true;
#endif
    while (pending > 0) {
      const void* data = nullptr;
      size_t size = 0;
      if (pa_stream_peek(input_.handle, &data, &size) < 0 || !size ||
          size > pending || size % sizeof(float))
        return false;
      if (!data) return restart_input(kHole);
      press_.reached(press_.block);
      const auto* input = static_cast<const float*>(data);
      const auto count = size / sizeof(float);
      if (!std::all_of(input, input + count,
                       [](float sample) { return std::isfinite(sample); }))
        return false;
      // Until the server has answered, this can be sound from before the flush.
      if (input_.measured() && output_.measured())
        waiting_.insert(waiting_.end(), input, input + count);
      else
        press_.dropped += count;
      if (pa_stream_drop(input_.handle) < 0) return false;
      pending -= size;
      input_.running = true;
    }
    if (waiting_.size() < samples) return true;
    Mono raw, processed;
    std::copy_n(waiting_.begin(), samples, raw);
    waiting_.erase(waiting_.begin(), waiting_.begin() + samples);
    if (waiting_.size() >= samples) again_ = true;
    hear_delay(waiting_.size());
    // Feed AEC the microphone's contiguous samples. Resample only the
    // processed signal; FIFO corrections must not warp the echo path.
    if (!lalia_apm_capture(apm_.get(), delay_.ms(), raw, processed))
      return false;
#ifdef LALIA_VOICE_CHECK
    worked_most_ = std::max(worked_most_, ++worked_);
#endif
    // Until the speaker asks, only the newest 30 ms wait for it (capture.rs).
    if (constexpr auto kept = 3 * samples; !drawn_ && queued_ > kept) {
      (press_.start ? press_.dropped : lost_) += queued_ - kept;
      queued_ = kept;
    }
    const float sure = lalia_apm_sure(apm_.get());
    loudest_ = std::max(loudest_, sure);
    if (!lalia_capture_push(device_, &gate_, processed, samples, sure))
      return restart_input(kClocks);
    queued_ += samples;
    return true;
  }

#ifdef LALIA_VOICE_CHECK
  // What a test cannot make the sound system do on demand.
  void break_off(Break why) {
    switch (why) {
      case kDry:
        output_.glitch = true;
        break;
      case kBusy:
        input_.glitch = true;
        break;
      case kClocks: {
        // More than the queue ever holds, so it is not read. Piece by piece
        // it would never be full: before the speaker asks, old sound goes.
        const Mono extra{};
        lalia_capture_push(device_, &gate_, extra, size_t{1} << 30, 0);
        break;
      }
      case kHole:
        // No number for a while, which is no break.
        untimed_ = 11;
        break;
      case kBreaks:
        break;
    }
  }
#endif

  // Match the starts of the latest render and current capture block. Both are
  // 10 ms, so their lengths cancel. Count the unread tail, not the
  // interpolated read index which can lag after uncork.
  void hear_delay(size_t pending) {
    const auto* times = pa_stream_get_timing_info(input_.handle);
#ifdef LALIA_VOICE_CHECK
    if (untimed_ > 0 && untimed_--) times = nullptr;
#endif
    std::optional<int64_t> microphone;
    if (times && input_.measured())
      microphone = EchoDelay::microphone_us(
          *times, static_cast<int64_t>(pending) * 1000 / 48);
    delay_.hear(output_.queued_us(), microphone);
#ifdef LALIA_VOICE_CHECK
    if (named_++ % 10 == 0) told_ += "<" + std::to_string(delay_.ms()) + ">";
#endif
  }

  bool render() {
    Mono processed{};
    bool have_input = false;
    if (gate_.capture) {
      const auto depth = lalia_capture_read(device_, &gate_, processed);
      if (depth < 0) return restart_input(kClocks);
      have_input = depth > 0;
      drawn_ |= have_input;
      if (have_input) queued_ -= std::min(queued_, samples);
      // Two blocks of 10 ms make a packet.
      if (have_input && press_.start && ++press_.sent == 2) {
        press_.reached(press_.packet);
        tell_press();
      }
#ifdef LALIA_VOICE_CHECK
      if (have_input && stall_ > 0) --stall_;
#endif
    }
    Stereo media{}, output{};
    if (const auto latency = output_.queued_us())
      playback_frames_ = *latency * 48 / 1000;
    bus_.mix(media, playback_frames_);
    if (!lalia_device_tick(device_, &state_, media,
                           have_input ? processed : nullptr, output))
      return false;
    Mono reference;
    for (size_t i = 0; i < samples; ++i)
      reference[i] = (output[i][0] + output[i][1]) * 0.5f;
#ifdef LALIA_VOICE_CHECK
    float loud = 0;
    for (float sample : reference) loud += sample * sample / samples;
    told_ += loud > 6e-5f ? '+' : '.';  // 256 of 32768
#endif
    if (pa_stream_write(output_.handle, output, sizeof(Stereo), nullptr, 0,
                        PA_SEEK_RELATIVE) < 0)
      return fail_output();
    // Also while the microphone is closed: the processor keeps the last of it
    // for the start of the next press.
    if (apm_ && !lalia_apm_render(apm_.get(), reference)) {
      if (gate_.capture) return fail_input();
      apm_.reset();
    }
    // The queue of each person takes a longer standstill for a speaker that
    // sleeps, and lets old sound go (STILL_US).
    const auto now = g_get_monotonic_time();
    const auto still = static_cast<size_t>(now - rendered_) / 1000;
    if (rendered_ && still > 100) {
      ++stills_;
      longest_ms_ = std::max(longest_ms_, still);
    }
    rendered_ = now;
    again_ = true;
    return true;
  }

  struct Press {
    gint64 start = 0, open = -1, block = -1, packet = -1;
    size_t dropped = 0;
    int sent = 0;

    void reached(gint64& step) {
      if (start && step < 0) step = (g_get_monotonic_time() - start) / 1000;
    }
  };

  MediaBus& bus_;
  VoicePanel& panel_;
  VoiceChoice wanted_;
  // What that means with the devices of now.
  VoiceRoute open_;
  // The speaker that was opened last, the chosen one as the system refused it,
  // and what the system had when its own default could not be opened.
  VoicePort opening_;
  std::optional<VoicePort> refused_;
  std::optional<VoiceSystem> tried_;
  // A choice of the person, or a chosen device that came back, waits for its
  // interruption of the call.
  bool chosen_ = false;
  // The core was told that the chosen microphone is missing.
  bool missed_ = false;
  // The devices are read again to know why the microphone ended.
  bool asked_ = false;
  // The menu says less than what is known.
  bool stale_ = false;
  VoiceEffects effects_;
  bool switching_ = false;
  VoiceSigns signs_;
  float loudest_ = 0;
  gint64 barred_ = 0;
  bool menu_enabled_ = false, read_failed_ = false;
  unsigned playback_frames_ = 0;
  LaliaDevice* device_;
  LaliaDeviceState state_{}, route_{}, gate_{};
  pa_mainloop* loop_;
  pa_mainloop_api* api_ = nullptr;
  pa_context* context_ = nullptr;
  std::unique_ptr<PulseDevices> devices_;
  Stream output_, input_;
#ifdef LALIA_VOICE_CHECK
  int stall_ = std::getenv("LALIA_TEST_UNDERRUN") ? 21 : -1;
  int forced_ = std::getenv("LALIA_TEST_BREAKS") ? 0 : 60;
  int calm_ = 0, untimed_ = 0;
  const bool late_ = std::getenv("LALIA_TEST_BREAKS");
  bool broke_late_ = false;
  const bool bursts_ = std::getenv("LALIA_TEST_BURSTS");
  gint64 traced_ = 0;
  int named_ = 0;
  std::string told_;
  // Blocks of the microphone since the speaker had its turn.
  int worked_ = 0, worked_most_ = 0;
#endif
  bool again_ = false, input_ready_ = false;
  // The speaker was lost, and the microphone is open without anybody listening.
  bool keeps_ = false;
  gint64 rendered_ = 0;
  int stills_ = 0;
  size_t longest_ms_ = 0;
  EchoDelay delay_;
  // Samples of the microphone that nobody has worked on.
  std::vector<float> waiting_;
  size_t queued_ = 0, lost_ = 0, longest_lost_ = 0;
  // Whether the speaker has taken sound of the microphone since its last start.
  bool drawn_ = false;
  std::array<int, kBreaks> breaks_{};
  struct Call {
    int breaks = 0;
    size_t lost = 0, longest = 0, started = 0;
    uint64_t blocks = 0;
  } call_;
  // The microphone that the processor knows.
  uint32_t heard_ = PA_INVALID_INDEX;
  VoiceDevice heard_device_{};
  Press press_;
  // It loads from the start, and outlives the processors that use it.
  std::unique_ptr<LaliaNoise, decltype(&lalia_noise_destroy)> noise_{
      lalia_noise_create(model().c_str()), lalia_noise_destroy};
  std::unique_ptr<LaliaApm, decltype(&lalia_apm_destroy)> apm_{
      nullptr, lalia_apm_destroy};
};
}  // namespace

void voice_run(int control, int media, std::shared_ptr<MediaBus> bus,
               std::shared_ptr<VoicePanel> panel) {
  Worker(control, media, *bus, *panel).run(control, media);
  shutdown(control, SHUT_RDWR);
  shutdown(media, SHUT_RDWR);
}
