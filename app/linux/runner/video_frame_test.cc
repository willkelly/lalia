// No display, decoder, GL context or media files.
#include "video_frame.h"

#include <gst/app/gstappsink.h>
#include <gst/app/gstappsrc.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <random>

namespace {
using video::Conversion;
using video::Frame;

// Encode flat bars independently from the shader's inverse matrix. Check
// every supported range and packing, including values between 8-bit steps.
void bars(GstVideoFormat format, GstVideoColorMatrix matrix, bool full) {
  GstVideoInfo info;
  g_assert_true(gst_video_info_set_format(&info, format, 18, 12));
  info.colorimetry.matrix = matrix;
  info.colorimetry.range =
      full ? GST_VIDEO_COLOR_RANGE_0_255 : GST_VIDEO_COLOR_RANGE_16_235;
  Conversion shader;
  g_assert_true(video::conversion(info, shader));
  const bool ten = format == GST_VIDEO_FORMAT_P010_10LE ||
                   format == GST_VIDEO_FORMAT_I420_10LE;
  const bool planar =
      format == GST_VIDEO_FORMAT_I420 || format == GST_VIDEO_FORMAT_I420_10LE;
  g_assert_cmpint(shader.planes, ==, planar ? 3 : 2);
  g_assert_cmpint(shader.bytes, ==, ten ? 2 : 1);
  double kr, kb;
  g_assert_true(gst_video_color_matrix_get_Kr_Kb(matrix, &kr, &kb));
  const int scale = ten ? 4 : 1;
  const int maximum = 256 * scale - 1;
  for (int n = 0; n < 264; ++n) {
    const double grey = (n - 8) / 255.;
    const double r = n < 8 ? (n & 1) : grey;
    const double g = n < 8 ? ((n >> 1) & 1) : grey;
    const double b = n < 8 ? ((n >> 2) & 1) : grey;
    const double y = kr * r + (1 - kr - kb) * g + kb * b;
    const double chroma = full ? maximum : 224 * scale;
    const double samples[] = {full ? maximum * y : (16 + 219 * y) * scale,
                              128 * scale + chroma * (b - y) / (2 - 2 * kb),
                              128 * scale + chroma * (r - y) / (2 - 2 * kr)};
    double rgb[3]{};
    for (int i = 0; i < 3; ++i) {
      int value = std::clamp(int(samples[i] + .5), 0, maximum);
      if (format == GST_VIDEO_FORMAT_P010_10LE) value <<= 6;
      const double code =
          ((value & 255) * shader.unpack[0] + (value >> 8) * shader.unpack[1]) /
          255.;
      for (int j = 0; j < 3; ++j)
        rgb[j] += shader.matrix[3 * i + j] * (code - shader.black[i]);
    }
    const double want[] = {r, g, b};
    for (int i = 0; i < 3; ++i)
      g_assert_cmpfloat(std::abs(std::clamp(rgb[i], 0., 1.) - want[i]) * 255,
                        <=, 2);
  }
  for (auto hdr :
       {GST_VIDEO_TRANSFER_SMPTE2084, GST_VIDEO_TRANSFER_ARIB_STD_B67}) {
    info.colorimetry.transfer = hdr;
    g_assert_true(video::conversion(info, shader));
  }
  info.colorimetry.transfer = GST_VIDEO_TRANSFER_BT709;
  info.chroma_site = GST_VIDEO_CHROMA_SITE_DV;
  g_assert_false(video::conversion(info, shader));
}

// Compare the mapping against an independent tightly packed layout with
// padding. Shorten any individual row or truncate just the last byte.
void layouts(GstVideoFormat format) {
  std::mt19937 random(682);
  const int bytes =
      format == GST_VIDEO_FORMAT_I420 || format == GST_VIDEO_FORMAT_NV12 ? 1
                                                                         : 2;
  const int planes =
      format == GST_VIDEO_FORMAT_I420 || format == GST_VIDEO_FORMAT_I420_10LE
          ? 3
          : 2;
  for (int n = 0; n < 80; ++n) {
    const int w = 1 + random() % 97, h = 3 + random() % 61;
    GstVideoInfo info;
    g_assert_true(gst_video_info_set_format(&info, format, w, h));
    g_autoptr(GstCaps) caps = gst_video_info_to_caps(&info);
    gsize offsets[GST_VIDEO_MAX_PLANES]{};
    int strides[GST_VIDEO_MAX_PLANES]{}, rows[3]{};
    gsize size = 0;
    for (int p = 0; p < planes; ++p) {
      offsets[p] = size;
      rows[p] = bytes * (p ? ((w + 1) / 2) * (planes == 2 ? 2 : 1) : w);
      strides[p] = rows[p] + random() % 17;
      size += (p ? (h + 1) / 2 - 1 : h - 1) * strides[p] + rows[p];
    }
    auto accepts = [&](gsize length) {
      g_autoptr(GstBuffer) buffer =
          gst_buffer_new_allocate(nullptr, length, nullptr);
      gst_buffer_add_video_meta_full(buffer, GST_VIDEO_FRAME_FLAG_NONE, format,
                                     w, h, planes, offsets, strides);
      g_autoptr(GstSample) sample =
          gst_sample_new(buffer, caps, nullptr, nullptr);
      Frame frame;
      return frame.map(sample);
    };
    g_assert_true(accepts(size));
    g_assert_false(accepts(size - 1));
    for (int p = 0; p < planes; ++p) {
      const int saved = strides[p];
      for (int bad : {-1, rows[p] - 1, G_MAXINT}) {
        strides[p] = bad;
        g_assert_false(accepts(size));
      }
      strides[p] = saved;
    }
    offsets[1] = offsets[0];
    g_assert_false(accepts(size));
  }
}

void share() {
  int released = 0;
  auto drop = [](LaliaPicture p) { ++*static_cast<int*>(p.owner); };
  // Width not divisible by four. No padding even on the chroma planes.
  std::array<uint8_t, 36> data;
  data.fill(128);
  std::fill_n(data.begin(), 24, 235);
  LaliaFrame input{{data.data(), 6, 4, &released}, data.size(), 709, false};
  {
    Frame frame;
    g_assert_true(frame.take(input, drop));
    g_assert_cmpint(frame.pixels.info.chroma_site, ==,
                    GST_VIDEO_CHROMA_SITE_MPEG2);
    g_assert_cmpint(released, ==, 0);
    auto rgba = frame.rgba();
    g_assert_nonnull(rgba);
    const auto* bytes = static_cast<const uint8_t*>(rgba->pixels.data[0]);
    for (int i = 0; i < 6 * 4 * 4; ++i) g_assert_cmpint(bytes[i], >=, 252);
  }
  g_assert_cmpint(released, ==, 1);
  Frame frame;
  input.length--;
  g_assert_false(frame.take(input, drop));
  ++input.length;
  input.matrix = 777;
  g_assert_false(frame.take(input, drop));
  input.picture.width = 4097;
  input.matrix = 601;
  g_assert_false(frame.take(input, drop));
  g_assert_cmpint(released, ==, 4);
}

// The streaming callback must only pass through pictures the shader can
// handle. A single unusual picture must not disable planes for the film.
void streaming() {
  video::FilmFrames film;
  auto check = [&](GstVideoFormat format, GstVideoInterlaceMode mode,
                   GstVideoColorMatrix matrix, bool passthrough) {
    GstVideoInfo info;
    g_assert_true(gst_video_info_set_interlaced_format(&info, format, mode,
                                                       48, 24));
    info.colorimetry.matrix = matrix;
    info.par_n = 4;
    info.par_d = 3;
    g_autoptr(GstCaps) caps = gst_video_info_to_caps(&info);
    g_autoptr(GstBuffer) buffer =
        gst_buffer_new_allocate(nullptr, info.size, nullptr);
    gst_buffer_memset(buffer, 0, 128, info.size);
    GST_BUFFER_PTS(buffer) = 7 * GST_SECOND;
    GST_BUFFER_DURATION(buffer) = 40 * GST_MSECOND;
    GstSegment segment;
    gst_segment_init(&segment, GST_FORMAT_TIME);
    segment.start = 5 * GST_SECOND;
    g_autoptr(GstSample) sample = gst_sample_new(buffer, caps, &segment, nullptr);
    g_autoptr(GstSample) prepared = film.prepare(gst_sample_ref(sample));
    Frame frame;
    g_assert_true(frame.map(prepared));
    g_assert_true((prepared == sample) == passthrough);
    g_assert_true((frame.pixels.buffer == buffer) == passthrough);
    g_assert_cmpint(GST_VIDEO_FRAME_FORMAT(&frame.pixels), ==,
                    passthrough ? format : GST_VIDEO_FORMAT_RGBA);
    g_assert_cmpint(frame.pixels.info.par_n, ==, 4);
    g_assert_cmpint(frame.pixels.info.par_d, ==, 3);
    g_assert_cmpint(frame.pixels.info.interlace_mode, ==, mode);
    g_assert_cmpuint(frame.pts, ==, 2 * GST_SECOND);
    g_assert_cmpuint(GST_BUFFER_DURATION(frame.pixels.buffer), ==,
                     40 * GST_MSECOND);
  };
  const auto progressive = GST_VIDEO_INTERLACE_MODE_PROGRESSIVE;
  const auto hd = GST_VIDEO_COLOR_MATRIX_BT709;
  for (auto format : {GST_VIDEO_FORMAT_Y42B, GST_VIDEO_FORMAT_Y444,
                      GST_VIDEO_FORMAT_I420_12LE, GST_VIDEO_FORMAT_Y444_12LE})
    check(format, progressive, hd, false);
  check(GST_VIDEO_FORMAT_I420, GST_VIDEO_INTERLACE_MODE_INTERLEAVED, hd, false);
  check(GST_VIDEO_FORMAT_NV12, progressive, GST_VIDEO_COLOR_MATRIX_FCC, false);
  for (auto format : {GST_VIDEO_FORMAT_I420, GST_VIDEO_FORMAT_NV12,
                      GST_VIDEO_FORMAT_I420_10LE, GST_VIDEO_FORMAT_P010_10LE})
    check(format, progressive, hd, true);
}

// Feed the same 10-bit ramp to the former film conversion pipeline and
// the software fallback. Do not infer HDR parity from shader maths.
void hdr(GstVideoFormat format, GstVideoTransferFunction transfer) {
  GstVideoInfo info;
  g_assert_true(gst_video_info_set_format(&info, format, 128, 8));
  info.colorimetry = {GST_VIDEO_COLOR_RANGE_16_235, GST_VIDEO_COLOR_MATRIX_BT2020,
                      transfer, GST_VIDEO_COLOR_PRIMARIES_BT2020};
  g_autoptr(GstCaps) caps = gst_video_info_to_caps(&info);
  g_autoptr(GstBuffer) buffer =
      gst_buffer_new_allocate(nullptr, info.size, nullptr);
  GstMapInfo data;
  g_assert_true(gst_buffer_map(buffer, &data, GST_MAP_WRITE));
  for (gsize i = 0; i < data.size; i += 2) {
    unsigned code = i < info.offset[1] ? (i / 2) % 1024 : 384 + i % 256;
    if (format == GST_VIDEO_FORMAT_P010_10LE) code <<= 6;
    data.data[i] = code & 255;
    data.data[i + 1] = code >> 8;
  }
  gst_buffer_unmap(buffer, &data);
  g_autoptr(GstSample) sample = gst_sample_new(buffer, caps, nullptr, nullptr);
  Frame frame;
  g_assert_true(frame.map(sample));
  Conversion shader;
  g_assert_true(video::conversion(frame.pixels.info, shader));
  auto converted = frame.rgba();
  g_assert_nonnull(converted);

  g_autoptr(GError) error = nullptr;
  g_autoptr(GstElement) pipe = gst_parse_launch(
      "appsrc name=input ! videoconvert ! video/x-raw,format=RGBA ! "
      "appsink name=output sync=false",
      &error);
  g_assert_no_error(error);
  g_autoptr(GstElement) input = gst_bin_get_by_name(GST_BIN(pipe), "input");
  g_autoptr(GstElement) output = gst_bin_get_by_name(GST_BIN(pipe), "output");
  gst_app_src_set_caps(GST_APP_SRC(input), caps);
  g_assert_cmpint(gst_element_set_state(pipe, GST_STATE_PLAYING), !=,
                  GST_STATE_CHANGE_FAILURE);
  g_assert_cmpint(
      gst_app_src_push_buffer(GST_APP_SRC(input), gst_buffer_ref(buffer)), ==,
      GST_FLOW_OK);
  gst_app_src_end_of_stream(GST_APP_SRC(input));
  g_autoptr(GstSample) reference =
      gst_app_sink_pull_sample(GST_APP_SINK(output));
  Frame old;
  g_assert_true(old.map(reference));
  gst_element_set_state(pipe, GST_STATE_NULL);
  g_assert_cmpmem(old.pixels.data[0], 128 * 8 * 4, converted->pixels.data[0],
                  128 * 8 * 4);
}
}  // namespace

int main() {
  gst_init(nullptr, nullptr);
  for (auto format : {GST_VIDEO_FORMAT_I420, GST_VIDEO_FORMAT_NV12,
                      GST_VIDEO_FORMAT_I420_10LE, GST_VIDEO_FORMAT_P010_10LE}) {
    for (auto matrix :
         {GST_VIDEO_COLOR_MATRIX_BT601, GST_VIDEO_COLOR_MATRIX_BT709,
          GST_VIDEO_COLOR_MATRIX_BT2020})
      for (bool full : {true, false}) bars(format, matrix, full);
    layouts(format);
  }
  share();
  streaming();
  for (auto format : {GST_VIDEO_FORMAT_I420_10LE, GST_VIDEO_FORMAT_P010_10LE})
    for (auto transfer :
         {GST_VIDEO_TRANSFER_SMPTE2084, GST_VIDEO_TRANSFER_ARIB_STD_B67})
      hdr(format, transfer);
}
