#include "voice_worker.h"

#include <glib.h>
#include <glib/gstdio.h>
#include <opus.h>
#include <poll.h>
#include <pulse/pulseaudio.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iterator>
#include <optional>
#include <thread>
#include <utility>
#include <vector>

#include "../../../backend/voice/apm.h"
#include "../../../backend/voice/device.h"
#include "bell.h"
#include "media_sink.h"
#include "pulse_sound.h"
#include "socket_line.h"
#include "voice_devices.h"

// The linker puts these between the worker and what it calls (--wrap). The
// echo reference must get each accepted block while enabled, the same sound
// in the same order. The microphone must have no gap or turn, except
// where the worker told it of a break. A listener hardly hears a lost block.
namespace {
struct Ledger {
  bool echo = false;
  const bool clock_writes = std::getenv("LALIA_TEST_COLD_SINK");
  gint64 last_write = 0;
  std::optional<std::vector<float>> played;
  size_t told = 0, untold = 0, heard = 0, gaps = 0;
  // What the microphone gave since the last break, and where in it the next
  // block can be. In silence there are many places at first.
  std::vector<float> microphone;
  std::vector<size_t> next;
  bool fresh = true;

  void anew() {
    microphone.clear();
    next.clear();
    fresh = true;
  }
} ledger;

// Sound already on its way when the worker asks for a flush. It arrives
// before the server's answer and must never reach the processor.
constexpr float kOld = 0.123f;
constexpr size_t kOldBlocks = 3;
struct OnTheWay {
  size_t blocks = 0;
  const std::vector<float> block =
      std::vector<float>(LALIA_VOICE_SAMPLES, kOld);
} on_the_way;

// The person has chosen another speaker.
bool applied = false;

// What a test cannot make a sound system do on demand. It comes from below the
// port, as from libpulse itself.
struct Planted {
  enum Break { kDry, kBusy, kUntimed, kHole, kBreaks };
  struct Call {
    pa_stream* stream = nullptr;
    pa_stream_notify_cb_t call = nullptr;
    void* data = nullptr;
    void operator()() const { call(stream, data); }
  } underflow, overflow;

  // The speaker takes nothing from the 21st block with my voice on, until the
  // server says that it ran dry.
  int stall = std::getenv("LALIA_TEST_UNDERRUN") ? 21 : -1;
  // Each break twelve times in the second press.
  const bool breaks = std::getenv("LALIA_TEST_BREAKS");
  int forced = 0, calm = 0, untimed = 0;
  // In the first press the speaker takes nothing for 15 microphone blocks.
  bool late = breaks, hole = false, first = false;
  size_t taken = 0;
  // A microphone that gives 110 ms at once.
  const bool bursts = std::getenv("LALIA_TEST_BURSTS");
  // Blocks of the microphone since the speaker had its turn.
  int worked = 0, worked_most = 0;

  bool stands_still() {
    if (stall == 0) return true;
    if (!late || !first) return false;
    late = taken < 15;
    if (!late) std::fputs("15 blocks before playback\n", stderr);
    return late;
  }
} planted;
}  // namespace

