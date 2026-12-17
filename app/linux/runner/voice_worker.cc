#include "voice_worker.h"

#include <pulse/pulseaudio.h>
#include <sys/socket.h>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <memory>
#include <utility>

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
#include "voice_devices.h"

namespace {
constexpr size_t samples = LALIA_VOICE_SAMPLES;
using Mono = float[samples];
using Stereo = float[samples][2];
constexpr pa_sample_spec format{PA_SAMPLE_FLOAT32NE, 48000, 1};
constexpr pa_sample_spec stereo{PA_SAMPLE_FLOAT32NE, 48000, 2};
constexpr uint32_t block = sizeof(Mono);
constexpr uint32_t max_delay_ms = 500;
constexpr auto flags = static_cast<pa_stream_flags_t>(
    PA_STREAM_AUTO_TIMING_UPDATE | PA_STREAM_INTERPOLATE_TIMING |
    PA_STREAM_ADJUST_LATENCY | PA_STREAM_DONT_MOVE);

// No processing inside libpulse callbacks. A single event loop dispatches
// pulse and both private sockets; the worker pumps controls between blocks.
void wake(pa_mainloop_api*, pa_io_event*, int, pa_io_event_flags_t, void*) {}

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

  static void completed(pa_stream* stream, int success, void* data) {
    auto* current = static_cast<Stream*>(data);
    if (!success && stream == current->handle) current->interrupted = true;
  }

