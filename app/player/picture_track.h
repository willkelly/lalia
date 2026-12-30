#pragma once

#include <algorithm>
#include <cstdint>
#include <cstring>
#include <string>

#include "video_limits.h"

namespace video {
inline bool vc1(const GstStructure* format) {
  return gst_structure_has_name(format, "video/x-wmv") &&
         g_strcmp0(gst_structure_get_string(format, "format"), "WVC1") == 0;
}

// The software decoders in the pack, in the words of gst-launch.
inline const char* decoder(const GstStructure* format) {
  if (gst_structure_has_name(format, "video/x-vp8")) return "vp8dec";
  if (gst_structure_has_name(format, "video/x-vp9")) return "vp9dec";
  if (gst_structure_has_name(format, "video/x-theora")) return "theoradec";
  if (gst_structure_has_name(format, "video/x-h264")) return "avdec_h264";
  if (gst_structure_has_name(format, "video/x-h265")) return "avdec_h265";
  if (vc1(format)) return "avdec_vc1";
  gint version;
  if (gst_structure_has_name(format, "video/mpeg") &&
      gst_structure_get_int(format, "mpegversion", &version)) {
    if (version == 4) return "avdec_mpeg4";
    // Films from a DVD, and the oldest ones from a Blu-ray disc.
    if (version <= 2) return "avdec_mpeg2video";
  }
  return nullptr;
}

inline const char* transport_parser(const GstStructure* format) {
  if (gst_structure_has_name(format, "video/x-h264")) return "h264parse";
  if (gst_structure_has_name(format, "video/x-h265")) return "h265parse";
  gint version;
  if (gst_structure_has_name(format, "video/mpeg") &&
      gst_structure_get_int(format, "mpegversion", &version))
    return version == 4 ? "mpeg4videoparse" : "mpegvideoparse";
  return nullptr;
}

// FFmpeg can put the sequence header first in Matroska. gst-libav treats
// its leading zero as the ASF binding byte and overwrites it with the size.
// Supply that byte only when the sequence starts at offset zero.
inline GstPadProbeReturn vc1_binding(GstPad*, GstPadProbeInfo* info, gpointer) {
  auto* event = GST_PAD_PROBE_INFO_EVENT(info);
  if (GST_EVENT_TYPE(event) != GST_EVENT_CAPS) return GST_PAD_PROBE_OK;
  GstCaps* caps;
  gst_event_parse_caps(event, &caps);
  auto* format = gst_caps_get_structure(caps, 0);
  if (!vc1(format)) return GST_PAD_PROBE_OK;
  auto* value = gst_structure_get_value(format, "codec_data");
  if (!value || !GST_VALUE_HOLDS_BUFFER(value)) return GST_PAD_PROBE_OK;
  auto* data = gst_value_get_buffer(value);
  constexpr guint8 sequence[] = {0, 0, 1, 0x0f};
  if (!data || gst_buffer_get_size(data) < sizeof sequence ||
      gst_buffer_memcmp(data, 0, sequence, sizeof sequence) != 0)
    return GST_PAD_PROBE_OK;
  auto* prefix = gst_buffer_new_allocate(nullptr, 1, nullptr);
  gst_buffer_memset(prefix, 0, 1, 1);
  g_autoptr(GstBuffer) bound = gst_buffer_append(prefix, gst_buffer_ref(data));
  g_autoptr(GstCaps) fixed = gst_caps_copy(caps);
  gst_caps_set_simple(fixed, "codec_data", GST_TYPE_BUFFER, bound, nullptr);
  auto* replacement = gst_event_new_caps(fixed);
  gst_event_set_seqnum(replacement, gst_event_get_seqnum(event));
  gst_event_set_running_time_offset(
      replacement, gst_event_get_running_time_offset(event));
  GST_PAD_PROBE_INFO_DATA(info) = replacement;
  gst_event_unref(event);
  return GST_PAD_PROBE_OK;
}

inline GstElement* track(const GstStructure* format, const char* decoder,
                         const char* parser, bool bgra, GError** error) {
  std::string description = decoder;
  const bool libav = g_str_has_prefix(decoder, "avdec_");
  if (libav) description += " name=libav";
  if (parser) {
    // The hardware and OpenH264 paths already start with this parser.
    if (libav)
      description = std::string(parser) + " name=framing ! " + description;
    else
      description.insert(std::strlen(parser), " name=framing");
  }
  description += limits(bgra);
  auto* bin = gst_parse_bin_from_description(description.c_str(), TRUE, error);
  if (!bin || !libav) return bin;

  g_autoptr(GstElement) codec = gst_bin_get_by_name(GST_BIN(bin), "libav");
  if (!codec) return bin;
  if (vc1(format)) {
    g_autoptr(GstPad) input = gst_element_get_static_pad(codec, "sink");
    gst_pad_add_probe(input, GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM, vc1_binding,
                      nullptr, nullptr);
  }
  // Only decoders with threading support expose this property.
  if (!g_object_class_find_property(G_OBJECT_GET_CLASS(codec), "max-threads"))
    return bin;
  // Frame threads hold back the first picture after a seek. At UHD it
  // costs more to decode the preceding pictures from the last key frame.
  // HEVC, 120 Mbit/s, 8 cores: median 2.35 s with 2 threads, 0.96 s with 8.
  guint threads = 2;
  gint width, height;
  if (gst_structure_get_int(format, "width", &width) &&
      gst_structure_get_int(format, "height", &height) &&
      int64_t(width) * height > 1920 * 1080)
    threads = std::clamp(g_get_num_processors(), 2u, 8u);
  g_object_set(codec, "max-threads", threads, nullptr);
  return bin;
}
}  // namespace video