extern "C" {
LaliaApm* __real_lalia_apm_create(bool, bool, bool, float, LaliaNoise*);
bool __real_lalia_apm_pause(LaliaApm*);
void __real_lalia_device_echoes(LaliaDevice*, bool);
void __real_lalia_device_played(LaliaDevice*, const float*);
bool __real_lalia_apm_capture(LaliaApm*, LaliaDelay, const float*, float*);
int __real_pa_stream_peek(pa_stream*, const void**, size_t*);
int __real_pa_stream_drop(pa_stream*);
size_t __real_pa_stream_readable_size(const pa_stream*);
pa_operation* __real_pa_stream_flush(pa_stream*, pa_stream_success_cb_t, void*);
int __real_pa_stream_connect_playback(pa_stream*, const char*,
                                      const pa_buffer_attr*, pa_stream_flags_t,
                                      const pa_cvolume*, pa_stream*);
int __real_pa_stream_write(pa_stream*, const void*, size_t, pa_free_cb_t,
                           int64_t, pa_seek_mode_t);
size_t __real_pa_stream_writable_size(const pa_stream*);
void __real_pa_stream_set_underflow_callback(pa_stream*, pa_stream_notify_cb_t,
                                             void*);
void __real_pa_stream_set_overflow_callback(pa_stream*, pa_stream_notify_cb_t,
                                            void*);
pa_operation* __real_pa_stream_cork(pa_stream*, int, pa_stream_success_cb_t,
                                    void*);
const pa_timing_info* __real_pa_stream_get_timing_info(pa_stream*);
bool __real_lalia_device_capture(LaliaDevice*, const LaliaDeviceState*,
                                 const float*, float, int64_t);

void __wrap_pa_stream_set_underflow_callback(pa_stream* stream,
                                             pa_stream_notify_cb_t call,
                                             void* data) {
  planted.underflow = {stream, call, data};
  __real_pa_stream_set_underflow_callback(
      stream,
      [](pa_stream*, void*) {
        if (planted.stall == 0) {
          planted.stall = -1;
          std::fputs("Pulse underrun\n", stderr);
        }
        planted.underflow();
      },
      nullptr);
}

void __wrap_pa_stream_set_overflow_callback(pa_stream* stream,
                                            pa_stream_notify_cb_t call,
                                            void* data) {
  planted.overflow = {stream, call, data};
  __real_pa_stream_set_overflow_callback(stream, call, data);
}

size_t __wrap_pa_stream_writable_size(const pa_stream* stream) {
  const size_t size = __real_pa_stream_writable_size(stream);
  planted.worked = 0;
  return size != size_t(-1) && planted.stands_still() ? 0 : size;
}

pa_operation* __wrap_pa_stream_cork(pa_stream* stream, int cork,
                                    pa_stream_success_cb_t done, void* data) {
  planted.first = true;
  return __real_pa_stream_cork(stream, cork, done, data);
}

// No number for a while, which is no break.
const pa_timing_info* __wrap_pa_stream_get_timing_info(pa_stream* stream) {
  if (stream == planted.overflow.stream && planted.untimed > 0) {
    --planted.untimed;
    return nullptr;
  }
  return __real_pa_stream_get_timing_info(stream);
}

// One block from the microphone, even while the speaker takes nothing.
bool __wrap_lalia_device_capture(LaliaDevice* device,
                                 const LaliaDeviceState* gate,
                                 const float* input, float sure, int64_t first) {
  if (!__real_lalia_device_capture(device, gate, input, sure, first))
    return false;
  ++planted.taken;
  if (planted.stall > 0) --planted.stall;
  if (planted.breaks && gate->request == 2 && planted.forced < 48 &&
      ++planted.calm == 25) {
    planted.calm = 0;
    switch (++planted.forced % Planted::kBreaks) {
      case Planted::kDry:
        planted.underflow();
        break;
      case Planted::kBusy:
        planted.overflow();
        break;
      case Planted::kUntimed:
        planted.untimed = 11;
        break;
      case Planted::kHole:
        planted.hole = true;
        break;
    }
  }
  return true;
}

LaliaApm* __wrap_lalia_apm_create(bool echo, bool noise, bool gain,
                                  float gain_db, LaliaNoise* strong) {
  ledger.anew();
  return __real_lalia_apm_create(echo, noise, gain, gain_db, strong);
}

void __wrap_lalia_device_echoes(LaliaDevice* device, bool echo) {
  ledger.echo = echo;
  __real_lalia_device_echoes(device, echo);
}

bool __wrap_lalia_apm_pause(LaliaApm* apm) {
  ledger.anew();
  return __real_lalia_apm_pause(apm);
}

// A speaker that is in the list, and that the server does not open.
int __wrap_pa_stream_connect_playback(pa_stream* stream, const char* name,
                                      const pa_buffer_attr* attr,
                                      pa_stream_flags_t flags,
                                      const pa_cvolume* volume,
                                      pa_stream* sync) {
  const char* none = std::getenv("LALIA_TEST_NO_SPEAKER");
  const bool refused = name ? std::strcmp(name, "refused") == 0
                            : none && access(none, F_OK) == 0;
  // A real unplug right before the chosen speaker is opened, on the same
  // connection, after the peer's word to go on.
  if (const char* module = std::getenv("LALIA_TEST_UNPLUG");
      module && applied) {
    auto* op = pa_context_unload_module(pa_stream_get_context(stream),
                                        std::stoul(module), nullptr, nullptr);
    if (op) pa_operation_unref(op);
  }
  const int result = __real_pa_stream_connect_playback(stream, name, attr,
                                                       flags, volume, sync);
  if (!refused) return result;
  std::fputs("Speaker refused\n", stderr);
  return pa_stream_disconnect(stream);
}

int __wrap_pa_stream_write(pa_stream* stream, const void* data, size_t bytes,
                           pa_free_cb_t release, int64_t offset,
                           pa_seek_mode_t seek) {
  if (ledger.played) ++ledger.untold;
  ledger.played.reset();
  if (ledger.echo) {
    const auto* both = static_cast<const float*>(data);
    auto& mono = ledger.played.emplace(bytes / sizeof(float) / 2);
    for (size_t i = 0; i < mono.size(); ++i)
      mono[i] = (both[2 * i] + both[2 * i + 1]) * 0.5f;
  }
  const int status =
      __real_pa_stream_write(stream, data, bytes, release, offset, seek);
  if (status == 0 && ledger.clock_writes) {
    const auto now = g_get_monotonic_time();
    const auto last = std::exchange(ledger.last_write, now);
    if (last && now - last > 100000)
      std::fprintf(stderr,
                   "Pulse writes: %" G_GINT64_FORMAT " %" G_GINT64_FORMAT "\n",
                   last, now);
  }
  if (status < 0) ledger.played.reset();
  return status;
}

void __wrap_lalia_device_played(LaliaDevice* device, const float* render) {
  if (!render) return __real_lalia_device_played(device, nullptr);
  ++ledger.told;
  if (!ledger.played ||
      !std::equal(ledger.played->begin(), ledger.played->end(), render,
                  render + LALIA_VOICE_SAMPLES))
    ++ledger.untold;
  ledger.played.reset();
  __real_lalia_device_played(device, render);
}

pa_operation* __wrap_pa_stream_flush(pa_stream* stream,
                                     pa_stream_success_cb_t done, void* data) {
  static const bool asked = std::getenv("LALIA_TEST_OLD_SOUND");
  if (asked) {
    on_the_way.blocks = kOldBlocks;
    std::fputs("Old sound comes\n", stderr);
  }
  return __real_pa_stream_flush(stream, done, data);
}

size_t __wrap_pa_stream_readable_size(const pa_stream* stream) {
  const size_t size = __real_pa_stream_readable_size(stream);
  if (size == size_t(-1)) return size;
  if (planted.bursts) {
    if (size < 11 * LALIA_VOICE_SAMPLES * sizeof(float)) return 0;
    std::fputs("Pulse burst\n", stderr);
  }
  return size + on_the_way.blocks * on_the_way.block.size() * sizeof(float);
}

int __wrap_pa_stream_drop(pa_stream* stream) {
  if (!on_the_way.blocks) return __real_pa_stream_drop(stream);
  --on_the_way.blocks;
  return 0;
}

int __wrap_pa_stream_peek(pa_stream* stream, const void** data, size_t* bytes) {
  int result = 0;
  if (on_the_way.blocks) {
    *data = on_the_way.block.data();
    *bytes = on_the_way.block.size() * sizeof(float);
  } else {
    result = __real_pa_stream_peek(stream, data, bytes);
  }
  if (result >= 0 && *data) {
    if (std::exchange(planted.hole, false)) {
      *data = nullptr;
      return result;
    }
    const auto* sound = static_cast<const float*>(*data);
    ledger.microphone.insert(ledger.microphone.end(), sound,
                             sound + *bytes / sizeof(float));
  }
  return result;
}

bool __wrap_lalia_apm_capture(LaliaApm* apm, LaliaDelay delay, const float* capture,
                              float* output) {
  constexpr size_t block = LALIA_VOICE_SAMPLES;
  planted.worked_most = std::max(planted.worked_most, ++planted.worked);
  if (std::count(capture, capture + block, kOld))
    std::fputs("Old sound is heard\n", stderr);
  const auto& sound = ledger.microphone;
  if (std::exchange(ledger.fresh, false))
    for (size_t at = 0; at + block <= sound.size(); ++at)
      ledger.next.push_back(at);
  std::vector<size_t> after;
  for (const size_t at : ledger.next)
    if (at + block <= sound.size() &&
        std::equal(capture, capture + block, sound.begin() + at))
      after.push_back(at + block);
  ++ledger.heard;
  if (after.empty()) {
    ++ledger.gaps;
    // Go on from any place, so that one gap counts once.
    for (size_t at = 0; at + block <= sound.size(); ++at)
      if (std::equal(capture, capture + block, sound.begin() + at))
        after.push_back(at + block);
  }
  ledger.next = std::move(after);
  return __real_lalia_apm_capture(apm, delay, capture, output);
}
}

