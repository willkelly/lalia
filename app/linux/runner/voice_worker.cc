#include "voice_worker.h"

#ifdef LALIA_VOICE_GLIB
#include <glib.h>
#endif

#include <algorithm>
#include <array>
#include <chrono>
#include <cinttypes>
#include <cmath>
#include <cstdint>
#include <memory>
#include <numeric>
#include <optional>
#include <string>
#include <utility>
#include <vector>

// Only worker_check says what goes on in here. What goes wrong in the sound
// system it plants there, not here.
#ifdef LALIA_VOICE_CHECK
#include <cstdio>
#include <cstdlib>

void check_menu(VoicePanel& panel);
#endif

#include "apm.h"
#include "device.h"
#include "engine.h"
#include "media_bus.h"
#include "sound.h"
#include "voice_delay.h"
#include "voice_devices.h"

namespace {
// Only Linux's diagnostics consume these messages.
#ifdef LALIA_VOICE_GLIB
#define message(...) g_message(__VA_ARGS__)
#else
template <typename... Args>
void message(const char*, Args...) {}
#endif

constexpr size_t samples = LALIA_VOICE_SAMPLES;
using Mono = float[samples];
using Stereo = float[samples][2];
constexpr size_t kRate = 48000;

int64_t now_us() {
  using namespace std::chrono;
  return duration_cast<microseconds>(steady_clock::now().time_since_epoch())
      .count();
}

#ifdef _WIN32
// The measured gain can be negative. Reserve a value outside its range for
// no voice (or no gain saved).
int64_t tenths(float db) {
  return std::isfinite(db) ? std::llround(db * 10) : INT32_MIN;
}
#endif

// Why the sound of an open microphone broke off.
enum Break { kDry, kBusy, kHole, kClocks, kBreaks };

// A device as the worker opened it.
template <class Kind>
struct Opened {
  Kind& stream;
  bool open = false;
  LaliaDeviceState token{};
  uint32_t index = kNoDevice;
  VoiceDevice device{};
  // The name asked for, or none and the system's default as it was known then,
  // and whether that is in place of the chosen device.
  std::string asked{}, standard{};
  bool other = false;

  bool create(const LaliaDeviceState& state, const VoicePort& port,
              const std::string& standard_now, bool in_place) {
    token = state;
    index = port.index;
    device = port.device;
    asked = device.name;
    standard = standard_now;
    other = in_place;
    open = true;
    return stream.open(port.name());
  }

  bool failed() const { return open && stream.failed(); }
  bool ready() const { return open && stream.ready(); }

