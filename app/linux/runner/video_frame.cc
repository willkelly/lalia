#include "video_frame.h"

#include <algorithm>

namespace video {
namespace {
// With GstVideoMeta each plane has its own map; otherwise they share map[0].
bool valid(const GstVideoFrame& frame, bool separate) {
  const auto& info = frame.info;
  uintptr_t start[GST_VIDEO_MAX_PLANES]{}, end[GST_VIDEO_MAX_PLANES]{};
  for (guint c = 0; c < GST_VIDEO_INFO_N_COMPONENTS(&info); ++c) {
    const guint p = GST_VIDEO_INFO_COMP_PLANE(&info, c);
    const auto& map = frame.map[separate ? p : 0];
    const int step = GST_VIDEO_INFO_COMP_PSTRIDE(&info, c);
    const int stride = info.stride[p];
    const int rows = GST_VIDEO_INFO_COMP_HEIGHT(&info, c);
    const int row = GST_VIDEO_INFO_COMP_WIDTH(&info, c) * step;
    if (!map.data || !frame.data[p] || step <= 0 || stride < row || rows < 1)
      return false;
    start[p] = reinterpret_cast<uintptr_t>(frame.data[p]);
    const auto offset = start[p] - reinterpret_cast<uintptr_t>(map.data);
    const uint64_t bytes = uint64_t(stride) * (rows - 1) + row;
    if (offset > map.size || bytes > map.size - offset) return false;
    end[p] = std::max(end[p], start[p] + bytes);
  }
  for (guint p = 0; p < GST_VIDEO_INFO_N_PLANES(&info); ++p)
    for (guint q = 0; q < p; ++q)
      if (start[p] < end[q] && start[q] < end[p]) return false;
  return true;
}

struct Shared {
  LaliaPicture picture;
  void (*drop)(LaliaPicture);
  ~Shared() { drop(picture); }
};
}  // namespace

Frame::~Frame() {
  if (pixels.buffer) gst_video_frame_unmap(&pixels);
}

bool Frame::map(const GstVideoInfo& info, GstBuffer* buffer) {
  if (!buffer || pixels.buffer || info.width < 1 || info.width > 4096 ||
      info.height < 1 || info.height > 4096)
    return false;
  const auto* meta = gst_buffer_get_video_meta(buffer);
  if (meta &&
      (meta->format != GST_VIDEO_INFO_FORMAT(&info) ||
       meta->n_planes != GST_VIDEO_INFO_N_PLANES(&info) ||
       meta->width != guint(info.width) || meta->height != guint(info.height)))
    return false;
  GstVideoFrame mapped{};
  if (!gst_video_frame_map(&mapped, &info, buffer, GST_MAP_READ)) return false;
  if (!valid(mapped, meta != nullptr)) {
    gst_video_frame_unmap(&mapped);
    return false;
  }
  pixels = mapped;
  return true;
}

bool Frame::map(GstSample* sample) {
  if (!sample) return false;
  auto* caps = gst_sample_get_caps(sample);
  auto* buffer = gst_sample_get_buffer(sample);
  GstVideoInfo info;
  if (!caps || !gst_caps_is_fixed(caps) ||
      !gst_video_info_from_caps(&info, caps) || !map(info, buffer))
    return false;
  const auto* segment = gst_sample_get_segment(sample);
  if (segment && segment->format == GST_FORMAT_TIME)
    pts = gst_segment_to_stream_time(segment, GST_FORMAT_TIME,
                                     GST_BUFFER_PTS(buffer));
  return true;
}

bool Frame::take(LaliaFrame frame, void (*drop)(LaliaPicture)) {
  std::unique_ptr<Shared> owner(new Shared{frame.picture, drop});
  const auto& pic = frame.picture;
  if (!pic.rgba || !pic.width || !pic.height || pic.width > 4096 ||
      pic.height > 4096)
    return false;
  GstVideoInfo info;
  const auto format =
      frame.matrix ? GST_VIDEO_FORMAT_I420 : GST_VIDEO_FORMAT_RGBA;
  if (!gst_video_info_set_format(&info, format, pic.width, pic.height))
    return false;
  if (frame.matrix) {
    if ((pic.width | pic.height) & 1) return false;
    switch (frame.matrix) {
      case 601:
        info.colorimetry.matrix = GST_VIDEO_COLOR_MATRIX_BT601;
        break;
      case 709:
        info.colorimetry.matrix = GST_VIDEO_COLOR_MATRIX_BT709;
        break;
      case 2020:
        info.colorimetry.matrix = GST_VIDEO_COLOR_MATRIX_BT2020;
        break;
      default:
        return false;
    }
    info.colorimetry.range =
        frame.full ? GST_VIDEO_COLOR_RANGE_0_255 : GST_VIDEO_COLOR_RANGE_16_235;
    // The H.264 share feed has no location override: chroma_sample_loc_type 0.
    info.chroma_site = GST_VIDEO_CHROMA_SITE_MPEG2;
    // moq-video packs rows without GStreamer's four-byte alignment.
    const gsize y = pic.width * pic.height;
    info.stride[0] = pic.width;
    info.stride[1] = info.stride[2] = pic.width / 2;
    info.offset[1] = y;
    info.offset[2] = y + y / 4;
    info.size = y + y / 2;
  }
  if (info.size != frame.length) return false;
  g_autoptr(GstBuffer) buffer = gst_buffer_new_wrapped_full(
      GST_MEMORY_FLAG_READONLY, const_cast<uint8_t*>(pic.rgba), frame.length, 0,
      frame.length, owner.release(),
      [](gpointer p) { delete static_cast<Shared*>(p); });
  return map(info, buffer);
}

// The same converter as videoconvert, after the clock.
std::unique_ptr<Frame> Frame::rgba() const {
  const auto& in = pixels.info;
  GstVideoInfo out;
  if (!gst_video_info_set_interlaced_format(
          &out, GST_VIDEO_FORMAT_RGBA, in.interlace_mode, in.width, in.height))
    return nullptr;
  out.fps_n = in.fps_n;
  out.fps_d = in.fps_d;
  out.par_n = in.par_n;
  out.par_d = in.par_d;
  out.colorimetry.primaries = in.colorimetry.primaries;
  out.colorimetry.transfer = in.colorimetry.transfer;
  g_autoptr(GstBuffer) buffer =
      gst_buffer_new_allocate(nullptr, out.size, nullptr);
  GstVideoFrame dest{};
  if (!buffer || !gst_video_frame_map(&dest, &out, buffer, GST_MAP_WRITE))
    return nullptr;
  auto* converter = gst_video_converter_new(&in, &out, nullptr);
  if (!converter) {
    gst_video_frame_unmap(&dest);
    return nullptr;
  }
  gst_video_converter_frame(converter, &pixels, &dest);
  gst_video_converter_free(converter);
  gst_video_frame_unmap(&dest);
  auto result = std::make_unique<Frame>();
  if (!result->map(out, buffer)) return nullptr;
  result->pts = pts;
  return result;
}

GstSample* FilmFrames::prepare(GstSample* sample) const {
  if (!sample) return nullptr;
  g_autoptr(GstSample) source = sample;
  GstVideoInfo info;
  auto* caps = gst_sample_get_caps(source);
  if (!caps || !gst_video_info_from_caps(&info, caps)) return nullptr;
  Conversion colour;
  if (!software.load() && conversion(info, colour))
    return g_steal_pointer(&source);

  Frame frame;
  if (!frame.map(source)) return nullptr;
  if (GST_VIDEO_INFO_FORMAT(&info) == GST_VIDEO_FORMAT_RGBA &&
      frame.pixels.info.stride[0] == info.width * 4)
    return g_steal_pointer(&source);
  auto rgba = frame.rgba();
  if (!rgba) return nullptr;
  auto* buffer = rgba->pixels.buffer;
  if (!gst_buffer_copy_into(buffer, frame.pixels.buffer,
                            GST_BUFFER_COPY_TIMESTAMPS, 0, -1))
    return nullptr;
  g_autoptr(GstCaps) output = gst_video_info_to_caps(&rgba->pixels.info);
  return gst_sample_new(buffer, output, gst_sample_get_segment(source), nullptr);
}

bool conversion(const GstVideoInfo& info, Conversion& result) {
  const auto& colour = info.colorimetry;
  // Like videoconvert's default RGBA path, preserve the transfer function
  // and primaries. PQ and HLG need the same matrix, without tone mapping.
  if ((info.chroma_site & GST_VIDEO_CHROMA_SITE_ALT_LINE) ||
      GST_VIDEO_INFO_IS_INTERLACED(&info))
    return false;
  float kr, kb;
  switch (colour.matrix) {
    case GST_VIDEO_COLOR_MATRIX_BT601:
      kr = .299f;
      kb = .114f;
      break;
    case GST_VIDEO_COLOR_MATRIX_BT709:
      kr = .2126f;
      kb = .0722f;
      break;
    case GST_VIDEO_COLOR_MATRIX_BT2020:
      kr = .2627f;
      kb = .0593f;
      break;
    default:
      return false;
  }
  const bool full = colour.range == GST_VIDEO_COLOR_RANGE_0_255;
  if (!full && colour.range != GST_VIDEO_COLOR_RANGE_16_235) return false;
  const auto format = GST_VIDEO_INFO_FORMAT(&info);
  if (format != GST_VIDEO_FORMAT_NV12 && format != GST_VIDEO_FORMAT_I420 &&
      format != GST_VIDEO_FORMAT_P010_10LE &&
      format != GST_VIDEO_FORMAT_I420_10LE)
    return false;
  const bool ten = GST_VIDEO_INFO_COMP_DEPTH(&info, 0) == 10;
  const float scale = ten ? 4 : 1;
  const float high = ten ? 1023 : 255;
  const float y = 1 / (full ? high : 219 * scale);
  const float c = 1 / (full ? high : 224 * scale);
  const float u = 2 * (1 - kb) * c, v = 2 * (1 - kr) * c;
  const float kg = 1 - kr - kb;
  const float low = format == GST_VIDEO_FORMAT_P010_10LE ? 255.f / 64 : 255.f;
  result = {int(GST_VIDEO_INFO_N_PLANES(&info)),
            ten ? 2 : 1,
            {low, ten ? low * 256 : 0},
            {full ? 0 : 16 * scale, 128 * scale, 128 * scale},
            {y, y, y, 0, -kb * u / kg, u, v, -kr * v / kg, 0}};
  return true;
}
}  // namespace video