static void tell_ledger() {
  std::fprintf(stderr,
               "Echo reference was told %zu played blocks, %zu wrong or missing; "
               "%zu of the microphone, %zu gaps\n",
               ledger.told, ledger.untold + ledger.played.has_value(),
               ledger.heard, ledger.gaps);
  if (planted.bursts)
    std::fprintf(stderr, "Pulse turns: %d\n", planted.worked_most);
}

// Only the worker thread calls these hooks. Fail the initial enumeration
// or every refresh after Apply, including the single default attempt. "once"
// lets that attempt succeed.
bool fail_device_list() {
  static bool failed = false;
  const char* fails = std::getenv("LALIA_TEST_LIST_FAILURE");
  if (!fails || (!applied && std::getenv("LALIA_TEST_SWITCH"))) return false;
  return !std::exchange(failed, true) || std::strcmp(fails, "once") != 0;
}

// Stands in for the GTK thread and the person: says each new menu, and chooses
// what a line names, "speaker NAME" or "microphone NAME", or "-" for the
// system's. A line waits until the menu has that device.
static bool windowed = false;

static std::string name_of(const VoiceDevices& all, uint32_t index) {
  const auto it = all.find(index);
  return it == all.end() ? "-" : it->second.name;
}

static bool choose(VoicePanel& panel, const VoiceMenu& menu,
                   const std::string& line) {
  const bool speaker = line.rfind("speaker ", 0) == 0;
  const auto name = line.substr(line.find(' ') + 1);
  const auto& all = speaker ? menu.outputs : menu.inputs;
  auto index = kNoDevice;
  for (const auto& item : all)
    if (item.second.name == name) index = item.first;
  if (!menu.generation || (index == kNoDevice && name != "-")) return false;
  return panel.apply(menu.generation, menu.revision,
                     speaker ? index : menu.output,
                     speaker ? menu.input : index);
}

static void window(VoicePanel& panel, int lines) {
  std::string line, last;
  uint64_t generation = 0;
  Bell news;
  panel.tells([&news] { news.ring(); });
  news.ring();  // A menu may have arrived before this thread started.
  struct Until {
    VoicePanel& panel;
    ~Until() { panel.tells(nullptr); }
  } until{panel};
  pollfd both[] = {{news.file(), POLLIN, 0}, {lines, POLLIN, 0}};
  while (poll(both, 2, -1) > 0) {
    news.hear();
    const auto menu = panel.read();
    if (menu.generation) {
      const auto now = "menu " + name_of(menu.outputs, menu.plays) + " " +
                       name_of(menu.inputs, menu.input) +
                       (menu.fallback ? " unavailable" : "") +
                       (menu.missing ? " missing" : "") + "\n";
      if (now != last || menu.generation != generation)
        std::fputs(now.c_str(), stderr);
      generation = menu.generation;
      last = now;
    }
    if (both[1].revents && line.empty()) {
      char letter;
      while (read(lines, &letter, 1) == 1 && letter != '\n') line += letter;
      if (line.empty()) return;
    }
    if (!line.empty() && choose(panel, menu, line)) line.clear();
    // One at a time.
    both[1].events = line.empty() ? POLLIN : 0;
  }
}

