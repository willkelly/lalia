#include "player.h"

#include <glib/gstdio.h>
#include <gst/app/gstappsink.h>
#include <gst/pbutils/pbutils.h>
#ifdef LALIA_WATCH_CHECK
#include <gst/video/video.h>

#include "card_delay.h"
#endif
#ifdef __linux__
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

#include <algorithm>
#include <atomic>
#include <cstring>
#include <functional>
#include <map>
#include <memory>
#include <string>
#include <utility>

#include "../linux/runner/media_sink.h"
#include "stream_input.h"
#include "tempo.h"

namespace {

template <typename T>
const T* field(const PlayerMap& args, const char* name) {
  const auto it = args.find(name);
  return it == args.end() ? nullptr : std::get_if<T>(&it->second);
}

int64_t integer(const PlayerMap& args, const char* name) {
  const auto* value = field<int64_t>(args, name);
  return value ? *value : -1;
}

bool available = false;

// Who must act if a part of the player is missing: a package brings them
// all, and otherwise they are the system's.
#ifdef LALIA_GST_PLUGINS
const char* const incomplete = "package";
#else
const char* const incomplete = "decoder";
#endif

bool init_media([[maybe_unused]] const char* folder) {
#ifdef LALIA_GST_PLUGINS
  // Do not import the host's registry, user plug-ins, or an arbitrary
  // search path into the player.
  g_autofree char* dir = g_dir_make_tmp("lalia-registry-XXXXXX", nullptr);
  if (!dir) return false;
  g_autofree char* cache = g_build_filename(dir, "registry.bin", nullptr);
  g_auto(GStrv) saved = g_get_environ();
  const char* paths[] = {"GST_PLUGIN_PATH", "GST_PLUGIN_PATH_1_0",
                         "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0",
                         "GST_REGISTRY_1_0"};
#ifdef LALIA_WINDOWS_FILMS
  // On Windows an empty environment value can mean unset. Direct both
  // searches to the new empty directory so neither falls back to the host.
  bool isolated = true;
  for (auto* key : paths) {
    const char* value = g_str_equal(key, "GST_REGISTRY_1_0") ? cache : dir;
    if (!g_setenv(key, value, TRUE)) isolated = false;
  }
#else
  for (auto* key : paths) g_setenv(key, "", TRUE);
  g_setenv("GST_REGISTRY_1_0", cache, TRUE);
  constexpr bool isolated = true;
#endif
  // Nothing is searched, so no scanner of the system may start either.
  gst_registry_fork_set_enabled(FALSE);
  const bool ready = isolated && gst_init_check(nullptr, nullptr, nullptr);
  // Restore the launch environment before loading any modules. In
  // particular, a viewer opened with url_launcher needs its own plugins.
  for (auto* key : paths) {
    if (auto* value = g_environ_getenv(saved, key))
      g_setenv(key, value, TRUE);
    else
      g_unsetenv(key);
  }
  g_unlink(cache);
  g_rmdir(dir);
  if (!ready) return false;
#if defined(LALIA_MAC_FILMS) || defined(LALIA_WINDOWS_FILMS)
  guint major, minor, micro, nano;
  gst_version(&major, &minor, &micro, &nano);
  if (major != 1 || minor != 28 || micro != 9 || nano != 0) return false;
#endif
  // The package may lie in any folder, and may be moved.
  g_auto(GStrv) modules = g_strsplit(LALIA_GST_PLUGINS, ":", -1);
  for (auto p = modules; *p; ++p) {
    g_autofree char* path = g_canonicalize_filename(*p, folder);
    g_autoptr(GstPlugin) plugin = gst_plugin_load_file(path, nullptr);
    if (!plugin) {
      g_message("Cannot load %s", *p);
#ifdef LALIA_MAC_FILMS
      // Acceleration is optional. The same formats must play in libav.
      if (g_str_equal(*p, "libgstapplemedia.dylib") ||
          g_str_equal(*p, "libgstvideoparsersbad.dylib"))
        continue;
#endif
      return false;
    }
#if defined(LALIA_MAC_FILMS) || defined(LALIA_WINDOWS_FILMS)
    if (!g_str_equal(gst_plugin_get_version(plugin), "1.28.9")) return false;
#endif
  }
#else
  if (!gst_init_check(nullptr, nullptr, nullptr)) return false;
#endif
  return tempo_register();
}

// Select a single local demuxer without running generic typefinders on
// the bytes. No container or track can request another demuxer.
const char* container(const unsigned char* header, size_t size) {
  if (size < 8) return nullptr;
  if (std::memcmp(header, "\x1a\x45\xdf\xa3", 4) == 0) return "matroskademux";
  if (std::memcmp(header, "OggS", 4) == 0) return "oggdemux";
  if (std::memcmp(header + 4, "ftyp", 4) == 0) return "qtdemux";
  if (size >= 12 && std::memcmp(header, "RIFF", 4) == 0 &&
      std::memcmp(header + 8, "AVI ", 4) == 0)
    return "avidemux";
  return nullptr;
}

bool exists(const char* element) {
  g_autoptr(GstElementFactory) factory = gst_element_factory_find(element);
  return factory;
}

// Every element of a description, which stands between "!".
bool all_exist(const char* description) {
  g_auto(GStrv) elements = g_strsplit(description, " ! ", 0);
  for (auto** element = elements; *element; element++) {
    g_auto(GStrv) words = g_strsplit(*element, " ", 2);
    if (!exists(words[0])) return false;
  }
  return true;
}

// Fedora has OpenH264 where its libav lacks H.264. It cannot play every
// profile, and shows nothing of an interlaced film without an error.
const char* const openh264 = "h264parse ! openh264dec name=openh264";

// What plays a track, in the words of gst-launch. Old AVI files cut their
// sound anywhere, so a parser finds the frames of MP2, MP3, AC-3 and DTS again.
const char* codec(const GstStructure* format) {
  if (gst_structure_has_name(format, "video/x-vp8")) return "vp8dec";
  if (gst_structure_has_name(format, "video/x-vp9")) return "vp9dec";
  if (gst_structure_has_name(format, "video/x-theora")) return "theoradec";
  if (gst_structure_has_name(format, "audio/x-opus")) return "opusdec";
  if (gst_structure_has_name(format, "audio/x-vorbis")) return "vorbisdec";
  if (gst_structure_has_name(format, "video/x-h264"))
    return exists("avdec_h264") || !all_exist(openh264) ? "avdec_h264"
                                                        : openh264;
  if (gst_structure_has_name(format, "video/x-h265")) return "avdec_h265";
  if (gst_structure_has_name(format, "audio/x-ac3"))
    return "ac3parse ! avdec_ac3";
  if (gst_structure_has_name(format, "audio/x-eac3"))
    return "ac3parse ! avdec_eac3";
  if (gst_structure_has_name(format, "audio/x-flac")) return "avdec_flac";
  // Also the first layer, DTS, of a DTS-HD or DTS:X track, and its lossless rest.
  if (gst_structure_has_name(format, "audio/x-dts"))
    return "dcaparse ! avdec_dca";
  if (gst_structure_has_name(format, "audio/x-true-hd")) return "avdec_truehd";
  // Uncompressed: what follows takes every kind of samples.
  if (gst_structure_has_name(format, "audio/x-raw")) return "identity";
  gint version;
  if (gst_structure_get_int(format, "mpegversion", &version)) {
    if (gst_structure_has_name(format, "video/mpeg") && version == 4)
      return "avdec_mpeg4";
    // Films from a DVD, and the oldest ones from a Blu-ray disc.
    if (gst_structure_has_name(format, "video/mpeg") && version <= 2)
      return "avdec_mpeg2video";
    if (gst_structure_has_name(format, "audio/mpeg")) {
      if (version == 4) return "avdec_aac";
      gint layer;
      if (version == 1 && gst_structure_get_int(format, "layer", &layer)) {
        if (layer == 2) return "mpegaudioparse ! avdec_mp2float";
        if (layer == 3) return "mpegaudioparse ! avdec_mp3";
      }
    }
  }
  return nullptr;
}

bool dimensions(const GstStructure* format) {
  gint width, height;
  return gst_structure_get_int(format, "width", &width) &&
         gst_structure_get_int(format, "height", &height) && width > 0 &&
         height > 0 && width <= 4096 && height <= 4096;
}

GstPadProbeReturn check_dimensions(GstPad*, GstPadProbeInfo* info,
                                   gpointer data) {
  auto* event = GST_PAD_PROBE_INFO_EVENT(info);
  if (GST_EVENT_TYPE(event) != GST_EVENT_CAPS) return GST_PAD_PROBE_OK;
  GstCaps* caps;
  gst_event_parse_caps(event, &caps);
  if (gst_caps_is_fixed(caps) && dimensions(gst_caps_get_structure(caps, 0)))
    return GST_PAD_PROBE_OK;
  GST_ELEMENT_ERROR(GST_ELEMENT(data), STREAM, FORMAT, ("Invalid dimensions"),
                    (nullptr));
  return GST_PAD_PROBE_DROP;
}

// multiqueue also signals overrun for EOS and ordinary backpressure.
// Only the hard byte limit stops it growing for a starved second track.
bool at_capacity(GstElement* tracks) {
  guint limit;
  g_object_get(tracks, "max-size-bytes", &limit, nullptr);
  for (auto* name : {"sink_0", "sink_1"}) {
    g_autoptr(GstPad) pad = gst_element_get_static_pad(tracks, name);
    if (!pad) continue;
    guint bytes;
    g_object_get(pad, "current-level-bytes", &bytes, nullptr);
    if (limit && bytes >= limit) return true;
  }
  return false;
}

void overrun(GstElement* tracks, gpointer) {
  if (at_capacity(tracks))
    gst_element_post_message(
        tracks, gst_message_new_application(
                    GST_OBJECT(tracks), gst_structure_new_empty("lalia-full")));
}

// Replace the terminal sink before the bin prerolls or while it is paused.
bool replace_output(GstElement* bin, PlayerTrack* mixed) {
  g_autoptr(GstElement) gain = gst_bin_get_by_name(GST_BIN(bin), "gain");
  g_autoptr(GstElement) old = gst_bin_get_by_name(GST_BIN(bin), "output");
  if (!gain || !old) return false;
  if (gst_element_set_state(old, GST_STATE_NULL) == GST_STATE_CHANGE_FAILURE ||
      !gst_bin_remove(GST_BIN(bin), old))
    return false;
  auto* output = mixed ? mixed->sink()
                       : gst_element_factory_make("autoaudiosink", "output");
  if (!output) return false;
  if (!gst_bin_add(GST_BIN(bin), output)) {
    gst_object_unref(output);
    return false;
  }
  return gst_element_link(gain, output) &&
         gst_element_sync_state_with_parent(output);
}

// The demuxer keeps the format of the first sound that cannot be played.
const char* const refused_sound = "lalia-refused-sound";

void link_stream(GstElement* demuxer, GstPad* pad, PlayerTrack* mixed) {
  g_autoptr(GstObject) parent = gst_element_get_parent(demuxer);
  if (!parent) return;
  auto* pipeline = GST_ELEMENT(parent);
  g_autoptr(GstCaps) caps = gst_pad_get_current_caps(pad);
  if (!caps || !gst_caps_is_fixed(caps)) return;
  auto* format = gst_caps_get_structure(caps, 0);
  auto* type = gst_structure_get_name(format);
  bool video = g_str_has_prefix(type, "video/");
  if (!video && !g_str_has_prefix(type, "audio/")) return;
  const char* name = video ? "picture" : "audio";
  const char* decoder = codec(format);
  g_autofree char* spoken = gst_pb_utils_get_codec_description(caps);
  // The sound never keeps the picture from playing: a track that nothing
  // here can play is passed over. The first one is named if none is left.
  if (!video && (!decoder || !all_exist(decoder))) {
    if (!g_object_get_data(G_OBJECT(demuxer), refused_sound))
      g_object_set_data_full(G_OBJECT(demuxer), refused_sound,
                             g_strdup(spoken ? spoken : ""), g_free);
    return;
  }
  // Claim each slot once, even if two pads arrive on different threads.
  if (!g_object_replace_data(G_OBJECT(demuxer), name, nullptr, demuxer,
                             nullptr, nullptr))
    return;
  // Only our fixed names cross to the log, never the codec description.
  if (video && decoder) {
    const char* kind = decoder == openh264 || g_str_equal(decoder, "avdec_h264")
                           ? "h264"
                           : decoder;
    g_object_set_data_full(G_OBJECT(demuxer), "lalia-codec", g_strdup(kind),
                           g_free);
  }
#ifdef LALIA_MAC_FILMS
  // Flutter 3.41.4 renders NV12 with a fixed BT.601 matrix, even for
  // BT.709. Let VideoToolbox convert to BGRA or retry with libav.
  if (video && !g_object_get_data(G_OBJECT(demuxer), "lalia-software")) {
    const char* native = nullptr;
    if (gst_structure_has_name(format, "video/x-h264"))
      native = "h264parse ! vtdec";
    if (gst_structure_has_name(format, "video/x-h265"))
      native = "h265parse ! vtdec";
    if (native && all_exist(native)) {
      decoder = native;
      g_object_set_data(G_OBJECT(demuxer), "lalia-vt", demuxer);
    }
  }
#endif
  if (!decoder) {
    GST_ELEMENT_ERROR_WITH_DETAILS(
        pipeline, STREAM, WRONG_TYPE, ("Unsupported track"), (nullptr),
        ("format", G_TYPE_STRING, spoken, nullptr));
    return;
  }
  if (!all_exist(decoder)) {
    GST_ELEMENT_ERROR_WITH_DETAILS(
        pipeline, STREAM, CODEC_NOT_FOUND, ("Missing decoder"), (nullptr),
        ("format", G_TYPE_STRING, spoken, nullptr));
    return;
  }
  if (video && !dimensions(format)) {
    GST_ELEMENT_ERROR(pipeline, STREAM, FORMAT, ("Invalid dimensions"),
                      (nullptr));
    return;
  }
  std::string description = decoder;
  // Automatic frame threading can queue a machine's worth of frames
  // before the first picture, including after every accurate seek.
  if (video && g_str_has_prefix(decoder, "avdec_"))
    description += " max-threads=2";
  if (video) {
    description += " ! capsfilter caps=\"video/x-raw,";
#ifdef LALIA_MAC_FILMS
    if (g_object_get_data(G_OBJECT(demuxer), "lalia-vt"))
      description += "format=BGRA,";
#endif
    description += "width=(int)[1,4096],height=(int)[1,4096]\"";
  } else
    description += " ! audioconvert ! audioresample ! laliatempo"
                   " ! audioconvert ! volume name=gain"
                   " ! autoaudiosink name=output";
  g_autoptr(GError) error = nullptr;
  g_autoptr(GstElement) track = gst_parse_bin_from_description(
      description.c_str(), TRUE, &error);
  if (track && !error) {
    gst_object_ref_sink(track);
    gst_object_set_name(GST_OBJECT(track), name);
    g_object_set_data_full(G_OBJECT(track), "lalia-format",
                           g_steal_pointer(&spoken), g_free);
    g_autoptr(GstElement) output =
        gst_bin_get_by_name(GST_BIN(pipeline), "video");
    // A single demuxer feeds both tracks. Let one queue grow while the
    // other starves, e.g. when seeking beyond the shorter track's end.
    g_autoptr(GstElement) tracks =
        gst_bin_get_by_name(GST_BIN(pipeline), "tracks");
    g_autoptr(GstPad) input =
        gst_element_request_pad_simple(tracks, video ? "sink_0" : "sink_1");
    g_autoptr(GstPad) source =
        gst_element_get_static_pad(tracks, video ? "src_0" : "src_1");
    if (video && source)
      gst_pad_add_probe(source, GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM,
                        check_dimensions, tracks, nullptr);
    g_autoptr(GstPad) sink = gst_element_get_static_pad(track, "sink");
    if (input && source && sink &&
        (video || !mixed || replace_output(track, mixed)) &&
        gst_bin_add(GST_BIN(pipeline), track) &&
        (!video || gst_element_link(track, output)) &&
        gst_pad_link(source, sink) == GST_PAD_LINK_OK &&
        gst_pad_link(pad, input) == GST_PAD_LINK_OK &&
        gst_element_sync_state_with_parent(track))
      return;
  }
  GST_ELEMENT_ERROR(pipeline, STREAM, FAILED, ("Cannot start track"), (nullptr));
}

// Whether an error comes from the track [name], "picture" or "audio".
bool from_track(GstElement* pipeline, GstMessage* message, const char* name) {
  g_autoptr(GstElement) track = gst_bin_get_by_name(GST_BIN(pipeline), name);
  return track && gst_object_has_as_ancestor(GST_MESSAGE_SRC(message),
                                             GST_OBJECT(track));
}

// The format of the track that an error is about, or nothing.
std::string refused_format(GstElement* pipeline, GstMessage* message) {
  const GstStructure* details = nullptr;
  gst_message_parse_error_details(message, &details);
  const char* format =
      details ? gst_structure_get_string(details, "format") : nullptr;
  if (format) return format;
  // Its decoder gave up later.
  for (auto* name : {"picture", "audio"}) {
    if (!from_track(pipeline, message, name)) continue;
    g_autoptr(GstElement) track = gst_bin_get_by_name(GST_BIN(pipeline), name);
    format = static_cast<const char*>(
        g_object_get_data(G_OBJECT(track), "lalia-format"));
    return format ? format : "";
  }
  return "";
}

// autoaudiosink substitutes a clocked fakesink if no device can open.
// Inspect the actual choice after preroll, rather than guessing from a
// warning (one device failing need not mean that the next failed too).
const char* audio_status(GstElement* pipeline) {
  g_autoptr(GstElement) output =
      gst_bin_get_by_name(GST_BIN(pipeline), "output");
  if (!output) return "none";
  if (GST_IS_AUDIO_SINK(output)) return "available";
  g_autoptr(GstIterator) sinks = gst_bin_iterate_sinks(GST_BIN(output));
  g_auto(GValue) item = G_VALUE_INIT;
  if (gst_iterator_next(sinks, &item) != GST_ITERATOR_OK) return "unknown";
  auto* sink = GST_ELEMENT(g_value_get_object(&item));
  auto* factory = gst_element_get_factory(sink);
  if (!factory) return "unknown";
  return g_str_equal(gst_plugin_feature_get_name(factory), "fakesink")
             ? "silent"
             : "available";
}

void check_video(GstElement*, GstElement* pipeline) {
  g_autoptr(GstElement) video = gst_bin_get_by_name(GST_BIN(pipeline), "video");
  g_autoptr(GstPad) sink = gst_element_get_static_pad(video, "sink");
  if (!gst_pad_is_linked(sink)) {
    GST_ELEMENT_ERROR(pipeline, STREAM, TYPE_NOT_FOUND, ("No video"),
                      (nullptr));
  }
}

// Only the most recent sample crosses threads. The player's loop decides
// whether it belongs to a target which should actually be displayed.
using SampleSlot = std::atomic<GstSample*>;
GstFlowReturn frame(GstAppSink* sink, GstSample* sample, gpointer slot) {
  if (!sample) return GST_FLOW_FLUSHING;
  if (auto* old = static_cast<SampleSlot*>(slot)->exchange(sample)) {
    gst_sample_unref(old);
    return GST_FLOW_OK;
  }
  gst_element_post_message(
      GST_ELEMENT(sink),
      gst_message_new_application(GST_OBJECT(sink),
                                  gst_structure_new_empty("lalia-frame")));
  return GST_FLOW_OK;
}

struct Target {
  int64_t revision;
  int64_t position = 0;
  int64_t rate = 1000;
  bool playing = false;
};

// For a stream, Sending lasts until gst_element_seek returns, Seeking
// until the sinks preroll. Only the latter wait can be superseded.
enum class Phase {
  Opening,
  Paused,
  Pausing,
  Sending,
  Seeking,
  Starting,
  Resuming,
  Playing,
  Ended
};

// Streaming threads and a flushing seek may outlive the channel player.
// Keep just the native pipeline and its callback data until they stop.
struct Playback {
  GstElement* pipeline = nullptr;
  SampleSlot latest{nullptr};
  std::unique_ptr<StreamInput> stream;
  std::unique_ptr<PlayerTrack> audio;
  bool mixed = false;

