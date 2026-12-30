// Construct the player's actual picture tracks with the stripped plug-ins.
#include "../app/player/picture_track.h"

// Exercise real CAPS events without needing a VC-1 encoder or sample.
static bool binding(const char* input, const char* expected = nullptr) {
  g_autoptr(GstCaps) caps = gst_caps_from_string(input);
  g_autoptr(GstCaps) want = gst_caps_from_string(expected ? expected : input);
  g_autoptr(GstPad) sink = gst_pad_new("test", GST_PAD_SINK);
  gst_pad_add_probe(sink, GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM, video::vc1_binding,
                    nullptr, nullptr);
  if (!gst_pad_set_active(sink, TRUE) ||
      !gst_pad_send_event(sink, gst_event_new_caps(caps)))
    return false;
  g_autoptr(GstCaps) got = gst_pad_get_current_caps(sink);
  gst_pad_set_active(sink, FALSE);
  g_autoptr(GstCaps) original = gst_caps_from_string(input);
  return got && gst_caps_is_equal(got, want) && gst_caps_is_equal(caps, original);
}

int main(int argc, char** argv) {
  gst_registry_fork_set_enabled(FALSE);
  gst_init(nullptr, nullptr);
  for (int i = 1; i < argc; ++i) {
    g_autoptr(GstPlugin) plugin = gst_plugin_load_file(argv[i], nullptr);
    if (!plugin) {
      g_printerr("Cannot load %s\n", argv[i]);
      return 1;
    }
  }
  if (!binding("video/x-wmv,format=WVC1,width=176,codec_data=(buffer)0000010fab",
               "video/x-wmv,format=WVC1,width=176,codec_data=(buffer)010000010fab") ||
      !binding("video/x-wmv,format=WVC1,codec_data=(buffer)000000010fab") ||
      !binding("video/x-wmv,format=WVC1,codec_data=(buffer)000001") ||
      !binding("video/x-wmv,format=WVC1") ||
      !binding("video/x-wmv,format=WMV3,codec_data=(buffer)0000010fab") ||
      !binding("video/x-h264,codec_data=(buffer)0000010fab")) {
    g_printerr("Incorrect VC-1 binding byte\n");
    return 1;
  }
  g_print("VC-1 binding byte: OK\n");
  bool passed = true;
  int checked = 0;
  for (auto* kind : {"video/x-vp8", "video/x-vp9", "video/x-theora",
                     "video/x-h264", "video/x-h265", "video/mpeg,mpegversion=1",
                     "video/mpeg,mpegversion=2", "video/mpeg,mpegversion=4",
                     "video/x-wmv,wmvversion=3,format=WVC1"}) {
    g_autoptr(GstCaps) caps = gst_caps_from_string(kind);
    auto* format = gst_caps_get_structure(caps, 0);
    const char* decoder = video::decoder(format);
    if (!decoder) {
      g_printerr("No decoder for %s\n", kind);
      return 1;
    }
    for (bool transport : {false, true}) {
      const char* parser = transport ? video::transport_parser(format) : nullptr;
      if (transport && !parser) continue;
      g_autoptr(GError) error = nullptr;
      g_autoptr(GstElement) track =
          video::track(format, decoder, parser, false, &error);
      g_print("%s: %s%s%s: %s\n", kind, parser ? parser : "", parser ? " ! " : "",
              decoder, error ? error->message : track ? "OK" : "missing track");
      if (error || !track) passed = false;
      ++checked;
    }
  }
  return passed && checked == 14 ? 0 : 1;
}