// The private server exposes a temporary stereo sink. Go through the
// real Apply path, including its revision check.
void check_menu(VoicePanel& panel) {
  if (windowed) return;
  const auto menu = panel.read();
  if (menu.read_failed) {
    g_assert_true(menu.outputs.empty());
    std::fputs("Device list unavailable\n", stderr);
    return;
  }
  if (!std::getenv("LALIA_TEST_SWITCH")) return;
  if (menu.fallback) {
    g_assert_cmpuint(menu.input, ==, kNoDevice);
    g_assert_cmpuint(menu.output, ==, kNotConnected);
    g_assert_true(menu.outputs.at(menu.plays).name == "check");
    std::fputs("Default restored\n", stderr);
    return;
  }
  const auto current = menu.outputs.find(menu.output);
  if (current != menu.outputs.end() && current->second.name == "choice") return;
  for (const auto& item : menu.outputs) {
    if (item.second.name != "choice") continue;
    g_assert_true(
        panel.apply(menu.generation, menu.revision, item.first, kNoDevice));
    applied = true;
    return;
  }
  g_error("Missing test output");
}

// The two choices row by row, as in the table of voice.md.
static void routes() {
  const VoiceDevice music{"card", "", "Card", true, false, "", true};
  const VoiceDevice call{"card", "", "Card", false, false, "", true};
  const VoiceDevice desk{"desk", "", "Desk", true, false};
  const VoiceDevice laptop{"laptop", "", "Laptop", false, false};
  const VoiceDevice webcam{"webcam", "", "Webcam", false, false};
  const VoiceDevice headset{"headset", "", "Headset", false, false, "", true};
  const VoiceDevice other{"other", "", "Other", false, false, "", true};
  const VoiceSystem all{{{1, desk}, {2, music}},
                        {{3, laptop}, {4, headset}, {5, webcam}, {6, other}},
                        "card",
                        "headset"};
  const auto without = [](VoiceSystem system, const char* name) {
    for (auto* list : {&system.outputs, &system.inputs})
      for (auto it = list->begin(); it != list->end();)
        it = it->second.name == name ? list->erase(it) : std::next(it);
    return system;
  };
  const auto named = [](const VoicePort& port) {
    return std::string(port.name() ? port.name() : "-");
  };
  // Nothing chosen: the system's, and which one that is.
  auto now = voice_route({}, all, {}, {});
  g_assert_true(named(now.output) == "-" && now.default_output == "card");
  g_assert_true(named(now.input) == "-" && now.default_input == "headset");
  g_assert_false(now.other_output || now.other_input || now.missing);
  // One choice without the other.
  now = voice_route({{}, laptop}, all, {}, {});
  g_assert_true(named(now.output) == "-" && named(now.input) == "laptop");
  now = voice_route({desk, {}}, all, {}, {});
  g_assert_true(named(now.output) == "desk" && named(now.input) == "-");
  // The same name in another form and with another number is the same choice.
  auto changed = without(all, "card");
  changed.outputs[9] = call;
  now = voice_route({music, laptop}, changed, {}, {});
  g_assert_true(now.output.index == 9 && !now.output.device.stereo);
  g_assert_false(now.other_output);
  // A speaker that is gone, or that the system refuses as it is now.
  const auto refused = now.output;
  now = voice_route({music, laptop}, without(all, "card"), {}, now);
  g_assert_true(named(now.output) == "-" && now.other_output);
  g_assert_true(named(now.input) == "laptop" && !now.other_input);
  now = voice_route({music, laptop}, changed, refused, now);
  g_assert_true(named(now.output) == "-" && now.other_output);
  now = voice_route({music, laptop}, all, refused, now);
  g_assert_true(now.output.index == 2 && !now.other_output);
  // A microphone that is gone: nothing takes its place.
  now = voice_route({{}, laptop}, without(all, "laptop"), {}, {});
  g_assert_true(now.missing && !now.other_input && named(now.input) == "-");
  auto another = without(all, "laptop");
  another.input = "webcam";
  now = voice_route({{}, laptop}, another, {}, {});
  g_assert_true(now.missing && !now.other_input && named(now.input) == "-");
  // That of a headset: the system's own does, unless it is another headset's.
  now = voice_route({{}, headset}, without(all, "headset"), {}, {});
  g_assert_true(now.missing);
  auto empty = without(all, "headset");
  empty.input = "other";
  now = voice_route({{}, headset}, empty, {}, {});
  g_assert_true(now.missing && !now.other_input);
  empty.input = "laptop";
  now = voice_route({{}, headset}, empty, {}, now);
  g_assert_true(named(now.input) == "laptop" && now.other_input);
  g_assert_false(now.missing);
  // It stays, whatever the system would choose next, until the chosen one is
  // back or it goes away itself.
  empty.input = "other";
  now = voice_route({{}, headset}, empty, {}, now);
  g_assert_true(named(now.input) == "laptop" && now.other_input);
  auto back = voice_route({{}, headset}, all, {}, now);
  g_assert_true(named(back.input) == "headset" && !back.other_input);
  now = voice_route({{}, headset}, without(empty, "laptop"), {}, now);
  g_assert_true(now.missing);
  // The system names none: the first that is no headset's and no monitor.
  auto unnamed = without(all, "headset");
  unnamed.input = "";
  unnamed.inputs[1] = {"desk", "", "Monitor", true, true};
  unnamed.inputs[2] = other;
  now = voice_route({{}, headset}, unnamed, {}, {});
  g_assert_true(now.input.index == 3 && now.other_input && !now.missing);
  now = voice_route({{}, headset},
                    without(without(unnamed, "laptop"), "webcam"), {}, {});
  g_assert_true(now.missing && !now.other_input);
  g_assert_true(
      voice_route({{}, webcam}, without(unnamed, "webcam"), {}, {}).missing);
  // What a speaker plays is no microphone, also under the chosen name.
  auto monitor = without(all, "laptop");
  monitor.inputs[3] = {"laptop", "", "Monitor", true, true};
  g_assert_true(voice_route({{}, laptop}, monitor, {}, {}).missing);
}

