// A made Matroska pad and a reader held inside a lookup. No clock, file,
// decoder of pictures, GL context or Flutter engine is needed.
#include "subtitles.h"

#include <gst/video/video.h>

#include <future>

namespace {
using namespace subtitles;
std::promise<void> entered, release;
std::promise<void> drawing, resume;

bool lookup(uint64_t session, uint32_t film, uint64_t track, uint64_t place,
            void* state, LaliaSubtitleTrack mark, LaliaSubtitleLine line) {
  g_assert_cmpuint(session, ==, 32);
  g_assert_cmpuint(film, ==, 17);
  if (!track) {
    mark(state, 3, 90, false, true, false, false);  // Wrong UID.
    mark(state, 3, 91, true, false, true, true);
  } else {
    g_assert_cmpuint(track, ==, 3);
    if (place == 2 * GST_SECOND) {
      drawing.set_value();
      resume.get_future().wait();
    }
    if (place == 9 * GST_SECOND) {
      entered.set_value();
      release.get_future().wait();
    }
    const uint8_t bytes[] = "Already here";
    line(state, 0, 10 * GST_SECOND, bytes, sizeof(bytes) - 1);
  }
  return true;
}

struct Screen final : PlayerScreen {
  int64_t id() override { return 1; }
  bool show(GstSample*) override { g_assert_not_reached(); }
  int64_t subtitle_id() override { return 2; }
  int width = 0;
  std::function<void()> late;
  bool subtitle(GstSample* sample, std::function<void()> failed) override {
    width = 0;
    if (sample) {
      GstVideoInfo info;
      g_assert_true(gst_video_info_from_caps(&info, gst_sample_get_caps(sample)));
      width = info.width;
      late = std::move(failed);
    }
    return true;
  }
};

struct System final : PlayerSystem {
  int failures = 0;
  std::unique_ptr<PlayerScreen> screen() override { g_assert_not_reached(); }
  std::unique_ptr<FilmStream> take(int64_t, int64_t) override {
    g_assert_not_reached();
  }
  void hold(bool) override { g_assert_not_reached(); }
  bool tell(PlayerMap event) override {
    g_assert_true(std::get<std::string>(event.at("event")) == "subtitle_failed");
    g_assert_cmpint(std::get<int64_t>(event.at("serial")), ==, 4);
    ++failures;
    return true;
  }
};
}  // namespace

int main(int argc, char** argv) {
  gst_init(nullptr, nullptr);
  g_assert_cmpint(argc, ==, 2);
  g_autoptr(GstPad) pad = gst_pad_new("subtitle_0", GST_PAD_SRC);
  g_assert_true(gst_pad_set_active(pad, TRUE));
  gst_pad_push_event(pad, gst_event_new_stream_start("made/003:091"));
  g_autoptr(GstCaps) caps = gst_caps_new_empty_simple("application/x-subtitle-unknown");
  gst_pad_push_event(pad, gst_event_new_caps(caps));
  g_autoptr(GstBus) bus = gst_bus_new();
  System system;
  Screen screen;
  std::promise<void> freed;
  {
    Layer layer;
    layer.found(pad, caps);
    auto deliver = [&] {
      g_autoptr(GstMessage) message = gst_bus_timed_pop(bus, GST_CLOCK_TIME_NONE);
      g_assert_true(gst_message_has_name(message, "lalia-subtitles"));
      layer.deliver(screen, system, 1);
    };
    g_autofree char* folder = g_canonicalize_filename(argv[1], nullptr);
    auto fonts = std::shared_ptr<Fonts>(new Fonts, [&](Fonts* fonts) {
      delete fonts;
      freed.set_value();
    });
    fonts->fallback = std::string(folder) + "/DejaVuSans.ttf";
    layer.picture(GST_SECOND, false, screen);
    bool ready = false;
    layer.start(bus, {32, 17, lookup, std::move(fonts)}, 12000,
                [&](const char* error, PlayerMap reply) {
      g_assert_null(error);
      g_assert_cmpint(std::get<int64_t>(reply.at("subtitle_texture")), ==, 2);
      g_assert_true(std::get<bool>(reply.at("subtitle_1_forced")));
      g_assert_true(std::get<bool>(reply.at("subtitle_1_commentary")));
      g_assert_false(std::get<bool>(reply.at("subtitle_1_hearing")));
      g_assert_true(std::get<std::string>(reply.at("subtitle_1_format")) == "WebVTT");
      ready = true;
    });
    deliver();
    g_assert_true(ready);
    g_assert_true(layer.choose({1, 640, 360, 100, 1}, screen));
    deliver();
    g_assert_cmpint(screen.width, ==, 640);
    g_assert_true(layer.choose({0, 640, 360, 100, 2}, screen));
    g_assert_cmpint(screen.width, ==, 0);
    screen.late();
    layer.picture(2 * GST_SECOND, true, screen);
    g_assert_true(layer.choose({1, 320, 180, 100, 3}, screen));
    drawing.get_future().wait();
    g_assert_true(layer.choose({1, 320, 180, 100, 4}, screen));
    resume.set_value();
    deliver();
    g_assert_cmpint(screen.width, ==, 320);
    screen.late();
    deliver();
    g_assert_cmpint(system.failures, ==, 1);
    g_assert_cmpint(screen.width, ==, 0);
    layer.picture(9 * GST_SECOND, true, screen);
    g_assert_true(layer.choose({1, 320, 180, 100, 5}, screen));
    entered.get_future().wait();
    layer.picture(11 * GST_SECOND, true, screen);
    layer.close();
  }
  release.set_value();
  freed.get_future().wait();
  g_assert_false(gst_bus_have_pending(bus));
  gst_pad_set_active(pad, FALSE);
  g_print("Subtitle layer passed\n");
}
