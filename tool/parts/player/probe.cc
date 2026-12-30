// Plays each film of the folder films to its end as Lalia's player does:
// only our list of plug-ins, no search, no scanner. It looks at the pictures
// and hears the tone, and needs neither a screen nor a speaker.
//
//     player_probe GST-PLUGINS.TXT PLUGIN-FOLDER FILM...
#include <gst/app/gstappsink.h>
#include <gst/audio/audio.h>
#include <gst/gst.h>
#include <gst/video/video.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <string>
#include <vector>

namespace {
bool ok = true;

void check(bool right, const std::string& film, const std::string& what) {
  if (right) return;
  std::printf("FAILED %s: %s\n", film.c_str(), what.c_str());
  ok = false;
}

// The names of the list are those of Linux.
std::string file_name(std::string plugin) {
  const auto end = plugin.rfind(".so");
  if (end != std::string::npos) plugin.resize(end);
#ifdef _WIN32
  if (plugin == "libgstpulseaudio") plugin = "libgstwasapi2";
  return plugin.substr(3) + ".dll";
#elif defined(__APPLE__)
  if (plugin == "libgstpulseaudio") plugin = "libgstosxaudio";
  return plugin + ".dylib";
#else
  return plugin + ".so";
#endif
}

void load(const char* list, const std::string& folder, const std::string& rebuilt) {
  std::ifstream names(list);
  std::string name;
  int count = 0;
  while (names >> name) {
    const bool transport = name == "libgstmpegtsdemux.so" || name == "libgstvideoparsersbad.so";
    const auto path = (transport ? rebuilt : folder) + "/" + file_name(name);
    g_autoptr(GError) error = nullptr;
    g_autoptr(GstPlugin) plugin = gst_plugin_load_file(path.c_str(), &error);
    check(plugin, path, error ? error->message : "not loaded");
    ++count;
  }
  check(count > 0, list, "no plug-ins");
}

struct Seen {
  int pictures = 0;
  GstClockTime last = GST_CLOCK_TIME_NONE;
  bool in_order = true;
  bool colours = true;
  std::string first_wrong;
};

// FFmpeg's bars: the upper two thirds are seven of them at 75 %.
void look(Seen& seen, GstSample* sample) {
  static constexpr int bars[7][3] = {{191, 191, 191}, {191, 191, 0}, {0, 191, 191},
                                     {0, 191, 0},     {191, 0, 191}, {191, 0, 0},
                                     {0, 0, 191}};
  auto* buffer = gst_sample_get_buffer(sample);
  const auto at = GST_BUFFER_PTS(buffer);
  if (seen.pictures++ && !(at > seen.last)) seen.in_order = false;
  seen.last = at;
  GstVideoInfo info;
  GstVideoFrame frame;
  if (!gst_video_info_from_caps(&info, gst_sample_get_caps(sample)) ||
      GST_VIDEO_INFO_WIDTH(&info) != 160 || GST_VIDEO_INFO_HEIGHT(&info) != 90 ||
      !gst_video_frame_map(&frame, &info, buffer, GST_MAP_READ)) {
    seen.colours = false;
    seen.first_wrong = "size or format";
    return;
  }
  const auto* pixels = static_cast<const guint8*>(GST_VIDEO_FRAME_PLANE_DATA(&frame, 0));
  const auto* row = pixels + 30 * GST_VIDEO_FRAME_PLANE_STRIDE(&frame, 0);
  for (int bar = 0; bar < 7; ++bar) {
    const auto* pixel = row + 4 * (bar * 160 / 7 + 11);
    for (int part = 0; part < 3; ++part) {
      if (std::abs(pixel[part] - bars[bar][part]) <= 24 || !seen.colours) continue;
      seen.colours = false;
      seen.first_wrong = "bar " + std::to_string(bar) + " is " + std::to_string(pixel[0]) +
                         "," + std::to_string(pixel[1]) + "," + std::to_string(pixel[2]);
    }
  }
  gst_video_frame_unmap(&frame);
}

// How much of the sound is the tone of 440 Hz. A codec adds a little of its own.
void hear(const std::string& film, const std::vector<float>& left) {
  double power = 0, in = 0, across = 0;
  for (size_t i = 0; i < left.size(); ++i) {
    const double angle = 2 * G_PI * 440 * i / 48000;
    power += left[i] * left[i];
    in += left[i] * std::cos(angle);
    across += left[i] * std::sin(angle);
  }
  const double count = std::max<size_t>(left.size(), 1);
  const double level = std::sqrt(power / count);
  const double tone = std::sqrt(2 * (in * in + across * across)) / count;
  std::printf("  sound: %.2f s, level %.3f, of it the tone %.3f\n", count / 48000, level, tone);
  check(std::abs(count / 48000 - 1) < .1, film, "the sound is not 1 s long");
  check(level > .05 && tone > .95 * level, film, "the tone is wrong");
}

struct Kind {
  const char *start, *demuxer, *video, *audio, *picture;
};
constexpr Kind kinds[] = {
    {"H264-AAC", "qtdemux", "avdec_h264", "avdec_aac", "I420"},
    {"HEVC-AC3", "matroskademux", "avdec_h265", "ac3parse ! avdec_ac3", "I420"},
    {"H264-EAC3", "matroskademux", "avdec_h264", "ac3parse ! avdec_eac3", "I420"},
    {"H264-FLAC", "matroskademux", "avdec_h264", "avdec_flac", "I420"},
    {"MPEG4-MP3", "avidemux", "avdec_mpeg4", "mpegaudioparse ! avdec_mp3", "I420"},
    {"HEVC10-AAC", "qtdemux", "avdec_h265", "avdec_aac", "I420_10LE"},
};

void play(const std::string& path) {
  const auto name = path.substr(path.find_last_of("/\\") + 1);
  const Kind* kind = nullptr;
  for (auto& each : kinds)
    if (name.rfind(std::string(each.start) + ".", 0) == 0) kind = &each;
  if (!kind) return check(false, name, "not in the table of the probe");
  std::printf("%s\n", name.c_str());
  const auto line =
      std::string("filesrc name=in ! ") + kind->demuxer + " name=film film.video_0 ! queue ! " +
      kind->video +
      " max-threads=2 name=decoder ! videoconvert ! video/x-raw,format=RGBA"
      " ! appsink name=pictures sync=false film.audio_0 ! queue ! " +
      kind->audio +
      " ! audioconvert ! audioresample ! audio/x-raw,format=F32LE,rate=48000,channels=2,"
      "layout=interleaved ! appsink name=sound sync=false";
  g_autoptr(GError) error = nullptr;
  g_autoptr(GstElement) pipeline = gst_parse_launch(line.c_str(), &error);
  if (!pipeline || error) return check(false, name, error ? error->message : "no pipeline");
  g_autoptr(GstElement) in = gst_bin_get_by_name(GST_BIN(pipeline), "in");
  g_autoptr(GstElement) decoder = gst_bin_get_by_name(GST_BIN(pipeline), "decoder");
  g_autoptr(GstElement) pictures = gst_bin_get_by_name(GST_BIN(pipeline), "pictures");
  g_autoptr(GstElement) sound = gst_bin_get_by_name(GST_BIN(pipeline), "sound");
  g_object_set(in, "location", path.c_str(), nullptr);

  Seen seen;
  std::vector<float> left;
  GstAppSinkCallbacks look_at{}, listen{};
  look_at.new_sample = [](GstAppSink* sink, gpointer data) {
    g_autoptr(GstSample) sample = gst_app_sink_pull_sample(sink);
    if (sample) look(*static_cast<Seen*>(data), sample);
    return GST_FLOW_OK;
  };
  listen.new_sample = [](GstAppSink* sink, gpointer data) {
    g_autoptr(GstSample) sample = gst_app_sink_pull_sample(sink);
    GstMapInfo map;
    if (sample && gst_buffer_map(gst_sample_get_buffer(sample), &map, GST_MAP_READ)) {
      const auto* values = reinterpret_cast<const float*>(map.data);
      for (size_t i = 0; i < map.size / sizeof(float); i += 2)
        static_cast<std::vector<float>*>(data)->push_back(values[i]);
      gst_buffer_unmap(gst_sample_get_buffer(sample), &map);
    }
    return GST_FLOW_OK;
  };
  gst_app_sink_set_callbacks(GST_APP_SINK(pictures), &look_at, &seen, nullptr);
  gst_app_sink_set_callbacks(GST_APP_SINK(sound), &listen, &left, nullptr);

  gst_element_set_state(pipeline, GST_STATE_PLAYING);
  g_autoptr(GstBus) bus = gst_element_get_bus(pipeline);
  // The job that runs this has a time limit of its own.
  g_autoptr(GstMessage) end = gst_bus_timed_pop_filtered(
      bus, GST_CLOCK_TIME_NONE, GstMessageType(GST_MESSAGE_EOS | GST_MESSAGE_ERROR));
  if (GST_MESSAGE_TYPE(end) == GST_MESSAGE_ERROR) {
    g_autoptr(GError) why = nullptr;
    g_autofree char* more = nullptr;
    gst_message_parse_error(end, &why, &more);
    check(false, name, std::string(why->message) + ", " + (more ? more : ""));
  }
  g_autoptr(GstPad) out = gst_element_get_static_pad(decoder, "src");
  g_autoptr(GstCaps) caps = gst_pad_get_current_caps(out);
  const char* format =
      caps ? gst_structure_get_string(gst_caps_get_structure(caps, 0), "format") : nullptr;
  const std::string decoded = format ? format : "nothing";
  gst_element_set_state(pipeline, GST_STATE_NULL);

  std::printf("  pictures: %d, decoded as %s\n", seen.pictures, decoded.c_str());
  check(seen.pictures == 25, name, "not 25 pictures");
  check(decoded == kind->picture, name, std::string("not decoded as ") + kind->picture);
  check(seen.in_order, name, "the pictures are not in order");
  check(seen.colours, name, "wrong colours: " + seen.first_wrong);
  hear(name, left);
}
}  // namespace

int main(int argc, char** argv) {
  if (argc < 5) {
    std::fprintf(stderr, "player_probe GST-PLUGINS.TXT PLUGIN-FOLDER REBUILT-FOLDER FILM...\n");
    return 2;
  }
  std::setvbuf(stdout, nullptr, _IONBF, 0);
  // An empty path: nothing is searched. An empty registry: nothing is known.
  g_setenv("GST_PLUGIN_SYSTEM_PATH_1_0", "", TRUE);
  g_setenv("GST_PLUGIN_PATH_1_0", "", TRUE);
  g_setenv("GST_REGISTRY_DISABLE", "yes", TRUE);
  gst_registry_fork_set_enabled(FALSE);
  gst_init(nullptr, nullptr);
  g_autofree char* version = gst_version_string();
  std::printf("%s\n", version);
  load(argv[1], argv[2], argv[3]);
  for (int i = 4; i < argc; ++i) play(argv[i]);
  std::printf(ok ? "ALL PLAYED\n" : "NOT ALL PLAYED\n");
  return ok ? 0 : 1;
}
