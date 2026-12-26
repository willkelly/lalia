#include "player.h"

#include <dlfcn.h>
#include <fcntl.h>
#include <glib-unix.h>
#include <glib/gstdio.h>
#include <gst/app/gstappsink.h>
#include <gst/pbutils/pbutils.h>
#ifdef LALIA_WATCH_CHECK
#include <gst/video/video.h>

#include "card_delay.h"
#endif
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <cstring>
#include <functional>
#include <map>
#include <memory>
#include <string>
#include <utility>

#include "media_bus.h"
#include "sleep_lock.h"
#include "stream_input.h"
#include "tempo.h"
#include "video_texture.h"

namespace {

// If a track is the reason, [format] names it for the person.
void reject(FlMethodCall* call, const char* code,
            const char* format = nullptr) {
  g_autoptr(FlValue) name = format ? fl_value_new_string(format) : nullptr;
  fl_method_call_respond_error(call, code, nullptr, name, nullptr);
}

void number(FlValue* map, const char* key, int64_t n) {
  fl_value_set_string_take(map, key, fl_value_new_int(n));
}

#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
void displayed_frame(FlValue* map, VideoTexture* texture) {
  const auto frame = video_texture_displayed(texture);
  number(map, "displayed_at_us", frame.read_at_us);
  if (GST_CLOCK_TIME_IS_VALID(frame.pts)) {
    number(map, "displayed_ns", frame.pts);
    number(map, "copied_at_us", frame.copied_at_us);
  }
}
#endif

FlValue* field(FlValue* args, const char* name, FlValueType type) {
  if (!args || fl_value_get_type(args) != FL_VALUE_TYPE_MAP) return nullptr;
  auto* value = fl_value_lookup_string(args, name);
  return value && fl_value_get_type(value) == type ? value : nullptr;
}

int64_t integer(FlValue* args, const char* name) {
  auto* value = field(args, name, FL_VALUE_TYPE_INT);
  return value ? fl_value_get_int(value) : -1;
}

bool available = false;

// Who must act if a part of the player is missing: a package brings them
// all, and otherwise they are the system's.
#ifdef LALIA_GST_PLUGINS
const char* const incomplete = "package";
#else
const char* const incomplete = "decoder";
#endif

bool init_media() {
#ifdef LALIA_GST_PLUGINS
  // Before GTK and Flutter start threads. Do not import the host's
  // registry, user plug-ins, or an arbitrary search path into the player.
  g_autofree char* dir = g_dir_make_tmp("lalia-registry-XXXXXX", nullptr);
  if (!dir) return false;
  g_autofree char* cache = g_build_filename(dir, "registry.bin", nullptr);
  g_auto(GStrv) saved = g_get_environ();
  const char* paths[] = {"GST_PLUGIN_PATH", "GST_PLUGIN_PATH_1_0",
                         "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0",
                         "GST_REGISTRY_1_0"};
  for (auto* key : paths) g_setenv(key, "", TRUE);
  g_setenv("GST_REGISTRY_1_0", cache, TRUE);
  // Nothing is searched, so no scanner of the system may start either.
  gst_registry_fork_set_enabled(FALSE);
  const bool ready = gst_init_check(nullptr, nullptr, nullptr);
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
  // The package may lie in any folder, and may be moved.
  g_autofree char* program = g_file_read_link("/proc/self/exe", nullptr);
  if (!program) return false;
  g_autofree char* folder = g_path_get_dirname(program);
  g_auto(GStrv) modules = g_strsplit(LALIA_GST_PLUGINS, ":", -1);
  for (auto p = modules; *p; ++p) {
    g_autofree char* path = g_canonicalize_filename(*p, folder);
    g_autoptr(GstPlugin) plugin = gst_plugin_load_file(path, nullptr);
    if (!plugin) {
      g_message("Cannot load %s", *p);
      return false;
    }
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
bool replace_output(GstElement* bin, MediaTrack* mixed) {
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

void link_stream(GstElement* demuxer, GstPad* pad, MediaTrack* mixed) {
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
  if (video)
    description += " ! capsfilter caps=\"video/x-raw,width=(int)[1,4096],"
                   "height=(int)[1,4096]\"";
  else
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

// Only the most recent sample crosses threads. The GTK loop decides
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

struct Players;

// Streaming threads and a flushing seek may outlive the channel player.
// Keep just the native pipeline and its callback data until they stop.
struct Playback {
  GstElement* pipeline = nullptr;
  SampleSlot latest{nullptr};
  std::unique_ptr<StreamInput> stream;
  std::unique_ptr<MediaTrack> audio;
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
  FlMethodCall* opening;
  int fd = -1;
  std::shared_ptr<Playback> media = std::make_shared<Playback>();
  guint watch = 0;
  VideoTexture* texture = nullptr;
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

  Player(Players* owner, int64_t id, int64_t revision, FlMethodCall* call)
      : owner(owner),
        id(id),
        desired{revision},
        applied{revision},
        opening(FL_METHOD_CALL(g_object_ref(call))) {}
  ~Player();
  const char* open_file(const char* path, FlValue* stamp);
  const char* open_film(int64_t session, int64_t film, int64_t size);
  const char* preroll(const unsigned char* header, size_t size);
  bool advance();
  bool seek();
  bool settled();
  bool reroute();
  bool start(Phase transition);
  bool handle(GstMessage* message);
  bool emit(const char* event, const char* kind = nullptr);
  bool aligned(bool resumed = false);
  bool present(bool clear = false);
  void fail(const char* code);
  const char* refusal();
};

struct Players {
  std::shared_ptr<MediaBus> audio = std::make_shared<MediaBus>();
  FlTextureRegistrar* registrar;
  FlEventChannel* events;
  FlMethodChannel* methods;
  bool listening = false;
  std::map<int64_t, std::unique_ptr<Player>> active;
  // No player outlives a sleep: nobody wants a film to start with the lid.
  SleepLock sleep{[this]() {
    while (!active.empty()) active.begin()->second->fail("asleep");
  }};
  void remove(int64_t id) {
    active.erase(id);
    if (active.empty()) sleep.release();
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

  // The Linux embedder looks up textures by borrowed pointer on the
  // raster thread. Unregistering is not a raster fence. Keep two reusable
  // slots registered. We drop our references on close. The registrar
  // holds its own until engine shutdown has joined that thread.
  VideoTexture* slots[2] = {};
  VideoTexture* acquire() {
    for (auto& slot : slots) {
      if (!slot) {
        g_autoptr(VideoTexture) texture = video_texture_new();
        if (!fl_texture_registrar_register_texture(registrar,
                                                   FL_TEXTURE(texture)))
          return nullptr;
        slot = static_cast<VideoTexture*>(g_object_ref(texture));
      }
      bool busy = false;
      for (auto& entry : active) busy |= entry.second->texture == slot;
      if (!busy) return slot;
    }
    return nullptr;
  }

  ~Players() {
    active.clear();
    // Only view destruction joins the workers, after interrupting all
    // pending reads. A channel close never waits for a pipeline.
    g_thread_pool_free(workers, FALSE, TRUE);
    for (auto* slot : slots)
      if (slot) g_object_unref(slot);
    fl_method_channel_set_method_call_handler(methods, nullptr, nullptr,
                                              nullptr);
    fl_event_channel_set_stream_handlers(events, nullptr, nullptr, nullptr,
                                         nullptr);
    g_object_unref(events);
    g_object_unref(methods);
    g_object_unref(registrar);
  }
};

Player::~Player() {
  if (watch) g_source_remove(watch);
  if (texture) present(true);
  if (media->stream) {
    media->stream->interrupt();
    if (media->pipeline) {
      // Shutdown wakes a blocked pull. Leave the last reference (and thus
      // the join of GStreamer's tasks) to this worker or a pending seek.
      owner->run([playback = std::move(media)]() mutable { playback.reset(); });
    }
  }
  media.reset();
  if (fd >= 0) close(fd);
  if (opening) {
    reject(opening, "closed");
    g_object_unref(opening);
  }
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

void Player::fail(const char* code) {
  if (opening) {
    reject(opening, code, format.empty() ? nullptr : format.c_str());
    g_clear_object(&opening);
  } else {
    emit("error", code);
  }
  owner->remove(id);
}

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

const char* Player::open_file(const char* path, FlValue* stamp) {
  // Hold the actual file, not a name which can be replaced while playing.
  // Neither the path nor media metadata is interpreted as a URI or pipeline.
  if (!g_path_is_absolute(path)) return "invalid";
  fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
  struct stat info;
  if (fd < 0 || fstat(fd, &info) != 0 || !S_ISREG(info.st_mode))
    return "unreadable";
  if (stamp && file_stamp(info) != fl_value_get_string(stamp))
    return "unreadable";
  if (!available) return incomplete;
  unsigned char header[12];
  auto size = pread(fd, header, sizeof(header), 0);
  if (size < 0) return "unreadable";
  return preroll(header, size);
}

// The core gives the socket of a film to the first who asks, so its number
// never passes through the app. Dart has loaded the library before.
int take_film(int64_t session, int64_t film) {
  using Take = int (*)(uint64_t, uint32_t);
  static const auto take = [] {
    auto* core = dlopen("liblalia_api.so", RTLD_NOW | RTLD_NOLOAD);
    return core ? reinterpret_cast<Take>(dlsym(core, "lalia_take_film"))
                : nullptr;
  }();
  return take ? take(session, film) : -1;
}

const char* Player::open_film(int64_t session, int64_t film, int64_t size) {
  if (!available) return incomplete;
  const int socket = take_film(session, film);
  if (socket < 0) return "unreadable";
  media->stream = std::make_unique<StreamInput>(socket, std::max<int64_t>(size, 0));
  if (auto* error = media->stream->start()) return error;
  watch = g_unix_fd_add(
      media->stream->descriptor(), G_IO_IN,
      [](int, GIOCondition, gpointer data) -> gboolean {
        auto* player = static_cast<Player*>(data);
        auto& stream = *player->media->stream;
        auto status = stream.probe();
        if (status == G_IO_STATUS_AGAIN) return G_SOURCE_CONTINUE;
        player->watch = 0;
        auto* error = status == G_IO_STATUS_NORMAL
                          ? player->preroll(stream.header, sizeof(stream.header))
                          : "unreadable";
        if (error) player->fail(error);
        return G_SOURCE_REMOVE;
      },
      this);
  return watch ? nullptr : "unreadable";
}

const char* Player::preroll(const unsigned char* header, size_t size) {
  auto* demux = container(header, size);
  if (!demux) return "unsupported";
  g_autoptr(GError) error = nullptr;
  std::string description = media->stream ? "appsrc" : "filesrc";
  description += std::string(" name=input ! ") + demux +
      " name=demux multiqueue name=tracks max-size-time=0 "
      "videoconvert name=video ! video/x-raw,format=RGBA,"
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
        sink, GST_PAD_PROBE_TYPE_EVENT_FLUSH,
        [](GstPad*, GstPadProbeInfo* info, gpointer data) {
          auto* event = GST_PAD_PROBE_INFO_EVENT(info);
          if (GST_EVENT_TYPE(event) == GST_EVENT_FLUSH_STOP) {
            if (auto* old = static_cast<SampleSlot*>(data)->exchange(nullptr))
              gst_sample_unref(old);
          }
          return GST_PAD_PROBE_OK;
        },
        &media->latest, nullptr);
  } else {
    auto location = "/proc/self/fd/" + std::to_string(fd);
    g_object_set(source, "location", location.c_str(), nullptr);
  }
  g_autoptr(GstBus) bus = gst_element_get_bus(pipeline);
  media->audio = std::make_unique<MediaTrack>(owner->audio, bus);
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
  watch = gst_bus_add_watch(
      bus,
      [](GstBus*, GstMessage* message, gpointer data) -> gboolean {
        auto* player = static_cast<Player*>(data);
        if (player->handle(message)) return G_SOURCE_CONTINUE;
        player->watch = 0;
        player->fail(player->opening ? player->refusal() : "playback");
        return G_SOURCE_REMOVE;
      },
      this);
  if (!watch || gst_element_set_state(pipeline, GST_STATE_PAUSED) ==
                    GST_STATE_CHANGE_FAILURE)
    return "unreadable";
  return nullptr;
}

bool Player::emit(const char* event, const char* kind) {
  if (!owner->listening) return true;
  g_autoptr(FlValue) value = fl_value_new_map();
  number(value, "player", id);
  number(value, "revision", desired.revision);
  fl_value_set_string_take(value, "event", fl_value_new_string(event));
  if (kind) {
    fl_value_set_string_take(value, "kind", fl_value_new_string(kind));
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
    number(value, "at_us", g_get_monotonic_time());
    number(value, "position_ms",
           phase == Phase::Ended ? duration : ns / GST_MSECOND);
    number(value, "rate_milli", applied.rate);
    fl_value_set_string_take(value, "playing",
                             fl_value_new_bool(phase == Phase::Playing));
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
      displayed_frame(value, texture);
      fl_value_set_string_take(value, "mixed", fl_value_new_bool(media->mixed));
    }
#endif
#ifdef LALIA_WATCH_CHECK
    if (phase == Phase::Playing && g_str_equal(event, "position")) {
      number(value, "position_ns", ns);
      displayed_frame(value, texture);
    }
    if (g_str_equal(event, "aligned")) {
      fl_value_set_string_take(value, "reused_preroll",
                               fl_value_new_bool(reused_preroll));
      if (phase == Phase::Paused && !paused_rgba.empty()) {
        number(value, "pts_ns", paused_pts);
        fl_value_set_string_take(value, "rgba",
                                 fl_value_new_string(paused_rgba.c_str()));
      }
    }
#endif
  }
  return fl_event_channel_send(owner->events, value, nullptr, nullptr);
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
  if (clear) {
    video_texture_clear(texture);
  } else if (!sample || !video_texture_push(texture, sample)) {
    return false;
  }
#ifdef LALIA_WATCH_CHECK
  if (phase == Phase::Paused && !clear) {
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
  return fl_texture_registrar_mark_texture_frame_available(owner->registrar,
                                                           FL_TEXTURE(texture));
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
      case MediaTrack::Start::Wait:
        held = transition;
        return true;
      case MediaTrack::Start::Reroute:
        return advance();
      case MediaTrack::Start::Permitted:
        break;
    }
  }
  phase = transition;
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
      // Recheck on the GTK thread in case a flush freed the queue.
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
        // The picture of a DVD has pixels that are not square.
        gint across, down;
        if (gst_structure_get_fraction(gst_caps_get_structure(caps, 0),
                                       "pixel-aspect-ratio", &across, &down) &&
            across > 0 && down > 0)
          width = std::max<gint>(1, gst_util_uint64_scale_round(width, across, down));
        duration = ns / GST_MSECOND;
        texture = owner->acquire();
        if (!texture || !present()) return false;
        g_autoptr(FlValue) metadata = fl_value_new_map();
        number(metadata, "texture", fl_texture_get_id(FL_TEXTURE(texture)));
        number(metadata, "width", width);
        number(metadata, "height", height);
        number(metadata, "duration_ms", duration);
        const auto* status = audio_status(pipeline);
        if (g_str_equal(status, "none")) media->mixed = false;
        g_autoptr(GstElement) demuxer =
            gst_bin_get_by_name(GST_BIN(pipeline), "demux");
        const auto* refused = static_cast<const char*>(
            g_object_get_data(G_OBJECT(demuxer), refused_sound));
        if (refused && g_str_equal(status, "none")) {
          status = "refused";
          if (*refused)
            fl_value_set_string_take(metadata, "audio_format",
                                     fl_value_new_string(refused));
        }
        fl_value_set_string_take(metadata, "audio", fl_value_new_string(status));
        phase = Phase::Paused;
        fl_method_call_respond_success(opening, metadata, nullptr);
        g_clear_object(&opening);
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

void call(FlMethodChannel*, FlMethodCall* request, gpointer data) {
  auto* players = static_cast<Players*>(data);
  auto* args = fl_method_call_get_args(request);
  const auto id = integer(args, "player");
  const auto revision = integer(args, "revision");
  const std::string method = fl_method_call_get_name(request);
#ifdef LALIA_PLAYER_CHECK
  if (method == "starve" || method == "refill") {
    const auto it = players->active.find(id);
    if (it == players->active.end()) return reject(request, "closed");
    auto& player = *it->second;
    auto* pipeline = player.media->pipeline;
    g_autoptr(GstElement) frames =
        gst_bin_get_by_name(GST_BIN(pipeline), "frames");
    g_autoptr(GstPad) pad = gst_element_get_static_pad(frames, "sink");
    if (method == "starve") {
      if (player.phase != Phase::Playing || player.starvation)
        return reject(request, "not-playing");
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
        return reject(request, "not-waiting-for-preroll");
      gst_pad_remove_probe(pad, player.starvation);
      player.starvation = 0;
    }
    fl_method_call_respond_success(request, nullptr, nullptr);
    return;
  }
#endif
#ifdef LALIA_WATCH_CHECK
  if (method == "freeze" || method == "lag") {
    const auto it = players->active.find(id);
    if (it == players->active.end() || it->second->phase != Phase::Paused)
      return reject(request, "not-paused");
    it->second->frozen = method == "freeze";
    if (method == "lag") it->second->delay = std::make_unique<CardDelay>();
    g_autoptr(FlValue) evidence = fl_value_new_map();
    displayed_frame(evidence, it->second->texture);
    fl_method_call_respond_success(request, evidence, nullptr);
    return;
  }
#endif
  if (method != "close" && method != "open" && method != "target" &&
      method != "volume") {
    fl_method_call_respond_not_implemented(request, nullptr);
    return;
  }
  if (id <= 0 || ((method == "open" || method == "target") && revision < 0))
    return reject(request, "invalid");
  auto& active = players->active;
  if (method == "open") {
    auto* path = field(args, "path", FL_VALUE_TYPE_STRING);
    const auto film = integer(args, "film");
    if (!path == (film < 0)) return reject(request, "invalid");
    auto* stamp = fl_value_lookup_string(args, "stamp");
    if (stamp && fl_value_get_type(stamp) != FL_VALUE_TYPE_STRING)
      return reject(request, "invalid");
    if (!players->listening) return reject(request, "closed");
    if (active.count(id) || active.size() >= 2) return reject(request, "busy");
    auto* player = new Player(players, id, revision, request);
    active[id].reset(player);
    players->sleep.hold();
    if (const auto* error =
            path ? player->open_file(fl_value_get_string(path), stamp)
                 : player->open_film(integer(args, "session"), film,
                                     integer(args, "size")))
      player->fail(error);
    return;
  }
  if (method == "close") {
    players->remove(id);
  } else {
    if (!active.count(id)) return reject(request, "closed");
    auto* player = active.at(id).get();
    if (player->opening) return reject(request, "busy");
    if (method == "volume") {
      const auto level = integer(args, "level");
      auto* muted = field(args, "muted", FL_VALUE_TYPE_BOOL);
      if (level < 0 || level > 100 || !muted) return reject(request, "invalid");
      g_autoptr(GstElement) gain =
          gst_bin_get_by_name(GST_BIN(player->media->pipeline), "gain");
      // A video-only player accepts the same controls as one with audio.
      if (gain)
        g_object_set(gain, "volume", level / 100.0, "mute",
                     fl_value_get_bool(muted), nullptr);
    } else if (revision > player->desired.revision) {
      const auto position = integer(args, "position_ms");
      const auto rate = integer(args, "rate_milli");
      auto* playing = field(args, "playing", FL_VALUE_TYPE_BOOL);
      if (position < 0 || position > player->duration || rate < 250 ||
          rate > 4000 || !playing)
        return reject(request, "invalid");
      player->desired = {revision, position, rate,
                         !!fl_value_get_bool(playing)};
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
        return reject(request, "playback");
      }
    }
  }
  fl_method_call_respond_success(request, nullptr, nullptr);
}

}  // namespace

void init_player() {
  available = init_media();
  if (!available) g_message("Local video playback unavailable");
}

bool media_available() { return available; }

std::shared_ptr<MediaBus> register_player(FlView* view) {
  auto* engine = fl_view_get_engine(view);
  auto* messenger = fl_engine_get_binary_messenger(engine);
  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  auto* players = new Players();
  players->registrar = FL_TEXTURE_REGISTRAR(
      g_object_ref(fl_engine_get_texture_registrar(engine)));
  players->methods =
      fl_method_channel_new(messenger, "lalia/player", FL_METHOD_CODEC(codec));
  players->events = fl_event_channel_new(messenger, "lalia/player/events",
                                         FL_METHOD_CODEC(codec));
  fl_method_channel_set_method_call_handler(players->methods, call, players,
                                            nullptr);
  fl_event_channel_set_stream_handlers(
      players->events,
      [](FlEventChannel*, FlValue*, gpointer data) -> FlMethodErrorResponse* {
        static_cast<Players*>(data)->listening = true;
        return nullptr;
      },
      [](FlEventChannel*, FlValue*, gpointer data) -> FlMethodErrorResponse* {
        auto* players = static_cast<Players*>(data);
        players->listening = false;
        players->active.clear();
        players->sleep.release();
        return nullptr;
      },
      players, nullptr);
  g_object_set_data_full(G_OBJECT(view), "lalia-players", players,
                         [](gpointer data) { delete static_cast<Players*>(data); });
  g_signal_connect(view, "destroy", G_CALLBACK(close_players), nullptr);
  return players->audio;
}

void close_players(FlView* view) {
  g_object_set_data(G_OBJECT(view), "lalia-players", nullptr);
}