  ~Playback() {
    if (pipeline) {
      gst_element_set_state(pipeline, GST_STATE_NULL);
      gst_object_unref(pipeline);
    }
    if (auto* sample = latest.exchange(nullptr)) gst_sample_unref(sample);
  }

  // Only while paused, immediately before the existing flushing seek.
  // Preserve the decoder, its upstream stream and the user's volume.
  bool route() {
    const bool next = audio->mixed();
    if (mixed == next) return true;
    g_autoptr(GstElement) bin = gst_bin_get_by_name(GST_BIN(pipeline), "audio");
    if (!bin) return true;
    if (!replace_output(bin, next ? audio.get() : nullptr)) return false;
    gst_pipeline_auto_clock(GST_PIPELINE(pipeline));
    mixed = next;
    return true;
  }

  bool seek(const Target& target) {
    // One upstream seek through the video sink. Sending it to both sinks
    // can cause two independent flushes on demuxers such as oggdemux.
    g_autoptr(GstElement) frames =
        gst_bin_get_by_name(GST_BIN(pipeline), "frames");
    return gst_element_seek(
        frames, target.rate / 1000.0, GST_FORMAT_TIME,
        static_cast<GstSeekFlags>(GST_SEEK_FLAG_FLUSH | GST_SEEK_FLAG_ACCURATE),
        GST_SEEK_TYPE_SET, target.position * GST_MSECOND, GST_SEEK_TYPE_NONE, 0);
  }
};

struct Player {
  Players* owner;
  int64_t id;
  Target desired;
  Target applied;
  Phase phase = Phase::Opening;
  Phase held = Phase::Paused;
  // Until it is open.
  PlayerReply opening;
#ifdef __linux__
  int fd = -1;
#endif
  std::shared_ptr<Playback> media = std::make_shared<Playback>();
  // In the main loop of this thread, which keeps it.
  GSource* watch = nullptr;
  std::unique_ptr<PlayerScreen> screen;
  bool stalled = false;
  bool missing = false;
  // The sound is of a kind that we play, and its decoder gave up.
  bool sound_broke = false;
  // The format that the error names.
  std::string format;
  bool audio_only = false;
  bool routing = false;
  bool aligned_once = false;
  int64_t duration = 0;
  gint64 requested_us = 0;
  gint64 starting_us = 0;
  gint64 pictures_us = 0;
  GstClockTime picture = GST_CLOCK_TIME_NONE;
  int64_t worst_ms = 0;
#ifdef LALIA_MAC_FILMS
  bool software = false;
  bool retry_video();
#endif
#ifdef LALIA_PLAYER_CHECK
  gulong starvation = 0;
#endif
#ifdef LALIA_WATCH_CHECK
  bool reused_preroll = false;
  bool frozen = false;
  std::unique_ptr<CardDelay> delay;
  int64_t paused_pts = -1;
  std::string paused_rgba;
#endif

