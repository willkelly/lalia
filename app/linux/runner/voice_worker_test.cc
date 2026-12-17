#include "voice_worker.h"

#include <opus.h>
#include <unistd.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>

#include "media_bus.h"
#include "voice_devices.h"

// Only the worker thread calls these hooks. Fail the initial enumeration
// or every refresh after Apply, including the single default attempt.
static bool applied = false;
bool fail_device_list() {
  return std::getenv("LALIA_TEST_LIST_FAILURE") &&
         (applied || !std::getenv("LALIA_TEST_SWITCH"));
}

// The private server exposes a temporary stereo sink. Go through the
// real Apply path, including its eventfd and revision check.
void check_menu(VoicePanel& panel) {
  const auto menu = panel.read();
  if (menu.read_failed) {
    g_assert_true(menu.outputs.empty());
    std::fputs("Device list unavailable\n", stderr);
    return;
  }
  if (!std::getenv("LALIA_TEST_SWITCH")) return;
  if (menu.fallback) {
    g_assert_false(menu.headphones);
    g_assert_cmpuint(menu.input, ==, PA_INVALID_INDEX);
    g_assert_true(menu.outputs.at(menu.output).name == "check");
    std::fputs("Default restored\n", stderr);
    return;
  }
  for (const auto& item : menu.outputs) {
    if (item.second.name != "choice") continue;
    g_assert_true(panel.apply(menu.generation, menu.revision, item.first,
                              PA_INVALID_INDEX, true));
    applied = true;
    return;
  }
  g_error("Missing test output");
}

// Two ports can have the same Pulse index, name and capability. Even a
// crossing Apply must never carry headphone consent across that change.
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
  g_assert_false(panel.apply(2, revision, 6, 7, true));
  g_assert_false(panel.apply(3, revision, 5, 7, true));
  g_assert_false(panel.apply(3, revision, 6, 8, true));
  g_assert_true(panel.apply(3, revision, 6, 7, true));
  g_assert_false(panel.apply(3, revision, 6, 7, false));
  menu.outputs[6].port = "speaker";
  panel.publish(menu);
  VoiceSelection selection;
  g_assert_true(panel.take(selection));
  g_assert_false(selection.output.matches(menu.outputs));
  g_assert_true(selection.input.matches(menu.inputs));
  menu.inputs[7].port = "rear";
  g_assert_false(selection.input.matches(menu.inputs));
  panel.publish(menu);
  g_assert_false(panel.apply(3, revision, 6, 7, true));
  g_assert_true(panel.apply(3, panel.read().revision, 5, 7, false));
  panel.publish({});
  g_assert_false(panel.take(selection));
}

// The renderer may not start between the first and last paused player,
// even if another player has already finished a seek. A cancelled switch
// must also wake the player, this time to use standalone output.
static void handoff() {
  gst_init(nullptr, nullptr);
  using Route = MediaBus::Route;
  using Start = MediaTrack::Start;
  auto bus = std::make_shared<MediaBus>();
  g_autoptr(GstBus) messages = gst_bus_new();
  MediaTrack a(bus, messages), b(bus, messages);
  g_assert_true(a.start(false) == Start::Permitted);
  g_assert_true(b.start(false) == Start::Permitted);
  bus->route(Route::Handoff);
  a.stopped();
  g_assert_false(bus->ready());
  g_assert_true(a.start(true) == Start::Wait);
  b.stopped();
  g_assert_true(bus->ready());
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
}

// tool/linux-voice.py supplies a private server and the two socket pairs.
int main(int argc, char** argv) {
  if (argc == 2 && std::strcmp(argv[1], "--handoff") == 0) {
    choices();
    handoff();
    return 0;
  }
  if (argc == 1) {
    voice_run(STDIN_FILENO, STDOUT_FILENO, std::make_shared<MediaBus>(),
              std::make_shared<VoicePanel>());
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
