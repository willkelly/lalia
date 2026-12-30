#pragma once

#include <gst/pbutils/pbutils.h>
#include <gst/tag/tag.h>

#include <cstring>
#include <set>
#include <string>
#include <tuple>
#include <vector>

// One list in demuxer order, including tracks we cannot play. Only read
// individual track tags: the title of the film is not a track title.
struct SoundTrack {
  int number;
  bool playable;
  std::string format;
  std::string language, name, title;
  int channels = 0;
  bool preferred = false, commentary = false;

  // qtdemux passes the MP4 track title as a private 'name' box. Never
  // trust the box's own length or interpret any other private data.
  void mp4_title(const GstTagList* tags) {
    for (guint i = 0; i < gst_tag_list_get_tag_size(tags, "private-qt-tag");
         ++i) {
      g_autoptr(GstSample) sample = nullptr;
      if (!gst_tag_list_get_sample_index(tags, "private-qt-tag", i, &sample))
        continue;
      auto* buffer = gst_sample_get_buffer(sample);
      if (!buffer) continue;
      char text[8 + 80 * 4] = {};
      auto n = gst_buffer_extract(buffer, 0, text, sizeof(text));
      if (n <= 8 || memcmp(text + 4, "name", 4)) continue;
      const char* end = nullptr;
      g_utf8_validate(text + 8, n - 8, &end);
      title.assign(text + 8, end - (text + 8));
      return;
    }
  }

  SoundTrack(int number, bool playable, GstPad* pad, GstCaps* caps)
      : number(number), playable(playable) {
    g_autofree char* spoken = gst_pb_utils_get_codec_description(caps);
    if (spoken) format = spoken;
    gst_structure_get_int(gst_caps_get_structure(caps, 0), "channels",
                          &channels);
    g_autoptr(GstEvent) start =
        gst_pad_get_sticky_event(pad, GST_EVENT_STREAM_START, 0);
    GstStreamFlags flags = GST_STREAM_FLAG_NONE;
    if (start) gst_event_parse_stream_flags(start, &flags);
    // qtdemux marks the others UNSELECT; matroskademux marks SELECT.
    g_autoptr(GstElement) demux = gst_pad_get_parent_element(pad);
    auto* factory = demux ? gst_element_get_factory(demux) : nullptr;
    // tsdemux uses the same caps for E-AC-3 and unmarked Blu-ray AC-3.
    if (factory && g_str_equal(gst_plugin_feature_get_name(factory), "tsdemux") &&
        gst_structure_has_name(gst_caps_get_structure(caps, 0), "audio/x-eac3"))
      format = "AC-3 / E-AC-3";
    preferred =
        factory && g_str_equal(gst_plugin_feature_get_name(factory), "qtdemux")
            ? !(flags & GST_STREAM_FLAG_UNSELECT)
            : (flags & GST_STREAM_FLAG_SELECT);
    for (guint i = 0;; ++i) {
      g_autoptr(GstEvent) event =
          gst_pad_get_sticky_event(pad, GST_EVENT_TAG, i);
      if (!event) break;
      GstTagList* tags;
      gst_event_parse_tag(event, &tags);
      if (gst_tag_list_get_scope(tags) != GST_TAG_SCOPE_STREAM) continue;
      const char* value;
      if (gst_tag_list_peek_string_index(tags, GST_TAG_LANGUAGE_CODE, 0,
                                         &value) &&
          *value && !g_str_equal(value, "und") && strlen(value) <= 35) {
        language = value;
        const char* english = gst_tag_get_language_name(value);
        if (english) name = english;
      }
      if (gst_tag_list_peek_string_index(tags, GST_TAG_TITLE, 0, &value)) {
        char limited[80 * 4 + 1];
        title = g_utf8_strncpy(limited, value, 80);
      } else if (title.empty()) {
        mp4_title(tags);
      }
    }
    g_autofree char* lower = g_ascii_strdown(title.c_str(), -1);
    commentary = strstr(lower, "commentary") != nullptr;
    if (g_utf8_strlen(title.c_str(), -1) > 80)
      title.resize(g_utf8_offset_to_pointer(title.c_str(), 80) - title.c_str());
  }
};