  Player(Players* owner, int64_t id, int64_t revision, PlayerReply reply)
      : owner(owner),
        id(id),
        desired{revision},
        applied{revision},
        opening(std::move(reply)) {}
  ~Player();
#ifdef __linux__
  const char* open_file(const char* path, const std::string* stamp);
#endif
  const char* open_film(int64_t session, int64_t film, int64_t size);
  const char* preroll(const unsigned char* header, size_t size);
  bool advance();
  bool seek();
  bool settled();
  bool reroute();
  bool start(Phase transition);
  bool handle(GstMessage* message);
  bool emit(const char* event, const char* kind = nullptr);
  void answer(const char* refused, PlayerMap answer = {});
  bool aligned(bool resumed = false);
  bool present(bool clear = false);
  void fail(const char* code);
  const char* refusal();
};

}  // namespace

struct Players {
  PlayerSystem& system;
  std::shared_ptr<MediaBus> audio;
  Players(PlayerSystem& system, std::shared_ptr<MediaBus> audio)
      : system(system), audio(std::move(audio)) {}
  bool listening = false;
  std::map<int64_t, std::unique_ptr<Player>> active;
  void remove(int64_t id) {
    active.erase(id);
    if (active.empty()) system.hold(false);
  }

  // At most two players. A stalled seek on one must not occupy the only
  // thread available to seek or tear down the other.
  using Job = std::function<void()>;
  GThreadPool* workers = g_thread_pool_new(
      [](gpointer data, gpointer) {
        std::unique_ptr<Job> job(static_cast<Job*>(data));
        (*job)();
      },
      nullptr, 2, FALSE, nullptr);