// Apply is bound to the list on the screen. Two ports can have the same Pulse
// index, name and capability, so a crossing Apply must never be taken.
static bool chose(const std::optional<VoiceDevice>& device, const char* name) {
  return device && device->name == name;
}

static void choices() {
  VoicePanel panel;
  VoiceMenu menu;
  menu.generation = 3;
  menu.output = 5;
  menu.outputs[5] = {"card", "speaker", "Built in", false, false};
  menu.outputs[6] = {"usb", "headset", "USB", true, false};
  menu.inputs[7] = {"mic", "front", "Front", false, false};
  menu.inputs[8] = {"monitor", "", "Monitor", true, true};
  panel.publish(menu);
  const auto revision = panel.read().revision;
  g_assert_false(panel.apply(2, revision, 6, 7));
  g_assert_false(panel.apply(3, revision, 6, 8));
  g_assert_true(panel.apply(3, revision, 6, 7));
  g_assert_false(panel.apply(3, revision, 6, 7));
  menu.outputs[6].port = "speaker";
  panel.publish(menu);
  VoiceChoice wanted;
  g_assert_true(panel.take(wanted));
  g_assert_true(chose(wanted.output, "usb") && chose(wanted.input, "mic"));
  menu.inputs[7].port = "rear";
  menu.output = 6;
  menu.input = 7;
  panel.publish(menu);
  g_assert_false(panel.apply(3, revision, 5, 7));
  // Only what was changed is a choice, here the speaker, then the microphone.
  g_assert_true(panel.apply(3, panel.read().revision, 5, 7));
  g_assert_true(panel.take(wanted));
  g_assert_true(chose(wanted.output, "card") && chose(wanted.input, "mic"));
  menu.output = 5;
  panel.publish(menu);
  g_assert_true(panel.apply(3, panel.read().revision, 5, kNoDevice));
  // It holds when the route closes meanwhile, and for the next call.
  panel.publish({});
  g_assert_true(panel.take(wanted));
  g_assert_true(chose(wanted.output, "card") && !wanted.input);
  g_assert_false(panel.take(wanted));
  g_assert_true(chose(wanted.output, "card") && !wanted.input);
  // A chosen speaker that is gone is not forgotten for another microphone.
  menu.output = kNotConnected;
  menu.input = kNoDevice;
  panel.publish(menu);
  g_assert_true(panel.apply(3, panel.read().revision, kNotConnected, 7));
  g_assert_true(panel.take(wanted));
  g_assert_true(chose(wanted.output, "card") && chose(wanted.input, "mic"));
  menu.input = 7;
  panel.publish(menu);
  g_assert_true(
      panel.apply(3, panel.read().revision, kNotConnected, kNoDevice));
  g_assert_true(panel.take(wanted));
  menu.output = 5;
  // What takes the place of a chosen one shows, and that is no choice.
  menu.input = kNotConnected;
  panel.publish(menu);
  g_assert_true(panel.apply(3, panel.read().revision, 6, kNotConnected));
  g_assert_true(panel.take(wanted));
  g_assert_true(chose(wanted.output, "usb") && !wanted.input);
  // Back to the system's own, for the speaker too.
  menu.output = 6;
  panel.publish(menu);
  g_assert_true(
      panel.apply(3, panel.read().revision, kNoDevice, kNotConnected));
  g_assert_true(panel.take(wanted));
  g_assert_false(wanted.output || wanted.input);
  menu.output = 5;
  menu.input = 7;
  // The switches wake the worker, but choose no device. They are shown once
  // the worker follows, and the list of devices is still the same one.
  panel.publish(menu);
  const auto shown = panel.read();
  g_assert_true((VoiceEffects{} == VoiceEffects{false, true, true, true}));
  const VoiceEffects quiet{false, true, true, false};
  panel.choose(quiet);
  g_assert_false(panel.take(wanted));
  g_assert_true(panel.chosen() == quiet);
  g_assert_true(panel.read().effects == VoiceEffects{});
  panel.show(quiet);
  g_assert_true(panel.read().effects == quiet);
  g_assert_cmpuint(panel.read().revision, ==, shown.revision);
  panel.await_effects();
  g_assert_false(panel.chosen().wants_strong());
  const auto attempt = panel.chosen().attempt;
  panel.choose({false, true, true, false, false});
  panel.retry_strong();
  g_assert_true(panel.chosen().noise);
  g_assert_false(panel.chosen().wants_strong());
  g_assert_cmpuint(panel.chosen().attempt, ==, attempt);
  panel.choose(quiet);
  g_assert_true(panel.chosen().wants_strong());
  panel.choose(quiet);
  g_assert_cmpuint(panel.chosen().attempt, ==, attempt + 1);
  panel.retry_strong();
  g_assert_cmpuint(panel.chosen().attempt, ==, attempt + 2);
  g_assert_true(panel.chosen() == quiet);
  g_assert_cmpuint(panel.read().revision, ==, shown.revision);
}