// The container can call AC-3 E-AC-3 or vice versa. Even ac3parse can
// guess wrong: for a gap before the first frame it picks default caps.
// Replace the decoder on a change of codec, keeping it across seeks.
inline bool dolby_decoder(GstElement* parser, GstBin* track, const char* name) {
  g_autoptr(GstElement) old = gst_bin_get_by_name(track, "dolby");
  if (old && g_str_equal(gst_plugin_feature_get_name(gst_element_get_factory(old)),
                         name))
    return true;
  g_autoptr(GstElement) convert = gst_bin_get_by_name(track, "decoded");
  if (!convert) return false;
  if (old) {
    gst_element_unlink(parser, old);
    gst_element_unlink(old, convert);
    gst_element_set_state(old, GST_STATE_NULL);
    if (!gst_bin_remove(track, old)) return false;
  }
  auto* decoder = gst_element_factory_make(name, "dolby");
  if (!decoder) return false;
  if (!gst_bin_add(track, decoder)) {
    gst_object_unref(decoder);
    return false;
  }
  if (gst_element_link_many(parser, decoder, convert, nullptr) &&
      gst_element_sync_state_with_parent(decoder))
    return true;
  gst_element_set_state(decoder, GST_STATE_NULL);
  gst_bin_remove(track, decoder);
  return false;
}

inline GstPadProbeReturn dolby_caps(GstPad* pad, GstPadProbeInfo* info,
                                    gpointer) {
  auto* event = GST_PAD_PROBE_INFO_EVENT(info);
  const auto type = GST_EVENT_TYPE(event);
  if (type != GST_EVENT_CAPS && type != GST_EVENT_EOS) return GST_PAD_PROBE_OK;
  g_autoptr(GstElement) parser = gst_pad_get_parent_element(pad);
  if (!parser) return GST_PAD_PROBE_DROP;
  g_autoptr(GstObject) track = gst_element_get_parent(parser);
  if (!track) return GST_PAD_PROBE_DROP;
  // A short track can end without a single frame after a jump. Give
  // EOS a path to the sink. The parser reports malformed data itself.
  if (type == GST_EVENT_EOS && gst_pad_is_linked(pad)) return GST_PAD_PROBE_OK;
  const char* name = "avdec_ac3";
  if (type == GST_EVENT_CAPS) {
    GstCaps* caps;
    gst_event_parse_caps(event, &caps);
    const auto* format = gst_caps_get_structure(caps, 0);
    if (gst_structure_has_name(format, "audio/x-eac3"))
      name = "avdec_eac3";
    else if (!gst_structure_has_name(format, "audio/x-ac3"))
      name = nullptr;
  }
  if (name && dolby_decoder(parser, GST_BIN(track), name)) return GST_PAD_PROBE_OK;
  GST_ELEMENT_ERROR(parser, STREAM, DECODE, ("Cannot decode sound"), (nullptr));
  return GST_PAD_PROBE_DROP;
}

inline bool watch_dolby(GstElement* track) {
  g_autoptr(GstElement) parser = gst_bin_get_by_name(GST_BIN(track), "framing");
  if (!parser) return false;
  g_autoptr(GstPad) src = gst_element_get_static_pad(parser, "src");
  g_autoptr(GstPad) sink = gst_element_get_static_pad(parser, "sink");
  if (!gst_pad_add_probe(src, GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM, dolby_caps,
                         nullptr, nullptr))
    return false;
  return gst_element_add_pad(track, gst_ghost_pad_new("sink", sink));
}

struct SoundTracks {
  int requested = 0;
  std::string language;
  std::set<int> skip;
  std::vector<SoundTrack> tracks;
  int selected = 0;

  // Strict comparison keeps the first of equals. Only an explicit
  // number can put a commentary before an ordinary sound track.
  void choose() {
    auto rank = [this](const SoundTrack& t) {
      return std::make_tuple(t.number == requested, !t.commentary,
                             !language.empty() && t.language == language,
                             t.preferred);
    };
    for (const auto& t : tracks) {
      if (t.playable && (!selected || rank(t) > rank(tracks[selected - 1])))
        selected = t.number;
    }
  }
};