  void run(Job job) {
    g_thread_pool_push(workers, new Job(std::move(job)), nullptr);
  }

  ~Players() {
    active.clear();
    // Only view destruction joins the workers, after interrupting all
    // pending reads. A channel close never waits for a pipeline.
    g_thread_pool_free(workers, FALSE, TRUE);
  }
};

namespace {

Player::~Player() {
  if (watch) g_source_destroy(watch);
  if (screen) present(true);
  if (media->stream) {
    media->stream->interrupt();
    if (media->pipeline) {
      // That wakes a blocked pull. Leave the last reference (and thus
      // the join of GStreamer's tasks) to this worker or a pending seek.
      owner->run([playback = std::move(media)]() mutable { playback.reset(); });
    }
  }
  media.reset();
#ifdef __linux__
  if (fd >= 0) close(fd);
#endif
  if (opening) answer("closed");
}

// Another decoder of the system may play what OpenH264 did not. A package
// has no other, and is complete.
const char* Player::refusal() {
  if (sound_broke) return "sound";
  if (missing) return incomplete;
#ifndef LALIA_GST_PLUGINS
  g_autoptr(GstElement) limited =
      gst_bin_get_by_name(GST_BIN(media->pipeline), "openh264");
  if (limited) return incomplete;
#endif
  return "unsupported";
}

void Player::answer(const char* refused, PlayerMap answer) {
  std::exchange(opening, nullptr)(refused, std::move(answer));
}

void Player::fail(const char* code) {
  if (opening) {
    answer(code, format.empty() ? PlayerMap{} : PlayerMap{{"format", format}});
  } else {
    emit("error", code);
  }
  owner->remove(id);
}

#ifdef __linux__
// Match the Unix Stamp from the peer's successful file open. Check the
// descriptor we keep, not the possibly replaced path.
std::string file_stamp(const struct stat& info) {
  return std::to_string(info.st_dev) + ":" + std::to_string(info.st_ino) +
         ":" + std::to_string(info.st_size) + ":" +
         std::to_string(info.st_mtim.tv_sec) + ":" +
         std::to_string(info.st_mtim.tv_nsec) + ":" +
         std::to_string(info.st_ctim.tv_sec) + ":" +
         std::to_string(info.st_ctim.tv_nsec);
}

const char* Player::open_file(const char* path, const std::string* stamp) {
  // Hold the actual file, not a name which can be replaced while playing.
  // Neither the path nor media metadata is interpreted as a URI or pipeline.
  if (!g_path_is_absolute(path)) return "invalid";
  fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
  struct stat info;
  if (fd < 0 || fstat(fd, &info) != 0 || !S_ISREG(info.st_mode))
    return "unreadable";
  if (stamp && file_stamp(info) != *stamp) return "unreadable";
  if (!available) return incomplete;
  unsigned char header[12];
  auto size = pread(fd, header, sizeof(header), 0);
  if (size < 0) return "unreadable";
  return preroll(header, size);
}
#endif

const char* Player::open_film(int64_t session, int64_t film, int64_t size) {
  if (!available) return incomplete;
  auto stream = owner->system.take(session, film);
  if (!stream) return "unreadable";
  if (size < int64_t(sizeof(stream->header))) {
    stream->interrupt();
    return "unsupported";
  }
  auto* input = stream.get();
  media->stream = std::make_unique<StreamInput>(std::move(stream), size);
  watch = input->probe([this, input](bool ok) {
    watch = nullptr;
    auto* error = ok ? preroll(input->header, sizeof(input->header))
                     : "unreadable";
    if (error) fail(error);
  });
  return watch ? nullptr : "unreadable";
}

const char* Player::preroll(const unsigned char* header, size_t size) {
  auto* demux = container(header, size);
  if (!demux) return "unsupported";
  g_autoptr(GError) error = nullptr;
  std::string description = media->stream ? "appsrc" : "filesrc";
  description += std::string(" name=input ! ") + demux +
      " name=demux multiqueue name=tracks max-size-time=0 "
#ifdef LALIA_MAC_FILMS
      "identity name=video ! video/x-raw,"
#else
      "videoconvert name=video ! video/x-raw,format=RGBA,"
#endif
      "width=(int)[1,4096],height=(int)[1,4096] ! "
      "appsink name=frames sync=true qos=true max-lateness=100000000 "
      "max-buffers=1 enable-last-sample=false";
  media->pipeline = gst_parse_launch(description.c_str(), &error);
  auto* pipeline = media->pipeline;
  if (error || !pipeline) return "unsupported";
  g_autoptr(GstElement) source =
      gst_bin_get_by_name(GST_BIN(pipeline), "input");
  g_autoptr(GstElement) demuxer =
      gst_bin_get_by_name(GST_BIN(pipeline), "demux");
#ifdef LALIA_MAC_FILMS
  if (software) g_object_set_data(G_OBJECT(demuxer), "lalia-software", demuxer);
#endif
  g_autoptr(GstElement) tracks =
      gst_bin_get_by_name(GST_BIN(pipeline), "tracks");
  g_signal_connect(tracks, "overrun", G_CALLBACK(overrun), nullptr);
  g_autoptr(GstElement) frames =
      gst_bin_get_by_name(GST_BIN(pipeline), "frames");
  if (media->stream) {
    media->stream->attach(GST_APP_SRC(source));
    // A superseded preroll can still deliver a frame until the flush.
    // FLUSH_STOP is serialized with the samples, including when the new
    // target has only sound left and no picture will replace the old one.
    g_autoptr(GstPad) sink = gst_element_get_static_pad(frames, "sink");
    gst_pad_add_probe(
        sink, static_cast<GstPadProbeType>(GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM |
                                           GST_PAD_PROBE_TYPE_EVENT_FLUSH),
        [](GstPad*, GstPadProbeInfo* info, gpointer data) {
          auto* event = GST_PAD_PROBE_INFO_EVENT(info);
          if (GST_EVENT_TYPE(event) == GST_EVENT_FLUSH_STOP) {
            if (auto* old = static_cast<SampleSlot*>(data)->exchange(nullptr))
              gst_sample_unref(old);
          }
          return GST_PAD_PROBE_OK;
        },
        &media->latest, nullptr);
  }
#ifdef __linux__
  if (!media->stream) {
    auto location = "/proc/self/fd/" + std::to_string(fd);
    g_object_set(source, "location", location.c_str(), nullptr);
  }
#endif
  g_autoptr(GstBus) bus = gst_element_get_bus(pipeline);
  media->audio = std::make_unique<PlayerTrack>(owner->audio, bus);
  media->mixed = media->audio->mixed();
  g_signal_connect(demuxer, "pad-added", G_CALLBACK(link_stream),
                   media->mixed ? media->audio.get() : nullptr);
  g_signal_connect(demuxer, "no-more-pads", G_CALLBACK(check_video), pipeline);
  GstAppSinkCallbacks callbacks = {};
  callbacks.new_preroll = [](GstAppSink* sink, gpointer data) {
    return frame(sink, gst_app_sink_pull_preroll(sink), data);
  };
  callbacks.new_sample = [](GstAppSink* sink, gpointer data) {
    return frame(sink, gst_app_sink_pull_sample(sink), data);
  };
  gst_app_sink_set_callbacks(GST_APP_SINK(frames), &callbacks, &media->latest,
                             nullptr);
  g_autoptr(GSource) messages = gst_bus_create_watch(bus);
  if (!messages) return "unreadable";
  GstBusFunc heard = [](GstBus*, GstMessage* message, gpointer data) -> gboolean {
    auto* player = static_cast<Player*>(data);
    if (player->handle(message)) return G_SOURCE_CONTINUE;
    player->watch = nullptr;
#ifdef LALIA_MAC_FILMS
    if (GST_MESSAGE_TYPE(message) == GST_MESSAGE_ERROR && player->opening &&
        !player->sound_broke && player->retry_video())
      return G_SOURCE_REMOVE;
#endif
    player->fail(player->opening ? player->refusal() : "playback");
    return G_SOURCE_REMOVE;
  };
  g_source_set_callback(messages, reinterpret_cast<GSourceFunc>(heard), this,
                        nullptr);
  g_source_attach(messages, g_main_context_get_thread_default());
  watch = messages;
  if (gst_element_set_state(pipeline, GST_STATE_PAUSED) ==
      GST_STATE_CHANGE_FAILURE)
    return "unreadable";
  return nullptr;
}

#ifdef LALIA_MAC_FILMS
// Retry only the first preroll. Never take a second endpoint, and never
// let pipelines ask questions concurrently. Close or sleep can destroy
// this source and interrupt the stream even during the asynchronous stop.
bool Player::retry_video() {
  g_autoptr(GstElement) demuxer =
      gst_bin_get_by_name(GST_BIN(media->pipeline), "demux");
  if (software || !g_object_get_data(G_OBJECT(demuxer), "lalia-vt"))
    return false;
  software = true;
  media->stream->retire();
  static GSourceFuncs functions = {
      nullptr, nullptr,
      [](GSource*, GSourceFunc run, gpointer data) { return run(data); },
      nullptr, nullptr, nullptr};
  g_autoptr(GSource) source = g_source_new(&functions, sizeof(GSource));
  g_source_set_callback(
      source,
      [](gpointer data) -> gboolean {
        auto& player = *static_cast<Player*>(data);
        player.watch = nullptr;
        GstState state;
        if (gst_element_get_state(player.media->pipeline, &state, nullptr, 0) !=
                GST_STATE_CHANGE_SUCCESS ||
            state != GST_STATE_NULL) {
          player.fail(player.refusal());
          return G_SOURCE_REMOVE;
        }
        auto next = std::make_shared<Playback>();
        next->stream = player.media->stream->reopen();
        player.media = std::move(next);
        player.missing = false;
        player.format.clear();
        if (auto* error = player.preroll(player.media->stream->header(),
                                         sizeof(FilmStream::header)))
          player.fail(error);
        return G_SOURCE_REMOVE;
      },
      this, nullptr);
  g_source_attach(source, g_main_context_get_thread_default());
  watch = source;
  owner->run([old = media, ready = g_source_ref(source)] {
    gst_element_set_state(old->pipeline, GST_STATE_NULL);
    g_source_set_ready_time(ready, 0);
    g_source_unref(ready);
  });
  return true;
}
#endif

bool Player::emit(const char* event, const char* kind) {
  if (!owner->listening) return true;
  PlayerMap value{{"player", id},
                  {"revision", desired.revision},
                  {"event", std::string(event)}};
  if (kind) {
    value["kind"] = std::string(kind);
  } else {
    gint64 ns = 0;
    // A requested position is never evidence of actual alignment.
    if (phase != Phase::Ended) {
      // The bin reports the greatest sink position. An exhausted video
      // sink can already report the end while audio is still playing.
      g_autoptr(GstElement) sink = gst_bin_get_by_name(
          GST_BIN(media->pipeline), audio_only ? "output" : "frames");
      if (!sink || !gst_element_query_position(sink, GST_FORMAT_TIME, &ns) ||
          ns < 0)
        return false;
    }
    const auto now = g_get_monotonic_time();
    value["at_us"] = int64_t(now);
    value["position_ms"] = int64_t(phase == Phase::Ended ? duration : ns / GST_MSECOND);
    value["rate_milli"] = int64_t(applied.rate);
    value["playing"] = phase == Phase::Playing;
    if (g_str_equal(event, "aligned")) {
      value["move_ms"] = int64_t((now - requested_us) / 1000);
      value["mixed_output"] = media->mixed;
      if (phase == Phase::Playing && starting_us)
        value["play_ms"] = int64_t((now - starting_us) / 1000);
    }
    // Compare stream times at the texture handoff. The display compositor
    // and decoder can drop further pictures which the sink cannot count.
    if (phase == Phase::Playing && GST_CLOCK_TIME_IS_VALID(picture) &&
        static_cast<GstClockTime>(ns) > picture) {
      const auto late = gst_util_uint64_scale(ns - picture, 1000,
                                             applied.rate * GST_MSECOND);
      worst_ms = std::max<int64_t>(worst_ms, late);
    }
    if (now - pictures_us >= 5 * G_USEC_PER_SEC || phase == Phase::Ended ||
        (phase == Phase::Paused && g_str_equal(event, "aligned"))) {
      g_autoptr(GstElement) frames =
          gst_bin_get_by_name(GST_BIN(media->pipeline), "frames");
      g_autoptr(GstStructure) stats = gst_base_sink_get_stats(GST_BASE_SINK(frames));
      guint64 dropped, rendered;
      if (gst_structure_get_uint64(stats, "dropped", &dropped) &&
          gst_structure_get_uint64(stats, "rendered", &rendered)) {
        value["sink_dropped"] = int64_t(dropped);
        value["sink_rendered"] = int64_t(rendered);
        value["worst_ms"] = worst_ms;
      }
      pictures_us = now;
      worst_ms = 0;
    }
#ifdef LALIA_PLAYER_CHECK
    if (phase == Phase::Playing) {
      if (media->mixed) {
        g_autoptr(GstElement) sink =
            gst_bin_get_by_name(GST_BIN(media->pipeline), "output");
        g_autoptr(GstClock) clock =
            gst_pipeline_get_clock(GST_PIPELINE(media->pipeline));
        g_autoptr(GstClock) audio = gst_element_provide_clock(sink);
        if (!audio || audio != clock) return false;
      }
      screen->evidence(value);
      value["mixed"] = media->mixed;
    }
#endif
#ifdef LALIA_WATCH_CHECK
    if (phase == Phase::Playing && g_str_equal(event, "position")) {
      value["position_ns"] = int64_t(ns);
      screen->evidence(value);
    }
    if (g_str_equal(event, "aligned")) {
      value["reused_preroll"] = reused_preroll;
      if (phase == Phase::Paused && !paused_rgba.empty()) {
        value["pts_ns"] = int64_t(paused_pts);
        value["rgba"] = paused_rgba;
      }
    }
#endif
  }
  return owner->system.tell(std::move(value));
}

bool Player::present(bool clear) {
  g_autoptr(GstSample) sample = media->latest.exchange(nullptr);
#ifdef LALIA_WATCH_CHECK
  // Drain the real samples and keep reporting the sink clock as usual.
  if (frozen && !clear) return true;
  if (delay && clear) delay->clear();
  if (delay && !clear && sample) {
    if (!delay->apply(sample)) return false;
    if (!sample) return true;
  }
#endif
  if (!clear && !sample) return false;
  picture = GST_CLOCK_TIME_NONE;
  if (!clear) {
    const auto* segment = gst_sample_get_segment(sample);
    auto* buffer = gst_sample_get_buffer(sample);
    if (segment && segment->format == GST_FORMAT_TIME && buffer &&
        GST_BUFFER_PTS_IS_VALID(buffer))
      picture = gst_segment_to_stream_time(segment, GST_FORMAT_TIME,
                                           GST_BUFFER_PTS(buffer));
  }
  const bool shown = screen->show(clear ? nullptr : sample);
#ifdef LALIA_WATCH_CHECK
  if (phase == Phase::Paused && !clear && shown) {
    // The exact sample accepted by the texture, excluding stride padding.
    auto* buffer = gst_sample_get_buffer(sample);
    GstVideoInfo info;
    GstVideoFrame frame{};
    if (!GST_BUFFER_PTS_IS_VALID(buffer) ||
        !gst_video_info_from_caps(&info, gst_sample_get_caps(sample)) ||
        !gst_video_frame_map(&frame, &info, buffer, GST_MAP_READ))
      return false;
    g_autoptr(GChecksum) sum = g_checksum_new(G_CHECKSUM_SHA256);
    const auto* data = static_cast<const guint8*>(frame.data[0]);
    const int stride = GST_VIDEO_FRAME_PLANE_STRIDE(&frame, 0);
    for (int y = 0; y < info.height; ++y)
      g_checksum_update(sum, data + gsize(y) * stride, info.width * 4);
    paused_pts = GST_BUFFER_PTS(buffer);
    paused_rgba = std::to_string(info.width) + "x" +
                  std::to_string(info.height) + ":" + g_checksum_get_string(sum);
    gst_video_frame_unmap(&frame);
  }
#endif
  return shown;
}

bool Player::aligned(bool resumed) {
#ifdef LALIA_WATCH_CHECK
  reused_preroll = resumed;
  paused_rgba.clear();
#endif
  // A shorter video track can finish preroll at EOS while audio still
  // has time to play. Clear the previous picture, but let the pipeline
  // (all sinks, not just the video sink) decide when playback ends.
  const bool at_end = applied.position == duration;
  // A GAP event, like EOS, may preroll video without a sample.
  // On a direct resume the paused preroll was already presented. Keep
  // both that picture and the choice of clock until the next sample.
  if (!resumed || media->latest.load()) {
    audio_only = !at_end && !media->latest.load();
    if (!present(at_end || audio_only)) return false;
  }
  stalled = false;
  if (!aligned_once && !emit("aligned")) return false;
  aligned_once = true;
  emit("position");
  if (at_end && applied.playing) emit("ended");
  return true;
}

bool Player::start(Phase transition) {
  g_autoptr(GstElement) output =
      gst_bin_get_by_name(GST_BIN(media->pipeline), "output");
  held = Phase::Paused;
  if (output) {
    switch (media->audio->start(media->mixed)) {
      case PlayerTrack::Start::Wait:
        held = transition;
        return true;
      case PlayerTrack::Start::Reroute:
        return advance();
      case PlayerTrack::Start::Permitted:
        break;
    }
  }
  phase = transition;
  starting_us = g_get_monotonic_time();
  return gst_element_set_state(media->pipeline, GST_STATE_PLAYING) !=
         GST_STATE_CHANGE_FAILURE;
}

bool Player::reroute() {
  if (held != Phase::Paused) return start(held);
  if (phase != Phase::Playing || media->mixed == media->audio->mixed())
    return true;
  g_autoptr(GstElement) output =
      gst_bin_get_by_name(GST_BIN(media->pipeline), "output");
  if (!output) return true;
  routing = true;
  return advance();
}

bool Player::advance() {
  // A replacement flushes the pending pull. Changing the audio route
  // still requires a settled pause; start() checks it again before play.
  if (media->stream && phase == Phase::Seeking) return seek();
  if (phase == Phase::Playing || phase == Phase::Ended) {
    phase = Phase::Pausing;
    const auto result = gst_element_set_state(media->pipeline, GST_STATE_PAUSED);
    // The sinks have stopped playing even if PAUSED is asynchronous:
    // another preroll buffer may require an outstanding network read.
    if (result != GST_STATE_CHANGE_FAILURE) media->audio->stopped();
    switch (result) {
      case GST_STATE_CHANGE_ASYNC:
        return true;
      case GST_STATE_CHANGE_SUCCESS:
        phase = Phase::Paused;
        break;
      default:
        return false;
    }
  }
  if (phase != Phase::Paused) return true;
  if (routing) {
    routing = false;
    g_autoptr(GstElement) sink = gst_bin_get_by_name(
        GST_BIN(media->pipeline), audio_only ? "output" : "frames");
    gint64 position;
    if (!sink || !gst_element_query_position(sink, GST_FORMAT_TIME, &position) ||
        position < 0)
      return false;
    desired.position = std::min<int64_t>(position / GST_MSECOND, duration);
  }
  if (!media->route()) return false;
  return seek();
}

bool Player::seek() {
  applied = desired;
  if (!media->stream) {
    phase = Phase::Seeking;
    if (auto* sample = media->latest.exchange(nullptr)) gst_sample_unref(sample);
    return media->seek(applied);
  }
  phase = Phase::Sending;
  owner->run([playback = media, target = applied] {
    if (!playback->seek(target)) {
      GST_ELEMENT_ERROR(playback->pipeline, RESOURCE, SEEK,
                        ("Stream seek failed"), (nullptr));
      return;
    }
    gst_element_post_message(
        playback->pipeline,
        gst_message_new_application(GST_OBJECT(playback->pipeline),
                                    gst_structure_new_empty("lalia-seek-sent")));
  });
  return true;
}

bool Player::settled() {
  if (media->stream) {
    // ASYNC_DONE may be queued from before the last flush. Conversely,
    // the new preroll may already be ready by the time the worker replies.
    GstState current;
    const auto state =
        gst_element_get_state(media->pipeline, &current, nullptr, 0);
    if (state == GST_STATE_CHANGE_ASYNC) return true;
    if (state != GST_STATE_CHANGE_SUCCESS || current != GST_STATE_PAUSED)
      return false;
  }
  const bool paused = phase == Phase::Pausing;
  phase = Phase::Paused;
  if (paused || desired.revision != applied.revision) return advance();
  if (applied.playing && applied.position < duration)
    return start(Phase::Starting);
  return aligned();
}

bool Player::handle(GstMessage* message) {
  auto* pipeline = media->pipeline;
  switch (GST_MESSAGE_TYPE(message)) {
    case GST_MESSAGE_ERROR: {
      g_autoptr(GError) error = nullptr;
      gst_message_parse_error(message, &error, nullptr);
      // Message text and debug details can include private paths or tags.
      if (error)
        g_message("Video playback failed: %s (%d)",
                  g_quark_to_string(error->domain), error->code);
      missing = g_error_matches(error, GST_STREAM_ERROR,
                                GST_STREAM_ERROR_CODEC_NOT_FOUND);
      sound_broke = from_track(pipeline, message, "audio");
      format = refused_format(pipeline, message);
      return false;
    }
    case GST_MESSAGE_BUFFERING:
      if (phase == Phase::Playing) {
        gint percent;
        gst_message_parse_buffering(message, &percent);
        if (stalled != (percent < 100)) {
          stalled = percent < 100;
          emit(stalled ? "stalled" : "resumed");
        }
      }
      break;
    case GST_MESSAGE_APPLICATION:
      if (phase == Phase::Sending &&
          gst_message_has_name(message, "lalia-seek-sent")) {
        phase = Phase::Seeking;
        return desired.revision != applied.revision ? seek() : settled();
      }
      if (gst_message_has_name(message, "lalia-route")) return reroute();
      if (gst_message_has_name(message, "lalia-slow")) return emit("slow");
#ifdef LALIA_PLAYER_CHECK
      if (gst_message_has_name(message, "lalia-starved")) return emit("starved");
#endif
      // A prerolled sink cannot drain until the other one prerolls.
      // Recheck on the player's thread in case a flush freed the queue.
      if ((phase == Phase::Opening || phase == Phase::Sending ||
           phase == Phase::Seeking) &&
          gst_message_has_name(message, "lalia-full") &&
          at_capacity(GST_ELEMENT(GST_MESSAGE_SRC(message)))) {
        g_message("Video preroll exceeded the compressed track limit");
        return false;
      }
      if (phase == Phase::Playing &&
          gst_message_has_name(message, "lalia-frame") && media->latest.load()) {
        if (!present()) return false;
        audio_only = false;
        emit("position");
      }
      break;
    case GST_MESSAGE_ASYNC_DONE:
      if (GST_MESSAGE_SRC(message) != GST_OBJECT(pipeline)) break;
      if (phase == Phase::Opening) {
        g_autoptr(GstElement) frames =
            gst_bin_get_by_name(GST_BIN(pipeline), "frames");
        g_autoptr(GstPad) sink = gst_element_get_static_pad(frames, "sink");
        g_autoptr(GstCaps) caps = gst_pad_get_current_caps(sink);
        gint64 ns;
        gint width, height;
        if (!caps ||
            !gst_element_query_duration(pipeline, GST_FORMAT_TIME, &ns) ||
            ns < GST_MSECOND ||
            !gst_structure_get_int(gst_caps_get_structure(caps, 0), "width",
                                   &width) ||
            !gst_structure_get_int(gst_caps_get_structure(caps, 0), "height",
                                   &height))
          return false;
        PlayerMap metadata;
        metadata["pixel_width"] = int64_t(width);
        gint numerator, denominator;
        if (gst_structure_get_fraction(gst_caps_get_structure(caps, 0),
                                       "framerate", &numerator, &denominator)) {
          metadata["fps_n"] = int64_t(numerator);
          metadata["fps_d"] = int64_t(denominator);
        }
        g_autoptr(GstElement) demuxer =
            gst_bin_get_by_name(GST_BIN(pipeline), "demux");
        if (const auto* codec_name = static_cast<const char*>(
                g_object_get_data(G_OBJECT(demuxer), "lalia-codec")))
          metadata["video_codec"] = std::string(codec_name);
        // The picture of a DVD has pixels that are not square.
        gint across, down;
        if (gst_structure_get_fraction(gst_caps_get_structure(caps, 0),
                                       "pixel-aspect-ratio", &across, &down) &&
            across > 0 && down > 0)
          width = std::max<gint>(1, gst_util_uint64_scale_round(width, across, down));
        duration = ns / GST_MSECOND;
        screen = owner->system.screen();
        if (!screen || !present()) return false;
        metadata["texture"] = screen->id();
        metadata["width"] = int64_t(width);
        metadata["height"] = int64_t(height);
        metadata["duration_ms"] = int64_t(duration);
        const auto* status = audio_status(pipeline);
        if (g_str_equal(status, "none")) {
          media->mixed = false;
          const auto* refused = static_cast<const char*>(
              g_object_get_data(G_OBJECT(demuxer), refused_sound));
          if (refused) {
            status = "refused";
            if (*refused) metadata["audio_format"] = std::string(refused);
          }
        }
        metadata["audio"] = std::string(status);
        phase = Phase::Paused;
        answer(nullptr, std::move(metadata));
      } else if (phase == Phase::Pausing || phase == Phase::Seeking) {
        return settled();
      }
      break;
    case GST_MESSAGE_STATE_CHANGED:
      if ((phase == Phase::Starting || phase == Phase::Resuming) &&
          GST_MESSAGE_SRC(message) == GST_OBJECT(pipeline)) {
        GstState current;
        gst_message_parse_state_changed(message, nullptr, &current, nullptr);
        if (current == GST_STATE_PLAYING) {
          const bool resumed = phase == Phase::Resuming;
          phase = Phase::Playing;
          if (desired.revision != applied.revision) return advance();
          if (!reroute()) return false;
          if (phase != Phase::Playing) return true;
          return aligned(resumed);
        }
      }
      break;
    case GST_MESSAGE_EOS:
      if (phase == Phase::Opening) return false;
      if (phase == Phase::Playing) {
        media->audio->stopped();
        phase = Phase::Ended;
        emit("ended");
      }
      break;
    default:
      break;
  }
  return true;
}

}  // namespace

