#pragma once

#include <gst/gst.h>

#include <string>

namespace video {
// Keep negotiation bounded as well as checking the actual dimensions. The
// decoder can announce a new size without a change to the container caps.
inline std::string limits(bool bgra = false) {
  std::string filter = " ! capsfilter name=video_size caps=\"video/x-raw,";
  if (bgra) filter += "format=BGRA,";
  return filter + "width=(int)[1,4096],height=(int)[1,4096]\"";
}

inline bool accept_dimensions(GstElement* source, GstCaps* caps) {
  if (caps && gst_caps_is_fixed(caps)) {
    const auto* format = gst_caps_get_structure(caps, 0);
    gint width, height;
    if (gst_structure_get_int(format, "width", &width) &&
        gst_structure_get_int(format, "height", &height) && width > 0 &&
        height > 0 && width <= 4096 && height <= 4096)
      return true;
  }
  GST_ELEMENT_ERROR_WITH_DETAILS(source, STREAM, FORMAT, ("Invalid dimensions"),
                                 (nullptr), ("lalia-dimensions", G_TYPE_BOOLEAN,
                                             TRUE, nullptr));
  return false;
}

inline void watch_dimensions(GstPad* encoded, GstElement* track) {
  auto check = [](GstPad* pad, GstPadProbeInfo* info, gpointer) {
    auto* event = GST_PAD_PROBE_INFO_EVENT(info);
    if (GST_EVENT_TYPE(event) != GST_EVENT_CAPS) return GST_PAD_PROBE_OK;
    GstCaps* caps;
    gst_event_parse_caps(event, &caps);
    g_autoptr(GstElement) parent = gst_pad_get_parent_element(pad);
    if (!parent) return GST_PAD_PROBE_DROP;
    if (accept_dimensions(parent, caps)) return GST_PAD_PROBE_OK;
    // Keep bad compressed caps out of the decoder. At the raw filter let
    // negotiation fail too: swallowing its CAPS event could let the next
    // buffer travel under the old dimensions before GTK handles the error.
    return GST_PAD_IS_SRC(pad) ? GST_PAD_PROBE_DROP : GST_PAD_PROBE_OK;
  };
  g_autoptr(GstElement) filter =
      gst_bin_get_by_name(GST_BIN(track), "video_size");
  g_autoptr(GstPad) decoded = gst_element_get_static_pad(filter, "sink");
  gst_pad_add_probe(encoded, GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM, check, nullptr,
                    nullptr);
  gst_pad_add_probe(decoded, GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM, check, nullptr,
                    nullptr);
}

// A size refusal is the same plain error at open and during playback.
inline const char* dimension_failure(GstMessage* message) {
  if (GST_MESSAGE_TYPE(message) != GST_MESSAGE_ERROR) return nullptr;
  const GstStructure* details = nullptr;
  gst_message_parse_error_details(message, &details);
  return details && gst_structure_has_field(details, "lalia-dimensions")
             ? "unsupported"
             : nullptr;
}
}  // namespace video