  // The system can switch the active port without moving the stream or
  // changing the number. Pin the port before the first ready.
  bool matches(const VoiceDevices& devices) {
    if (!ready()) return true;
    const auto current = stream.index();
    const auto item = devices.find(current);
    if (item == devices.end() || item->second.name != stream.name())
      return false;
    if (index == kNoDevice) {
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

  void close() {
    if (open) stream.close();
    open = other = false;
    index = kNoDevice;
    device = {};
    asked = standard = {};
    token = {};
  }
};

class Worker {
 public:
  Worker(const std::array<LaliaLine, 2>& lines, MediaBus& bus,
         VoicePanel& panel, SoundSystem& sound)
      : bus_(bus),
        panel_(panel),
        sound_(sound),
        lines_(lines),
        device_(lalia_device_create(lines.data())) {
    panel_.wakes([&sound] { sound.wake(); });
    const auto wake = [](void* data) {
      static_cast<SoundSystem*>(data)->wake();
    };
    for (const auto& line : lines_) line.wakes(line.end, wake, &sound);
  }
  ~Worker() {
    for (const auto& line : lines_) line.wakes(line.end, nullptr, nullptr);
    panel_.wakes(nullptr);
    close_output();
    tell_call();
#ifdef _WIN32
    log_noise(noise_state(), true);
#endif
    lalia_device_destroy(device_);
  }

  void run() {
    if (!device_) return;
    // An earlier call of this window may have left a choice.
    panel_.take(wanted_);
    while (true) {
      // A move, suspension or disconnect takes priority over any queued
      // packet. Report it using the token that opened the affected stream.
      if (!follow_devices()) return;
      if (!lalia_device_pump(device_, &state_)) return;
      again_ = false;
      if (!process()) return;
      show_signs();
      // Hear of the devices even during a long refill of the speaker.
      if (!sound_.wait(!again_)) return;
      chosen_ |= panel_.take(wanted_);
    }
  }

 private:
  using Link = SoundSystem::Link;
  using List = SoundSystem::List;

  bool connected() const { return sound_.link() != Link::kNone; }

  // Whether to go on. What is open must be what the choice and the system's
  // devices ask for now. Every new opening needs a change of one of them, so
  // it comes to rest.
  bool follow_devices() {
    if (input_.open && input_.stream.refused() &&
        !fail_input(LALIA_MIC_REFUSED))
      return false;
    if (sound_.link() == Link::kGone || output_.failed() ||
        sound_.list() == List::kFailed)
      return fail_output();
    if (input_.failed() && !asked_) {
      // Is it gone, or broken? The list may not say so yet.
      asked_ = true;
      sound_.look_again();
    }
    if (sound_.list() != List::kCurrent) return true;
    const auto& system = sound_.devices();
    const auto before =
        std::exchange(open_, voice_route(wanted_, system, refused_, open_));
    if (refused_ && !open_.other_output) refused_.reset();
#ifdef LALIA_VOICE_CHECK
    if (open_.other_output && !before.other_output)
      std::fputs("Selection lost\n", stderr);
#endif
    if (!output_.open || chosen_) return true;
    // Also back to the chosen one, or on to the next default.
    if (!output_.matches(system.outputs) ||
        output_.replaced(open_.output, open_.default_output, system.outputs))
      return open_again();
    if (open_.missing) {
      if (!before.missing) stale_ = true;
      return !input_.open || fail_input(LALIA_MIC_MISSING);
    }
    if (missed_) return chosen_ = true;
    if (!input_.open) {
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
    if (plays_) return fail_output();
    drop_speaker();
    return again_ = true;
  }

  // An open microphone stays open while the speaker is made anew, and nobody
  // hears it. A headset can change its form when its microphone opens or
  // closes, and with it its speaker: closing both would change it back, and so
  // on without an end.
  void drop_speaker() {
    const auto good = [&] {
      if (!input_.open || input_.failed() || switching_ ||
          sound_.list() == List::kFailed || sound_.link() == Link::kGone)
        return false;
      if (sound_.list() != List::kCurrent) return true;
      const auto& inputs = sound_.devices().inputs;
      return !open_.missing && input_.matches(inputs) &&
             !input_.replaced(open_.input, open_.default_input, inputs);
    };
    if (!good()) return close_output();
    if (!keeps_) {
      end_press();
      press_.start = now_us();
    }
    keeps_ = true;
    input_ready_ = false;
    close_speaker();
    bus_.route(MediaBus::Route::Standalone);
  }

  bool notify(const LaliaDeviceState& token, uint8_t event) {
    again_ = true;
    return lalia_device_event(device_, &token, event);
  }

  // It needs seconds to learn the echo, the noise and my level. Until then it
  // takes words away, so it stays for as long as both devices do.
  bool ready_apm() {
    if (hears_input()) return true;
    heard_ = input_.index;
    heard_device_ = input_.device;
    // It would raise what the echo control leaves of the echo as well.
    const auto remembered = effects_.echo ? std::nullopt : panel_.gain(source());
    const float initial =
        effects_.echo ? 0.f : remembered.value_or(LALIA_VOICE_FIRST_GAIN_DB);
    apm_.reset(lalia_apm_create(!effects_.echo, !effects_.noise, !effects_.level,
                                initial, noise_.get()));
#ifdef _WIN32
    if (apm_)
      log({VoiceEvent::gain_start, elapsed_ms(),
           {remembered.has_value(), tenths(initial)}});
#endif
    return apm_ != nullptr;
  }

  // Whether what the processor has learned is of this microphone.
  bool hears_input() const {
    return apm_ && heard_ == input_.index &&
           heard_device_.same_route(input_.device);
  }

  // The one that really records, also behind the default of the system.
  std::string source() const { return input_.open ? input_.stream.name() : ""; }

  // Not even a press ends when a switch moves. Only what is done is shown.
  void follow_switches() {
    const auto attempt = effects_.attempt;
    effects_ = panel_.chosen();
    if (apm_)
      lalia_apm_switch(apm_.get(), effects_.echo, effects_.noise,
                       effects_.level);
    if (attempt != effects_.attempt) lalia_noise_turn(noise_.get(), false);
    lalia_noise_turn(noise_.get(), effects_.wants_strong());
    lalia_device_sure(device_, panel_.ear().sure / 100.f);
    lalia_device_echoes(device_, effects_.echo);
    lalia_device_positional(device_,
                            effects_.positional && output_.device.stereo);
    panel_.show(effects_);
  }

  int noise_state() const {
    return effects_.wants_strong() ? lalia_noise_state(noise_.get()) : 4;
  }

#ifdef _WIN32
  int64_t elapsed_ms() const { return (now_us() - joined_) / 1000; }

  void log(const VoiceEvent& event) const {
    if (log_.write) log_.write(&event);
  }

  void log_noise(int state, bool end) {
    if (!log_.write) return;
    const bool heard = effects_.wants_strong() && log_.heard(noise_.get());
    if (!end && state == signs_.noise && heard == strong_heard_) return;
    strong_heard_ = heard;
    uint32_t us[4];
    lalia_noise_slowest(noise_.get(), us);
    log({end ? VoiceEvent::noise_end : VoiceEvent::noise, elapsed_ms(),
         {state, heard, us[0], us[1], us[2], us[3]}});
  }
#endif

  void show_signs() {
    VoiceSigns now;
    if (state_.live) now.generation = state_.generation;
    if (state_.capture) now.request = state_.request;
    now.sending = state_.sending;
    now.noise = noise_state();
#ifdef _WIN32
    log_noise(now.noise, false);
#else
    if (now.noise != signs_.noise) {
      constexpr const char* names[] = {"loading", "strong", "too slow",
                                       "broken", "idle"};
      uint32_t us[4];
      lalia_noise_slowest(noise_.get(), us);
      message(
          "voice noise suppression: %s (slowest blocks of 10 ms: %u, %u, %u, "
          "%u us)",
          names[now.noise], us[0], us[1], us[2], us[3]);
    }
#endif
    if (now.generation && now.generation == signs_.generation)
      now.microphone = signs_.microphone;
    if (state_.capture && input_.open) {
      const auto& all = sound_.devices().inputs;
      const auto it = all.find(input_.stream.index());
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
    if (!sound_.changed() && !stale_) return;
    // This list was read, whatever happened to an earlier one in this call.
    stale_ = read_failed_ = false;
    VoiceMenu menu;
    menu.generation = state_.generation;
    menu.outputs = sound_.devices().outputs;
    menu.inputs = sound_.devices().inputs;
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
#ifdef _WIN32
    log({VoiceEvent::press, elapsed_ms(),
         {press_.open, press_.block, press_.packet,
          static_cast<int64_t>(press_.dropped)}});
#else
    const auto ms = [](int64_t at) {
      return at < 0 ? std::string("never") : std::to_string(at) + " ms";
    };
    auto block = ms(press_.block);
    if (press_.dropped >= samples)
      block +=
          " (" + std::to_string(press_.dropped / samples) + " thrown away)";
    message("voice press: open %s, first block %s, %s", ms(press_.open).c_str(),
            block.c_str(),
            press_.packet < 0 ? "no packet"
                              : ("first packet " + ms(press_.packet)).c_str());
#endif
    call_.started += press_.dropped;
    press_ = {};
  }

  // Nothing of it is heard later.
  void end_press() {
    tell_press();
    tell_breaks();
    gate_ = {};
    waiting_.clear();
    if (input_.open && hears_input()) {
      const auto name = effects_.level ? source() : std::string{};
      const float measured = lalia_apm_gain(apm_.get());
      if (effects_.level) panel_.learned(name, measured);
#ifdef _WIN32
      // A press without a word leaves the previous gain in the panel.
      const auto saved = effects_.level && std::isfinite(measured)
                             ? panel_.gain(name)
                             : std::nullopt;
      log({VoiceEvent::gain_end, elapsed_ms(),
           {tenths(measured), tenths(saved.value_or(NAN))}});
#endif
    }
    if (apm_ && !lalia_apm_pause(apm_.get())) apm_.reset();
  }

  void close_input() {
    end_press();
#ifdef LALIA_VOICE_CHECK
    if (input_.open) std::fputs("Microphone closed\n", stderr);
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
    plays_ = false;
    playback_frames_ = 0;
    panel_.publish({});
  }

  void close_output() {
    close_streams();
    bus_.route(MediaBus::Route::Standalone);
    switching_ = false;
    sound_.disconnect();
  }

  bool fail_output() {
    // A choice has already interrupted the call, so look once more on the
    // same recovery token. Connect anew as well: the list of devices may have
    // failed.
    if (sound_.list() == List::kFailed) read_failed_ = true;
#ifdef LALIA_VOICE_CHECK
    if (switching_ && read_failed_) std::fputs("Selection lost\n", stderr);
#endif
    bool again = switching_;
    if (output_.open && !plays_ && !read_failed_ &&
        sound_.link() != Link::kGone) {
      // It went while it was opened. The system's own takes the place of a
      // chosen one. That itself is opened again only if the list has changed.
      if (opening_.index != kNoDevice)
        refused_ = opening_;
      else
        tried_ = sound_.devices();
      stale_ = true;
      again = true;
    }
    // Pulse may interrupt immediately after Ready, before the next pump
    // reports live. Use the stream that actually issued Ready.
    const bool ok = again || notify(route_, plays_ ? LALIA_OUTPUT_LOST
                                                   : LALIA_OUTPUT_FAILED);
    drop_speaker();
    if (read_failed_) {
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

  bool fail_input(uint8_t why = LALIA_MIC_FAILED) {
    if (input_.open && input_.stream.refused()) {
      why = LALIA_MIC_REFUSED;
    } else if (why == LALIA_MIC_FAILED && input_.open && !input_ready_) {
      const auto said = input_.stream.why();
      if (said == SoundStream::Why::kMissing) why = LALIA_MIC_MISSING;
      if (said == SoundStream::Why::kRefused) why = LALIA_MIC_REFUSED;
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
    if (!lalia_apm_pause(apm_.get()) || !input_.stream.flush() ||
        !input_.stream.measure() || !output_.stream.measure())
      return fail_input();
    return notify(gate_, LALIA_REBUFFER);
  }

  // What the open microphone has.
  bool throw_away(size_t& lost) {
    while (true) {
      const auto left = input_.stream.waiting();
      if (!left) return false;
      if (!*left) return true;
      const auto part = input_.stream.piece();
      if (!part || !input_.stream.next()) return false;
      lost += part->samples;
    }
  }

  // Shows a poor device. Numbers only.
  void tell_breaks() {
    const auto all = std::accumulate(breaks_.begin(), breaks_.end(), 0);
    if (all)
      message(
          "voice press broke off %d times (speaker ran dry %d, computer busy "
          "%d, hole %d, clocks apart %d), %zu ms thrown away, at most %zu at "
          "once",
          all, breaks_[kDry], breaks_[kBusy], breaks_[kHole], breaks_[kClocks],
          lost_ * 1000 / kRate, longest_lost_ * 1000 / kRate);
    if (delay_.blocks())
      message("voice delay for the echo control %d ms, missing in %" PRIu64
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
      message(
          "voice call: microphone open for %" PRIu64
          " s, broke off %d times, %zu ms thrown away, at most %zu at once; "
          "%zu ms before the first packets",
          call_.blocks / 100, call_.breaks, call_.lost * 1000 / kRate,
          call_.longest * 1000 / kRate, call_.started * 1000 / kRate);
    call_ = {};
  }

  void tell_speaker() {
    if (stills_)
      message(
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
    const auto now = now_us();
    if (now - traced_ < 500000) return;
    traced_ = now;
    message("voice trace: request %llu open %d, played [%s], readable %" PRId64
            " waiting "
            "%zu, measured %d %d, delay %d, speaker %lld us",
            static_cast<unsigned long long>(state_.request), gate_.capture,
            told_.c_str(),
            input_.ready() ? int64_t(input_.stream.waiting().value_or(0)) : -1,
            waiting_.size(), !input_.open || input_.stream.measured(),
            !output_.open || output_.stream.measured(), delay_.ms(),
            static_cast<long long>(output_.stream.delay_us().value_or(-1)));
    told_.clear();
  }
#endif

  bool process() {
#ifdef LALIA_VOICE_CHECK
    trace();
#endif
    follow_switches();
    // While nobody waits for it, it goes without a word.
    if (keeps_ && input_.ready() && !throw_away(press_.dropped)) {
      if (input_ready_ || input_.stream.refused()) return fail_input();
      close_input();
    }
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
      if (connected() && !(state_.generation && keeps_)) close_output();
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
    if (connected() &&
        (state_.generation != route_.generation || state_.loss != route_.loss ||
         state_.recovery != route_.recovery))
      close_output();
    if (!connected()) {
      if (state_.generation != route_.generation) tell_call();
      route_ = state_;
      if (!sound_.connect()) return fail_output();
    }
    if (sound_.link() != Link::kReady) return true;
    if (std::exchange(chosen_, false)) {
      close_streams();
      refused_.reset();
      tried_.reset();
      read_failed_ = missed_ = false;
      switching_ = true;
      return notify(route_, LALIA_OUTPUT_CHOSEN);
    }
    // Also while the devices are read: the system shows an open microphone.
    if (input_.open && input_.token.request != state_.request) close_input();
    if (sound_.list() != List::kCurrent) return true;
    if (!output_.open) {
      opening_ = open_.output;
      if (opening_.index == kNoDevice && tried_ &&
          *tried_ == sound_.devices()) {
        // While one form of a headset gives way to the other there can be no
        // speaker at all. A call that had one waits for the system's next
        // word, or for another choice.
        if (!state_.loss) return fail_output();
        show_menu();
        return true;
      }
      if (!output_.create(state_, opening_, open_.default_output,
                          open_.other_output))
        return fail_output();
    }
    if (!output_.ready()) return true;
    if (output_.stream.asleep()) return true;
    if (!state_.live) {
      bus_.route(MediaBus::Route::Handoff);
      if (!bus_.ready()) return true;
      output_.stream.runs();
      plays_ = true;
      switching_ = false;
      tried_.reset();
      return notify(route_, LALIA_DUPLEX);
    }
    if (!route_.live) stale_ = true;
    show_menu();
    if (!route_.live) {
      route_.live = true;
      bus_.route(MediaBus::Route::Mixed);
      message("voice plays");
    }
    if (output_.stream.broke_off() && gate_.capture) return restart_input(kDry);
    if (input_.open && input_.stream.broke_off() && gate_.capture)
      return restart_input(kBusy);
    if (state_.request) {
      if (open_.missing) {
        missed_ = true;
        return notify(state_, LALIA_MIC_MISSING);
      }
      if (!input_.open) {
        press_ = {};
        press_.start = now_us();
        if (!input_.create(state_, open_.input, open_.default_input,
                           open_.other_input))
          return fail_input();
      }
      if (input_.ready() && !input_ready_) {
        input_ready_ = true;
        press_.reached(press_.open);
        message("voice listens");
#ifdef LALIA_VOICE_CHECK
        std::fprintf(stderr, "Default known: %s\nMicrophone: %s\n",
                     input_.standard.c_str(), source().c_str());
#endif
        return notify(input_.token, LALIA_MIC_READY);
      }
      if (state_.capture) {
        if (!gate_.capture) {
          gate_ = state_;
          input_.stream.broke_off();
          if (!ready_apm() || !input_.stream.listen()) return fail_input();
          // A new one was silent until now, but this one was open.
          if (std::exchange(keeps_, false) && !input_.stream.measure())
            return fail_input();
        }
        if (!input_.stream.asleep() && !read_input()) return fail_input();
      }
    }
    const auto room = output_.stream.room();
    if (!room) return fail_output();
    if (*room < samples) return true;
    return render();
  }

  // Takes all that the microphone has, and works on one block of it. The
  // speaker comes next: work on a whole burst would make it run dry. False
  // ends the microphone, a break starts it again.
  bool read_input() {
    const auto readable = input_.stream.waiting();
    if (!readable) return false;
    auto pending = *readable;
    if (pending + waiting_.size() > 12 * samples) return restart_input(kBusy);
    while (pending > 0) {
      const auto part = input_.stream.piece();
      if (!part || part->samples > pending) return false;
      if (!part->sound) return restart_input(kHole);
      press_.reached(press_.block);
      const auto* input = part->sound;
      const auto count = part->samples;
      if (!std::all_of(input, input + count,
                       [](float sample) { return std::isfinite(sample); }))
        return false;
      // Until both have new times, nobody knows how late the echo comes.
      if (input_.stream.measured() && output_.stream.measured())
        waiting_.insert(waiting_.end(), input, input + count);
      else
        press_.dropped += count;
      if (!input_.stream.next()) return false;
      pending -= count;
      input_.stream.runs();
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

  // Match the starts of the latest render and current capture block. Both are
  // 10 ms, so their lengths cancel. Count the unread tail, not the
  // interpolated read index which can lag after uncork.
  void hear_delay(size_t pending) {
    auto microphone = input_.stream.delay_us();
    if (microphone) *microphone += static_cast<int64_t>(pending) * 1000 / 48;
    delay_.hear(output_.stream.delay_us(), microphone);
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
    }
    Stereo media{}, output{};
    if (const auto latency = output_.stream.delay_us())
      playback_frames_ = static_cast<unsigned>(*latency * 48 / 1000);
    bus_.mix(media,
             playback_frames_ + static_cast<unsigned>(lalia_voice_latency()));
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
    if (!output_.stream.write(output)) return fail_output();
    // Also while the microphone is closed: the processor keeps the last of it
    // for the start of the next press.
    if (apm_ && !lalia_apm_render(apm_.get(), reference)) {
      if (gate_.capture) return fail_input();
      apm_.reset();
    }
    // The queue of each person takes a longer standstill for a speaker that
    // sleeps, and lets old sound go (STILL_US).
    const auto now = now_us();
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
    int64_t start = 0, open = -1, block = -1, packet = -1;
    size_t dropped = 0;
    int sent = 0;

    void reached(int64_t& step) {
      if (start && step < 0) step = (now_us() - start) / 1000;
    }
  };

#ifdef _WIN32
  // One worker per join, including any device changes or recoveries.
  const int64_t joined_ = now_us();
  const VoiceLog log_ = voice_log();
  bool strong_heard_ = false;
#endif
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
  VoiceEffects effects_;
  // A choice of the person, or a chosen device that came back, waits for its
  // interruption of the call.
  bool chosen_ = false;
  // The core was told that the chosen microphone is missing.
  bool missed_ = false;
  // The devices are read again to know why the microphone ended.
  bool asked_ = false;
  // The menu says less than what is known.
  bool stale_ = false;
  bool switching_ = false;
  VoiceSigns signs_;
  float loudest_ = 0;
  int64_t barred_ = 0;
  bool read_failed_ = false;
  unsigned playback_frames_ = 0;
  SoundSystem& sound_;
  const std::array<LaliaLine, 2>& lines_;
  LaliaDevice* device_;
  LaliaDeviceState state_{}, route_{}, gate_{};
  Opened<Speaker> output_{sound_.speaker()};
  Opened<Microphone> input_{sound_.microphone()};
  // The speaker is awake and ours, and the core knows it.
  bool plays_ = false;
#ifdef LALIA_VOICE_CHECK
  int64_t traced_ = 0;
  int named_ = 0;
  std::string told_;
#endif
  bool again_ = false, input_ready_ = false;
  // The speaker was lost, and the microphone is open without anybody listening.
  bool keeps_ = false;
  int64_t rendered_ = 0;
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
  uint32_t heard_ = kNoDevice;
  VoiceDevice heard_device_{};
  Press press_;
  // It loads on the first request for Strong and outlives the processors.
  std::unique_ptr<LaliaNoise, decltype(&lalia_noise_destroy)> noise_{
      lalia_noise_create(nullptr, now_us), lalia_noise_destroy};
  std::unique_ptr<LaliaApm, decltype(&lalia_apm_destroy)> apm_{
      nullptr, lalia_apm_destroy};
};
}  // namespace

void voice_run(const std::array<LaliaLine, 2>& lines,
               std::shared_ptr<MediaBus> bus, std::shared_ptr<VoicePanel> panel,
               SoundSystem& sound) {
  Worker(lines, *bus, *panel, sound).run();
  for (const auto& line : lines) line.stop(line.end);
}