  bool create(pa_context* context, const LaliaDeviceState& state, bool input,
              const VoicePort& port, bool spatial = false) {
    token = state;
    index = port.index;
    device = port.device;
    handle = pa_stream_new(context, input ? "Microphone" : "Voice",
                           spatial ? &stereo : &format, nullptr);
    if (!handle) return false;
    pa_stream_set_moved_callback(handle, interrupt, this);
    pa_stream_set_suspended_callback(handle, suspended, this);
    if (input) {
      // A prepared stream must not record pre-gate speech.
      pa_stream_set_overflow_callback(handle, interrupt, this);
      const pa_buffer_attr attr{12 * block, UINT32_MAX, UINT32_MAX, UINT32_MAX,
                                block};
      return pa_stream_connect_record(handle, port.name(), &attr,
                                      static_cast<pa_stream_flags_t>(
                                          flags | PA_STREAM_START_CORKED)) >= 0;
    }
    pa_stream_set_underflow_callback(handle, underflow, this);
    const uint32_t bytes = spatial ? sizeof(Stereo) : block;
    const pa_buffer_attr attr{8 * bytes, 4 * bytes, 3 * bytes, bytes,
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

  bool remeasure() {
    timing.reset(pa_stream_update_timing_info(handle, completed, this));
    return timing != nullptr;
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
                            worker.panel_.take(worker.pending_);
                          },
                          this) != nullptr;
    }
    if (!commands || !packets || bus_.wake_fd() < 0 ||
        !api_->io_new(api_, bus_.wake_fd(), PA_IO_EVENT_INPUT, wake, nullptr))
      return;
    bool controls = false, audio = false;
    while (true) {
      // A move, suspension or disconnect takes priority over any queued
      // packet. Report it using the token that opened the affected stream.
      if ((context_ && !PA_CONTEXT_IS_GOOD(pa_context_get_state(context_))) ||
          output_.failed() || (devices_ && devices_->failed()) ||
          (devices_ && devices_->current() &&
           (!selected_.input.matches(devices_->inputs()) ||
            !selected_.output.matches(devices_->outputs()) ||
            !output_.matches(devices_->outputs()) ||
            !input_.matches(devices_->inputs())))) {
        if (!fail_output()) return;
      } else if (input_.failed() && !fail_input()) {
        return;
      }
      if (!lalia_device_pump(device_, &state_)) return;
      again_ = false;
      if (!process()) return;
      watch(commands, controls, state_.write_control);
      watch(packets, audio, state_.write_media);
      // Dispatch pending device events even during a long sink refill.
      if (pa_mainloop_iterate(loop_, !again_, nullptr) < 0) return;
    }
  }

 private:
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

  void close_input() {
    input_.close();
    input_ready_ = false;
    gate_ = {};
    partial_ = 0;
    delay_ms_ = -1;
    stale_ = 0;
    apm_.reset();
  }

  void close_streams() {
    close_input();
    output_.close();
    playback_frames_ = 0;
    rendered_ = false;
    panel_.publish({});
  }

  void close_output() {
    close_streams();
    bus_.route(MediaBus::Route::Standalone);
    selected_ = pending_ = {};
    switching_ = false;
    if (context_) {
      pa_context_disconnect(context_);
      pa_context_unref(context_);
      context_ = nullptr;
      devices_.reset();
    }
  }

  bool fail_output() {
    // A selection has already interrupted the call. Until Ready, drop
    // that choice once and open the default on the same recovery token.
    // Discard the Pulse context too: its device list may have failed.
    if (devices_ && devices_->failed()) read_failed_ = true;
#ifdef LALIA_VOICE_CHECK
    if (switching_) std::fputs("Selection lost\n", stderr);
#endif
    fallback_ |= selected_.output.index != PA_INVALID_INDEX ||
                 pending_.output.index != PA_INVALID_INDEX;
    // Pulse may interrupt immediately after Ready, before the next pump
    // reports live. Use the stream that actually issued Ready.
    const bool ok =
        switching_ || notify(route_, output_.running ? LALIA_OUTPUT_LOST
                                                     : LALIA_OUTPUT_FAILED);
    close_output();
    if (read_failed_ && menu_enabled_) {
      VoiceMenu error;
      error.generation = route_.generation;
      error.read_failed = true;
      panel_.publish(std::move(error));
#ifdef LALIA_VOICE_CHECK
      check_menu(panel_);
#endif
    }
    again_ = true;
    return ok;
  }

  bool fail_input() {
    const bool ok = notify(input_.token, LALIA_MIC_FAILED);
    close_input();
    return ok;
  }

  bool flush_output() {
    // Pulse asks for the dropped bytes again. Replacing them via render()
    // would advance the mix clock twice and underrun a live microphone.
    // Refill the outstanding part of the negotiated target with silence;
    // libpulse accounts for these writes against the coming refill.
    const auto* attr = pa_stream_get_buffer_attr(output_.handle);
    const auto room = pa_stream_writable_size(output_.handle);
    if (!attr || attr->tlength > max_delay_ms / 10 * output_block() ||
        room == size_t(-1))
      return false;
    auto queued = attr->tlength - std::min<size_t>(room, attr->tlength);
    if (!issued(pa_stream_flush(output_.handle, Stream::completed, &output_)))
      return false;
    static constexpr Mono silence[8]{};
    while (queued) {
      const auto bytes = std::min(queued, sizeof(silence));
      if (pa_stream_write(output_.handle, silence, bytes, nullptr, 0,
                          PA_SEEK_RELATIVE) < 0)
        return false;
      queued -= bytes;
    }
    return true;
  }

  uint32_t output_block() const {
    return selected_.headphones ? sizeof(Stereo) : block;
  }

  bool process() {
    // A deliberate change interrupts the same call once. Only the peer's
    // recovery barrier can authorize opening the replacement streams.
    if (state_.generation != route_.generation) {
      read_failed_ = fallback_ = false;
    } else if (switching_) {
      if (!state_.recovery) return true;
      route_ = state_;
    }
    if (!state_.generation || (state_.loss && !state_.recovery)) {
      if (context_) close_output();
      return true;
    }
    if (context_ &&
        (state_.generation != route_.generation || state_.loss != route_.loss ||
         state_.recovery != route_.recovery))
      close_output();
    if (!context_) {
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
    if (pending_.output.index != PA_INVALID_INDEX) {
      close_streams();
      selected_ = std::exchange(pending_, VoiceSelection{});
      read_failed_ = fallback_ = false;
      switching_ = true;
      return notify(route_, LALIA_OUTPUT_LOST);
    }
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
    if (!output_.handle &&
        !output_.create(context_, state_, false, selected_.output,
                        selected_.headphones))
      return fail_output();
    if (!output_.ready()) return true;
    if (pa_stream_is_suspended(output_.handle) != 0) return true;
    if (!state_.live) {
      bus_.route(MediaBus::Route::Handoff);
      if (!bus_.ready()) return true;
      output_.running = true;
      switching_ = false;
      return notify(route_,
                    selected_.headphones ? LALIA_HEADPHONES : LALIA_MONO_AEC);
    }
    if (menu_enabled_ && (devices_->changed() || !route_.live)) {
      panel_.publish({0, state_.generation, devices_->outputs(),
                      devices_->inputs(), output_.index, selected_.input.index,
                      selected_.headphones, read_failed_, fallback_});
#ifdef LALIA_VOICE_CHECK
      check_menu(panel_);
#endif
    }
    if (!route_.live) {
      route_.live = true;
      bus_.route(MediaBus::Route::Mixed);
    }
    if (input_.handle && input_.token.request != state_.request) close_input();
    if (output_.glitch) {
      output_.glitch = false;
      if (gate_.capture) {
#ifdef LALIA_VOICE_CHECK
        if (stall_ == 0) {
          stall_ = -1;
          std::fputs("Pulse underrun\n", stderr);
        }
#endif
        // There is no route change. Throw away the discontinuous echo
        // history and input, then wait for both timing replies in order.
        partial_ = 0;
        delay_ms_ = -1;
        stale_ = 0;
        apm_.reset(lalia_apm_create(false, false, false));
        if (!apm_ ||
            !issued(
                pa_stream_flush(input_.handle, Stream::completed, &input_)) ||
            !input_.remeasure() || !output_.remeasure())
          return fail_input();
        return notify(gate_, LALIA_REBUFFER);
      }
    }
    if (state_.flush != route_.flush && rendered_) {
      if (!flush_output()) return fail_output();
      rendered_ = false;
      if (gate_.capture) {
        // The clocks are unchanged. Bridge the temporary invalidation
        // of Pulse's write index using the usual bounded delay estimate.
        apm_.reset(lalia_apm_create(false, false, false));
        if (!apm_) return fail_input();
      }
    }
    route_.flush = state_.flush;
    if (state_.request) {
      if (!input_.handle &&
          !input_.create(context_, state_, true, selected_.input))
        return fail_input();
      if (input_.ready() && !input_ready_) {
        input_ready_ = true;
        return notify(input_.token, LALIA_MIC_READY);
      }
      if (state_.capture) {
        if (!gate_.capture) {
          gate_ = state_;
          apm_.reset(lalia_apm_create(false, false, false));
          if (!apm_ ||
              !issued(pa_stream_cork(input_.handle, 0, Stream::completed,
                                     &input_)) ||
              !issued(
                  pa_stream_flush(input_.handle, Stream::completed, &input_)))
            return fail_input();
        }
        if (pa_stream_is_suspended(input_.handle) == 0 && !read_input())
          return fail_input();
      }
    }
    const auto room = pa_stream_writable_size(output_.handle);
    if (room == size_t(-1)) return fail_output();
    if (room < output_block()) return true;
#ifdef LALIA_VOICE_CHECK
    // Skip writes until the actual server underflow callback fires. Keep
    // servicing the control lane and microphone during the interruption.
    if (stall_ == 0) return true;
#endif
    return render();
  }

  bool read_input() {
    auto pending = pa_stream_readable_size(input_.handle);
    if (pending > 12 * block || pending % sizeof(float)) return false;
    while (pending > 0) {
      const void* data = nullptr;
      size_t size = 0;
      if (pa_stream_peek(input_.handle, &data, &size) < 0 || !data || !size ||
          size > pending || size % sizeof(float))
        return false;
      if (!input_.measured() || !output_.measured()) {
        if (pa_stream_drop(input_.handle) < 0) return false;
        pending -= size;
        continue;
      }
      const auto* input = static_cast<const float*>(data);
      for (size_t i = 0; i < size / sizeof(float); ++i) {
        if (!std::isfinite(input[i])) return false;
        raw_[partial_++] = input[i];
        pending -= sizeof(float);
        if (partial_ == samples) {
          partial_ = 0;
          if (!capture(pending / sizeof(float))) return false;
        }
      }
      if (pa_stream_drop(input_.handle) < 0) return false;
      input_.running = true;
    }
    return true;
  }

  int echo_delay(size_t pending) {
    pa_usec_t playback;
    int negative;
    const auto* input = pa_stream_get_timing_info(input_.handle);
    if (pa_stream_get_latency(output_.handle, &playback, &negative) < 0 ||
        negative || playback > 500000 || !input ||
        input->source_usec > 500000 || input->transport_usec > 500000)
      return -1;
    // Match the starts of the latest render and current capture block.
    // Both are 10 ms, so their lengths cancel. Count the unread tail,
    // not the interpolated read index which can lag after uncork.
    // Monitor samples precede their sink.
    const auto total = playback + input->source_usec + input->transport_usec +
                       pending * 1000 / 48;
    const auto delay = (total - std::min(total, input->sink_usec) + 500) / 1000;
    return delay > max_delay_ms ? -1 : static_cast<int>(delay);
  }

  bool capture(size_t pending) {
    const int delay = echo_delay(pending);
    if (delay >= 0) {
      delay_ms_ = delay;
      stale_ = 0;
    } else if (delay_ms_ < 0) {
      // Discard untimed startup samples. Device priming is still bounded.
      return true;
    } else if (++stale_ > 10) {
      return false;
    }
    // Feed AEC the microphone's contiguous samples. Resample only the
    // processed signal; FIFO corrections must not warp the echo path.
    Mono processed;
    return lalia_apm_capture(apm_.get(), delay_ms_, raw_, processed) &&
           lalia_capture_push(device_, &gate_, processed, samples);
  }

  bool render() {
    Mono processed{};
    bool have_input = false;
    if (gate_.capture) {
      const auto depth = lalia_capture_read(device_, &gate_, processed);
      if (depth < 0) return fail_input();
      have_input = depth > 0;
#ifdef LALIA_VOICE_CHECK
      if (have_input && stall_ > 0) --stall_;
#endif
    }
    Stereo media{}, output{};
    pa_usec_t latency;
    int negative;
    if (pa_stream_get_latency(output_.handle, &latency, &negative) == 0 &&
        !negative && latency <= max_delay_ms * 1000)
      playback_frames_ = latency * 48 / 1000;
    bus_.mix(media, playback_frames_);
    if (!lalia_device_tick(device_, &state_, media,
                           have_input ? processed : nullptr, output))
      return false;
    Mono reference;
    for (size_t i = 0; i < samples; ++i)
      reference[i] = (output[i][0] + output[i][1]) * 0.5f;
    const float* data = selected_.headphones ? output[0] : reference;
    if (pa_stream_write(output_.handle, data, output_block(), nullptr, 0,
                        PA_SEEK_RELATIVE) < 0)
      return fail_output();
    rendered_ = true;
    if (gate_.capture && !lalia_apm_render(apm_.get(), reference))
      return fail_input();
    again_ = true;
    return true;
  }

  MediaBus& bus_;
  VoicePanel& panel_;
  VoiceSelection selected_, pending_;
  bool switching_ = false;
  bool menu_enabled_ = false, read_failed_ = false, fallback_ = false;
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
#endif
  bool again_ = false, input_ready_ = false, rendered_ = false;
  int delay_ms_ = -1, stale_ = 0;
  Mono raw_{};
  size_t partial_ = 0;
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
