// Headless synthetic MP4s. Consume the audio track without an audio device.
#include "../../player/video_limits.h"

#include <gst/app/gstappsink.h>

#include <atomic>
#include <string>

#include "video_frame.h"

namespace {
void film(const char* file, int initial, bool refuse) {
  // Like the player's multiqueue, allow a longer audio track to queue
  // while the video decoder needs EOS to flush a short control clip.
  const std::string description =
      std::string("filesrc name=file ! qtdemux name=demux "
                  "queue name=audio max-size-time=0 ! fakesink sync=false "
                  "queue name=encoded max-size-time=0 ! avdec_h264 max-threads=2") +
      video::limits() + " ! appsink name=frames sync=false max-buffers=1";
  g_autoptr(GError) error = nullptr;
  g_autoptr(GstElement) pipe = gst_parse_launch(description.c_str(), &error);
  g_assert_no_error(error);
  g_autoptr(GstBus) bus = gst_element_get_bus(pipe);
  g_autoptr(GstElement) input = gst_bin_get_by_name(GST_BIN(pipe), "file");
  g_object_set(input, "location", file, nullptr);
  g_autoptr(GstElement) demux = gst_bin_get_by_name(GST_BIN(pipe), "demux");
  struct Tracks {
    GstElement* pipe;
    int width = 0;
    bool audio = false;
  } tracks{pipe};
  auto link = [](GstElement*, GstPad* pad, Tracks* tracks) {
    g_autoptr(GstCaps) caps = gst_pad_get_current_caps(pad);
    const auto* format = gst_caps_get_structure(caps, 0);
    const bool video = gst_structure_has_name(format, "video/x-h264");
    if (video) {
      g_assert_true(gst_structure_get_int(format, "width", &tracks->width));
      int height = 0;
      g_assert_true(gst_structure_get_int(format, "height", &height));
      g_assert_cmpint(height, ==, 16);
      if (!video::accept_dimensions(tracks->pipe, caps)) return;
    } else {
      g_assert_true(gst_structure_has_name(format, "audio/mpeg"));
      tracks->audio = true;
    }
    g_autoptr(GstElement) queue =
        gst_bin_get_by_name(GST_BIN(tracks->pipe), video ? "encoded" : "audio");
    g_autoptr(GstPad) sink = gst_element_get_static_pad(queue, "sink");
    g_assert_cmpint(gst_pad_link(pad, sink), ==, GST_PAD_LINK_OK);
  };
  g_signal_connect(demux, "pad-added", G_CALLBACK(+link), &tracks);
  auto ready = [](GstElement*, Tracks* tracks) {
    if (tracks->width <= 4096) g_assert_true(tracks->audio);
    g_assert_cmpint(tracks->width, >, 0);
  };
  g_signal_connect(demux, "no-more-pads", G_CALLBACK(+ready), &tracks);
  g_autoptr(GstElement) queue = gst_bin_get_by_name(GST_BIN(pipe), "encoded");
  g_autoptr(GstPad) encoded = gst_element_get_static_pad(queue, "src");
  video::watch_dimensions(encoded, pipe);
  g_autoptr(GstElement) frames = gst_bin_get_by_name(GST_BIN(pipe), "frames");
  std::atomic<int> pictures{0};
  GstAppSinkCallbacks callbacks{};
  callbacks.new_sample = [](GstAppSink* sink, gpointer data) {
    g_autoptr(GstSample) sample = gst_app_sink_pull_sample(sink);
    video::Frame frame;
    g_assert_true(frame.map(sample));
    g_assert_cmpint(frame.pixels.info.width, <=, 4096);
    ++*static_cast<std::atomic<int>*>(data);
    return GST_FLOW_OK;
  };
  gst_app_sink_set_callbacks(GST_APP_SINK(frames), &callbacks, &pictures,
                             nullptr);
  g_assert_cmpint(gst_element_set_state(pipe, GST_STATE_PLAYING), !=,
                  GST_STATE_CHANGE_FAILURE);
  g_autoptr(GstMessage) result = gst_bus_timed_pop_filtered(
      bus, GST_CLOCK_TIME_NONE,
      GstMessageType(GST_MESSAGE_ERROR | GST_MESSAGE_EOS));
  const auto* failure = video::dimension_failure(result);
  if (!failure && GST_MESSAGE_TYPE(result) == GST_MESSAGE_ERROR) {
    gst_message_parse_error(result, &error, nullptr);
    g_assert_no_error(error);
  }
  gst_element_set_state(pipe, GST_STATE_NULL);
  g_printerr("%s: container %dx16, %d pictures, %s\n", file, tracks.width,
             pictures.load(), failure ? failure : "EOS");
  g_assert_cmpint(tracks.width, ==, initial);
  g_assert_cmpstr(failure, ==, refuse ? "unsupported" : nullptr);
  if (refuse && initial <= 4096)
    g_assert_cmpstr(GST_OBJECT_NAME(GST_MESSAGE_SRC(result)), ==, "video_size");
  if (initial <= 4096) g_assert_true(tracks.audio);
  g_assert_cmpint(pictures.load(), ==, initial > 4096 ? 0 : 6);
}
}  // namespace

int main() {
  gst_init(nullptr, nullptr);
  film("limit.mp4", 4096, false);
  film("large.mp4", 4098, true);
  film("change.mp4", 320, true);
}