bool knows_method(const std::string& method) {
#ifdef LALIA_PLAYER_CHECK
  if (method == "starve" || method == "refill") return true;
#endif
#ifdef LALIA_WATCH_CHECK
  if (method == "freeze" || method == "lag") return true;
#endif
  return method == "close" || method == "open" || method == "target" ||
         method == "volume";
}

void call_players(Players& players, const std::string& method,
                  const PlayerMap& args, PlayerReply reply) {
  const auto reject = [&reply](const char* code) { reply(code, {}); };
  const auto id = integer(args, "player");
  const auto revision = integer(args, "revision");
#ifdef LALIA_PLAYER_CHECK
  if (method == "starve" || method == "refill") {
    const auto it = players.active.find(id);
    if (it == players.active.end()) return reject("closed");
    auto& player = *it->second;
    auto* pipeline = player.media->pipeline;
    g_autoptr(GstElement) frames =
        gst_bin_get_by_name(GST_BIN(pipeline), "frames");
    g_autoptr(GstPad) pad = gst_element_get_static_pad(frames, "sink");
    if (method == "starve") {
      if (player.phase != Phase::Playing || player.starvation)
        return reject("not-playing");
      // Hold the next decoded frame until after the voice ready reply.
      player.starvation = gst_pad_add_probe(
          pad, static_cast<GstPadProbeType>(GST_PAD_PROBE_TYPE_BLOCK |
                                            GST_PAD_PROBE_TYPE_BUFFER),
          [](GstPad* pad, GstPadProbeInfo*, gpointer) {
            g_autoptr(GstElement) sink = gst_pad_get_parent_element(pad);
            gst_element_post_message(
                sink, gst_message_new_application(
                          GST_OBJECT(sink), gst_structure_new_empty("lalia-starved")));
            return GST_PAD_PROBE_OK;
          },
          nullptr, nullptr);
    } else {
      GstState pending;
      if (!player.starvation || player.phase != Phase::Pausing ||
          gst_element_get_state(pipeline, nullptr, &pending, 0) !=
              GST_STATE_CHANGE_ASYNC ||
          pending != GST_STATE_PAUSED)
        return reject("not-waiting-for-preroll");
      gst_pad_remove_probe(pad, player.starvation);
      player.starvation = 0;
    }
    return reply(nullptr, {});
  }
#endif
#ifdef LALIA_WATCH_CHECK
  if (method == "freeze" || method == "lag") {
    const auto it = players.active.find(id);
    if (it == players.active.end() || it->second->phase != Phase::Paused)
      return reject("not-paused");
    it->second->frozen = method == "freeze";
    if (method == "lag") it->second->delay = std::make_unique<CardDelay>();
    PlayerMap evidence;
    it->second->screen->evidence(evidence);
    return reply(nullptr, std::move(evidence));
  }
#endif
  if (id <= 0 || ((method == "open" || method == "target") && revision < 0))
    return reject("invalid");
  auto& active = players.active;
  if (method == "open") {
    const auto film = integer(args, "film");
#ifdef __linux__
    auto* path = field<std::string>(args, "path");
    if (!path == (film < 0)) return reject("invalid");
    auto* stamp = field<std::string>(args, "stamp");
    if (args.count("stamp") && !stamp) return reject("invalid");
#else
    if (film < 0) return reject("invalid");
#endif
    if (!players.listening) return reject("closed");
    if (active.count(id) || active.size() >= 2) return reject("busy");
    auto* player = new Player(&players, id, revision, std::move(reply));
    active[id].reset(player);
    players.system.hold(true);
#ifdef __linux__
    if (path) {
      if (const auto* error = player->open_file(path->c_str(), stamp))
        player->fail(error);
      return;
    }
#endif
    if (const auto* error = player->open_film(integer(args, "session"), film,
                                              integer(args, "size")))
      player->fail(error);
    return;
  }
  if (method == "close") {
    players.remove(id);
  } else {
    if (!active.count(id)) return reject("closed");
    auto* player = active.at(id).get();
    if (player->opening) return reject("busy");
    if (method == "volume") {
      const auto level = integer(args, "level");
      auto* muted = field<bool>(args, "muted");
      if (level < 0 || level > 100 || !muted) return reject("invalid");
      g_autoptr(GstElement) gain =
          gst_bin_get_by_name(GST_BIN(player->media->pipeline), "gain");
      // A video-only player accepts the same controls as one with audio.
      if (gain)
        g_object_set(gain, "volume", level / 100.0, "mute",
                     *muted, nullptr);
    } else if (revision > player->desired.revision) {
      const auto position = integer(args, "position_ms");
      const auto rate = integer(args, "rate_milli");
      auto* playing = field<bool>(args, "playing");
      if (position < 0 || position > player->duration || rate < 250 ||
          rate > 4000 || !playing)
        return reject("invalid");
      player->requested_us = g_get_monotonic_time();
      player->starting_us = 0;
      player->desired = {revision, position, rate,
                         *playing};
      player->routing = false;
      player->held = Phase::Paused;
      player->aligned_once = false;
      // Only a settled paused player can reuse its preroll. A seek
      // in progress may not have presented anything yet. Seeking again
      // on Play can cost a whole GOP while the room moves on.
      const bool resume = player->phase == Phase::Paused &&
                          player->desired.playing && position < player->duration &&
                          position == player->applied.position &&
                          rate == player->applied.rate;
      if (resume) player->applied = player->desired;
      if (!(resume ? player->start(Phase::Resuming) : player->advance())) {
        player->fail("playback");
        return reject("playback");
      }
    }
  }
  reply(nullptr, {});
}

std::unique_ptr<Players, void (*)(Players*)> make_players(
    PlayerSystem& system, std::shared_ptr<MediaBus> audio) {
  return {new Players(system, std::move(audio)),
          [](Players* players) { delete players; }};
}

void listen_to_players(Players& players, bool on) {
  players.listening = on;
  if (on) return;
  players.active.clear();
  players.system.hold(false);
}

// Nobody wants a film to start with the lid.
void sleep_players(Players& players) {
  while (!players.active.empty())
    players.active.begin()->second->fail("asleep");
}

bool init_player(const char* folder) {
  available = init_media(folder);
  if (!available) g_message("Local video playback unavailable");
  return available;
}

bool media_available() { return available; }
