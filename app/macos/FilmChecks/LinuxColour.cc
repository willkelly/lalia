// The Linux player's own paused RGBA picture, before Flutter. Only
// coreelements, isomp4, libav, videoconvertscale and app are needed.
#include <gst/video/video.h>

#include "../../linux/runner/media_bus.h"
#include "../../player/player.h"
#include "Bars.h"

#ifndef LALIA_GST_PLUGINS
#error "Use the private video-only registry"
#endif

namespace {
struct Screen final : PlayerScreen {
  int64_t id() override { return 1; }
  bool show(GstSample* sample) override {
    if (!sample) return true;
    GstVideoInfo info;
    GstVideoFrame frame{};
    if (!gst_video_info_from_caps(&info, gst_sample_get_caps(sample)) ||
        GST_VIDEO_INFO_FORMAT(&info) != GST_VIDEO_FORMAT_RGBA ||
        info.width != 512 || info.height != 256 ||
        !gst_video_frame_map(&frame, &info, gst_sample_get_buffer(sample), GST_MAP_READ))
      return false;
    const int stride = GST_VIDEO_FRAME_PLANE_STRIDE(&frame, 0);
    if (stride >= 4 * info.width) {
      std::printf("screen=%s\n", gst_video_format_to_string(GST_VIDEO_INFO_FORMAT(&info)));
      print_bars(static_cast<const uint8_t*>(frame.data[0]), stride, false);
    }
    gst_video_frame_unmap(&frame);
    return stride >= 4 * info.width;
  }
};

struct System final : PlayerSystem {
  std::unique_ptr<PlayerScreen> screen() override { return std::make_unique<Screen>(); }
  bool tell(PlayerMap) override { return true; }
  void hold(bool) override {}
  std::unique_ptr<FilmStream> take(int64_t, int64_t) override { return nullptr; }
};
}  // namespace

int main(int argc, char** argv) {
  if (argc != 3 || !init_player(argv[1]) ||
      gst_element_factory_find("pulsesink") || gst_element_factory_find("autoaudiosink"))
    return 1;
  System system;
  auto bus = std::make_shared<MediaBus>([] {});
  bus->route(MediaBus::Route::Mixed);
  auto players = make_players(system, bus);
  listen_to_players(*players, true);
  bool done = false, ok = false;
  call_players(*players, "open",
               {{"player", int64_t{1}}, {"revision", int64_t{0}},
                {"path", std::string(argv[2])}},
               [&](const char* error, PlayerMap reply) {
                 if (error) std::fprintf(stderr, "open: %s\n", error);
                 ok = !error && std::get<std::string>(reply.at("audio")) == "none";
                 done = true;
               });
  while (!done) g_main_context_iteration(nullptr, TRUE);
  return ok ? 0 : 1;
}