static void unreadable_settings(const char* file, VoiceMenu menu) {
  // A loop gives a read error even as root, in a folder where replacement
  // would succeed. Neither save may replace the unreadable entry.
  g_assert_cmpint(symlink(file, file), ==, 0);
  VoicePanel panel;
  panel.recall(file);
  panel.publish(menu);
  g_assert_true(panel.apply(1, panel.read().revision, kNoDevice, 4));
  g_assert_true(g_file_test(file, G_FILE_TEST_IS_SYMLINK));
  // A missing target gives the same read error as a first save.
  g_assert_cmpint(g_unlink(file), ==, 0);
  g_assert_cmpint(symlink("absent", file), ==, 0);
  panel.learned("near", 7);
  panel.write_down(file);
  g_assert_true(g_file_test(file, G_FILE_TEST_IS_SYMLINK));
  g_assert_cmpint(g_unlink(file), ==, 0);

  // On the next join only the unsaved side wins over the file. Changing
  // the other side later saves both.
  g_assert_true(g_file_set_contents(
      file, "[speaker]\nname=card\n[microphone]\nname=laptop\n", -1, nullptr));
  VoiceChoice wanted;
  g_assert_true(panel.take(wanted));
  panel.recall(file);
  g_assert_false(panel.take(wanted));
  g_assert_true(chose(wanted.output, "card"));
  g_assert_true(chose(wanted.input, "headset"));
  menu.output = 1;
  menu.input = 4;
  panel.publish(menu);
  g_assert_true(panel.apply(1, panel.read().revision, 2, 4));
  VoicePanel next;
  next.recall(file);
  next.take(wanted);
  g_assert_true(chose(wanted.output, "usb = [x]"));
  g_assert_true(wanted.input && wanted.input->headset);
  // After a successful save both sides follow the file again.
  g_assert_true(g_file_set_contents(file, "[gain]\nnear=7\n", -1, nullptr));
  panel.recall(file);
  panel.take(wanted);
  g_assert_false(wanted.output || wanted.input);
}

static void private_settings(const char* file) {
  GStatBuf info;
  g_assert_cmpint(g_stat(file, &info), ==, 0);
  g_assert_cmpuint(info.st_mode & 0777, ==, 0600);
}

static void other_settings(const char* file, VoiceMenu menu) {
  g_assert_true(g_file_set_contents(
      file,
      "# old file\n[speaker]\nname=old\nname=card\n# keep this\nextra=左\n"
      "[microphone]\nname=laptop\nlabel[fr]=Casque\nfuture=右\n"
      "[other]\nnote[fr]=café\n[gain]\nold=12\n",
      -1, nullptr));
  g_assert_cmpint(g_chmod(file, 0600), ==, 0);
  VoicePanel panel;
  panel.recall(file);
  menu.output = 1;
  menu.input = 3;
  menu.inputs[4].name = "耳 = [x]";
  menu.inputs[4].label = "Écouteurs";
  panel.publish(menu);
  const auto mask = umask(0022);
  g_assert_true(panel.apply(1, panel.read().revision, 2, 4));
  umask(mask);
  private_settings(file);
  VoiceChoice wanted;
  g_assert_true(panel.take(wanted));
  VoicePanel next;
  next.recall(file);
  next.take(wanted);
  g_assert_true(chose(wanted.input, "耳 = [x]"));
  g_assert_true(wanted.input->label == "Écouteurs" && wanted.input->headset);

  menu.output = 2;
  menu.input = 4;
  panel.publish(menu);
  g_assert_true(panel.apply(1, panel.read().revision, kNoDevice, kNoDevice));
  panel.learned("near", 7);
  panel.write_down(file);
  next.recall(file);
  next.take(wanted);
  g_assert_false(wanted.output || wanted.input);
  g_autofree char* contents = nullptr;
  g_assert_true(g_file_get_contents(file, &contents, nullptr, nullptr));
  g_assert_nonnull(std::strstr(contents, "extra=左"));
  g_assert_nonnull(std::strstr(contents, "future=右"));
  g_assert_nonnull(std::strstr(contents, "label[fr]=Casque"));
  g_assert_nonnull(std::strstr(contents, "note[fr]=café"));
  g_assert_nonnull(std::strstr(contents, "# old file"));
  g_assert_nonnull(std::strstr(contents, "# keep this"));
  g_assert_nonnull(std::strstr(contents, "old=12"));
  g_assert_nonnull(std::strstr(contents, "near=7"));
  for (const char* key : {"\nname=", "\nlabel=", "\nheadset="})
    g_assert_null(std::strstr(contents, key));
  private_settings(file);
}

