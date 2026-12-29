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