// What was learned of a microphone comes back after a start of the app.
static void gains() {
  g_autofree char* folder = g_dir_make_tmp("lalia-XXXXXX", nullptr);
  g_assert_nonnull(folder);
  g_autofree char* inner = g_build_filename(folder, "état", nullptr);
  g_autofree char* file = g_build_filename(inner, "microphones", nullptr);
  const std::string odd = "alsa_input.a=b [c] \xc3\xa9";
  {
    VoicePanel panel;
    panel.remember(file);
    g_assert_false(panel.gain(odd).has_value());
    panel.write_down(file);
    g_assert_false(g_file_test(file, G_FILE_TEST_EXISTS));
    panel.learned(odd, 21.5f);
    panel.learned("far", 48);
    panel.learned("far", NAN);
    const auto mask = umask(0022);
    panel.write_down(file);
    umask(mask);
    private_settings(file);
    GStatBuf info;
    g_assert_cmpint(g_stat(inner, &info), ==, 0);
    g_assert_cmpuint(info.st_mode & 0777, ==, 0700);
  }
  {
    VoicePanel other;
    other.learned("near", 3);
    other.write_down(file);
  }
  VoicePanel panel;
  panel.remember(file);
  g_assert_true(panel.gain(odd) == 21.5f);
  g_assert_true(panel.gain("far") == LALIA_VOICE_MOST_GAIN_DB);
  g_assert_true(panel.gain("near") == 3.f);
  g_assert_false(panel.gain("unknown").has_value());
  g_assert_true(g_file_set_contents(
      file, "[gain]\nwords=loud\nhuge=900\nless=-4\nnone=nan\nfine=12\n", -1,
      nullptr));
  VoicePanel spoiled;
  spoiled.remember(file);
  for (const char* source : {"words", "huge", "less", "none"})
    g_assert_false(spoiled.gain(source).has_value());
  g_assert_true(spoiled.gain("fine") == 12.f);
  g_assert_true(g_file_set_contents(file, "\xff no list", -1, nullptr));
  VoicePanel broken;
  broken.remember(file);
  g_assert_false(broken.gain("fine").has_value());
  // The two choices are in the same file, and nothing there disturbs another.
  VoiceMenu menu;
  menu.generation = 1;
  menu.outputs[1] = {"card", "", "Card", true, false};
  menu.outputs[2] = {"usb = [x]", "", "", true, false};
  menu.inputs[3] = {"laptop", "p", "Laptop", false, false, "Built in"};
  menu.inputs[4] = {"headset", "", "Headset", false, false, "", true};
  const auto saved = [&file] {
    VoicePanel next;
    next.recall(file);
    VoiceChoice wanted;
    g_assert_false(next.take(wanted));
    return wanted;
  };
  VoicePanel mine, theirs;
  VoiceChoice wanted;
  mine.recall(file);
  theirs.recall(file);
  g_assert_false(saved().output || saved().input);
  // Out of bytes that are no list a new one is made.
  mine.learned("near", 5);
  mine.write_down(file);
  broken.remember(file);
  g_assert_true(broken.gain("near") == 5.f);
  mine.publish(menu);
  g_assert_true(mine.apply(1, mine.read().revision, kNoDevice, 3));
  g_assert_true(!saved().output && saved().input->name == "laptop");
  g_assert_true(saved().input->title() == "Laptop · Built in");
  g_assert_false(saved().input->headset);
  // Another window that chooses only a speaker leaves the microphone.
  theirs.publish(menu);
  g_assert_true(theirs.apply(1, theirs.read().revision, 2, kNoDevice));
  g_assert_true(saved().output->name == "usb = [x]");
  g_assert_true(saved().input->name == "laptop");
  // Neither changes the call of the other, and both know it at the next one.
  mine.take(wanted);
  g_assert_true(!wanted.output && wanted.input);
  mine.recall(file);
  mine.take(wanted);
  g_assert_true(wanted.output && wanted.input);
  // The way back to the system's own.
  menu.output = 2;
  menu.input = 3;
  mine.publish(menu);
  g_assert_true(mine.apply(1, mine.read().revision, kNoDevice, 4));
  g_assert_true(!saved().output && saved().input->headset);
  VoicePanel gain;
  gain.remember(file);
  g_assert_true(gain.gain("near") == 5.f);
  g_assert_cmpint(g_unlink(file), ==, 0);
  menu.output = menu.input = kNoDevice;
  unreadable_settings(file, menu);
  other_settings(file, menu);
  // What cannot be saved holds in its window all the same.
  g_unlink(file);
  g_rmdir(inner);
  g_assert_true(g_file_set_contents(inner, "no folder", -1, nullptr));
  mine.take(wanted);
  menu.output = kNoDevice;
  menu.input = 4;
  mine.publish(menu);
  g_assert_true(mine.apply(1, mine.read().revision, 1, 4));
  mine.recall(file);
  mine.take(wanted);
  g_assert_true(wanted.output->name == "card" && !wanted.input);
  g_unlink(inner);
  g_rmdir(folder);
}

// The renderer may not start between the first and last paused player,
// even if another player has already finished a seek. A cancelled switch
// must also wake the player, this time to use standalone output.
static void handoff() {
  gst_init(nullptr, nullptr);
  using Route = MediaBus::Route;
  using Start = PlayerTrack::Start;
  int woken = 0;
  auto bus = std::make_shared<MediaBus>([&woken] { ++woken; });
  g_autoptr(GstBus) messages = gst_bus_new();
  PlayerTrack a(bus, messages), b(bus, messages);
  g_assert_true(a.start(false) == Start::Permitted);
  g_assert_true(b.start(false) == Start::Permitted);
  bus->route(Route::Handoff);
  a.stopped();
  g_assert_cmpint(woken, ==, 1);
  g_assert_false(bus->ready());
  g_assert_true(a.start(true) == Start::Wait);
  b.stopped();
  g_assert_true(bus->ready());
  g_assert_cmpint(woken, ==, 2);
  g_assert_true(a.start(true) == Start::Wait);
  gst_bus_set_flushing(messages, TRUE);
  gst_bus_set_flushing(messages, FALSE);
  bus->route(Route::Mixed);
  g_autoptr(GstMessage) live = gst_bus_pop(messages);
  g_assert_nonnull(live);
  g_assert_true(a.start(true) == Start::Permitted);
  g_assert_true(b.start(false) == Start::Reroute);
  // A write that loses a race with stop must consume the segment without
  // queuing it. Use the real sink's stopped ring and device callbacks.
  g_autoptr(GstElement) output = a.sink();
  g_assert_true(gst_element_set_state(output, GST_STATE_READY) ==
                GST_STATE_CHANGE_SUCCESS);
  auto* sink = GST_AUDIO_SINK(output);
  auto* ops = GST_AUDIO_SINK_GET_CLASS(sink);
  float segment[480][2]{};
  g_assert_cmpint(ops->write(sink, segment, sizeof(segment)), ==,
                  sizeof(segment));
  g_assert_cmpuint(ops->delay(sink), ==, 0);
  gst_element_set_state(output, GST_STATE_NULL);
  // A running ring gives the mixer one block. The worker has already
  // included the mixer latency in the delay it passes to the bus.
  GstAudioRingBuffer ring{};
  ring.state = GST_AUDIO_RING_BUFFER_STATE_STARTED;
  segment[0][1] = 0.25f;
  g_assert_cmpint(a.write(&ring, segment, sizeof(segment)), ==, sizeof(segment));
  float mixed[480][2]{};
  bus->mix(mixed, 123);
  g_assert_cmpfloat(mixed[0][1], ==, 0.25f);
  g_assert_cmpuint(a.delay(), ==, 480 + 123);
  bus->mix(mixed, 123);
  g_assert_cmpuint(a.delay(), ==, 123);
  bus->route(Route::Standalone);
  g_assert_true(b.start(false) == Start::Permitted);
  bus->route(Route::Handoff);
  g_assert_true(a.start(false) == Start::Wait);
  gst_bus_set_flushing(messages, TRUE);
  gst_bus_set_flushing(messages, FALSE);
  bus->route(Route::Standalone);
  g_autoptr(GstMessage) cancelled = gst_bus_pop(messages);
  g_assert_nonnull(cancelled);
  g_assert_true(a.start(false) == Start::Permitted);
  g_assert_true(b.start(true) == Start::Reroute);
  b.stopped();
  g_assert_cmpint(woken, ==, 2);
}

// tool/linux-voice.py supplies a private server and the two socket pairs.
static void run(int control, int media,
                const std::shared_ptr<VoicePanel>& panel) {
  const std::array<LaliaLine, 2> lines{SocketLine::open(dup(control)),
                                       SocketLine::open(dup(media))};
  voice_run(lines, std::make_shared<MediaBus>(nullptr), panel, *pulse_sound());
  for (const auto& line : lines) line.drop(line.end);
}

int main(int argc, char** argv) {
  if (argc == 2 && std::strcmp(argv[1], "--handoff") == 0) {
    routes();
    choices();
    gains();
    handoff();
    std::puts("# pass 1");
    return 0;
  }
  if (argc == 1 || (argc == 3 && std::strcmp(argv[1], "--effects") == 0) ||
      (argc == 4 && std::strcmp(argv[1], "--again") == 0)) {
    auto panel = std::make_shared<VoicePanel>();
    // Off by default, and on only where the echo is measured.
    if (std::getenv("LALIA_TEST_ECHO")) panel->choose({true, true, true, true});
    // The round about the gain. The noise suppression would take the first
    // seconds of its quiet, invented voice for noise.
    if (argc == 4) panel->choose({false, false, true, true});
    // Stands in for the GTK thread: '1' and '0' for each of the four.
    std::thread window;
    if (argc == 3) {
      window = std::thread([panel, fd = std::atoi(argv[2])] {
        char on[4];
        while (read(fd, on, 4) == 4)
          panel->choose(
              {on[0] == '1', on[1] == '1', on[2] == '1', on[3] == '1'});
      });
    }
    run(STDIN_FILENO, STDOUT_FILENO, panel);
    if (window.joinable()) window.join();
    // The next join of the same window.
    if (argc == 4) run(std::atoi(argv[2]), std::atoi(argv[3]), panel);
    if (const char* file = std::getenv("LALIA_TEST_GAINS"))
      panel->write_down(file);
    tell_ledger();
    return 0;
  }
  if (argc == 5 && std::strcmp(argv[1], "--window") == 0) {
    auto panel = std::make_shared<VoicePanel>();
    windowed = true;
    const char* file = std::getenv("LALIA_TEST_CHOICE");
    if (file) panel->recall(file);
    std::thread person(
        [panel, lines = std::atoi(argv[2])] { window(*panel, lines); });
    run(STDIN_FILENO, STDOUT_FILENO, panel);
    // The next join of the same window has a worker of its own.
    run(std::atoi(argv[3]), std::atoi(argv[4]), panel);
    person.join();
    return 0;
  }
  if (argc != 2 || std::strcmp(argv[1], "--decode") != 0) return 1;
  // Measure returned echo as heard after the network codec.
  int error;
  auto* decoder = opus_decoder_create(48000, 1, &error);
  if (!decoder) return 1;
  unsigned char packet[80];
  opus_int16 pcm[960];
  while (std::fread(packet, sizeof(packet), 1, stdin)) {
    if (opus_decode(decoder, packet, sizeof(packet), pcm, 960, 0) != 960 ||
        std::fwrite(pcm, sizeof(pcm), 1, stdout) != 1)
      return 1;
  }
  opus_decoder_destroy(decoder);
  return std::ferror(stdin) != 0;
}
