#pragma once

#include <epoxy/gl.h>
#include <gst/app/gstappsink.h>
#include <gst/app/gstappsrc.h>

#include <algorithm>
#include <cstdlib>
#include <vector>

#include "video_draw.h"

namespace video {
// Run one synthetic image through the element that used to feed the player.
inline GstSample* videoconvert(GstSample* source, GstCaps* caps) {
  g_autoptr(GError) error = nullptr;
  g_autoptr(GstElement) pipe = gst_parse_launch(
      "appsrc name=input ! videoconvert ! appsink name=output sync=false",
      &error);
  g_assert_no_error(error);
  g_autoptr(GstElement) input = gst_bin_get_by_name(GST_BIN(pipe), "input");
  g_autoptr(GstElement) output = gst_bin_get_by_name(GST_BIN(pipe), "output");
  gst_app_sink_set_caps(GST_APP_SINK(output), caps);
  g_assert_cmpint(gst_element_set_state(pipe, GST_STATE_PLAYING), !=,
                  GST_STATE_CHANGE_FAILURE);
  g_assert_cmpint(gst_app_src_push_sample(GST_APP_SRC(input), source), ==,
                  GST_FLOW_OK);
  gst_app_src_end_of_stream(GST_APP_SRC(input));
  auto* sample = gst_app_sink_pull_sample(GST_APP_SINK(output));
  gst_element_set_state(pipe, GST_STATE_NULL);
  g_assert_nonnull(sample);
  return sample;
}

inline GstSample* videoconvert(GstSample* source, const GstVideoInfo& target) {
  g_autoptr(GstCaps) caps = gst_video_info_to_caps(&target);
  return videoconvert(source, caps);
}

inline void compare_rgb(const std::vector<uint8_t>& pixels, const Frame& old,
                        const char* format, const char* via, const char* pattern,
                        bool filtered) {
  const auto& info = old.pixels.info;
  const int w = info.width, h = info.height;
  g_assert_cmpuint(pixels.size(), ==, w * h * 4);
  g_assert_cmpint(GST_VIDEO_INFO_FORMAT(&info), ==, GST_VIDEO_FORMAT_RGBA);
  const auto* data = static_cast<const uint8_t*>(old.pixels.data[0]);
  int maximum = 0, sum = 0;
  for (int y = 0; y < h; ++y) {
    const auto* row = data + y * info.stride[0];
    for (int x = 0; x < w * 4; ++x) {
      if (x % 4 == 3) continue;
      const int error = std::abs(pixels[y * w * 4 + x] - row[x]);
      maximum = std::max(maximum, error);
      sum += error;
    }
  }
  const double mean = double(sum) / (w * h * 3);
  g_printerr("%s%s %s max=%d mean=%.3f\n", format, via, pattern, maximum, mean);
  if (filtered) {
    g_assert_cmpint(maximum, <=, 7);
    g_assert_cmpfloat(mean, <=, 2.);
  }
}

// Feed the same BT.2020 samples to GL and to the old RGBA pipeline, leaving
// gamma and primaries at videoconvert's defaults. Compare every channel,
// including colour boundaries and all 1024 luma codes.
inline void check_hdr(Draw& draw, GstVideoInfo info, GstBuffer* bars) {
  for (auto transfer :
       {GST_VIDEO_TRANSFER_SMPTE2084, GST_VIDEO_TRANSFER_ARIB_STD_B67}) {
    info.colorimetry.transfer = transfer;
    info.colorimetry.primaries = GST_VIDEO_COLOR_PRIMARIES_BT2020;
    info.chroma_site = GST_VIDEO_CHROMA_SITE_MPEG2;
    g_autoptr(GstCaps) rgba = gst_caps_from_string("video/x-raw,format=RGBA");
    GstVideoInfo grad;
    g_assert_true(gst_video_info_set_format(&grad, GST_VIDEO_INFO_FORMAT(&info),
                                            128, 8));
    grad.colorimetry = info.colorimetry;
    grad.chroma_site = info.chroma_site;
    g_autoptr(GstBuffer) ramp =
        gst_buffer_new_allocate(nullptr, grad.size, nullptr);
    GstMapInfo data;
    g_assert_true(gst_buffer_map(ramp, &data, GST_MAP_WRITE));
    for (gsize i = 0; i < data.size; i += 2) {
      unsigned code = i < grad.offset[1] ? i / 2 : 384 + i % 256;
      if (GST_VIDEO_INFO_FORMAT(&info) == GST_VIDEO_FORMAT_P010_10LE) code <<= 6;
      data.data[i] = code & 255;
      data.data[i + 1] = code >> 8;
    }
    gst_buffer_unmap(ramp, &data);
    for (auto* buffer : {bars, ramp}) {
      const auto& shape = buffer == bars ? info : grad;
      const auto w = shape.width, h = shape.height;
      g_autoptr(GstCaps) caps = gst_video_info_to_caps(&shape);
      g_autoptr(GstSample) sample = gst_sample_new(buffer, caps, nullptr, nullptr);
      g_autoptr(GstSample) reference = videoconvert(sample, rgba);
      Frame input, old;
      FilmFrames film;
      g_autoptr(GstSample) prepared = film.prepare(gst_sample_ref(sample));
      g_assert_true(prepared == sample);
      g_assert_true(input.map(prepared));
      g_assert_true(old.map(reference));
      g_assert_cmpint(input.pixels.info.colorimetry.transfer, ==, transfer);
      g_assert_true(draw.upload(&input));
      g_assert_true(draw.used_planes);
      glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                             GL_TEXTURE_2D, draw.output, 0);
      std::vector<uint8_t> pixels(w * h * 4);
      glReadPixels(0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, pixels.data());
      g_assert_cmpint(glGetError(), ==, GL_NO_ERROR);
      compare_rgb(pixels, old, GST_VIDEO_INFO_NAME(&info),
                  transfer == GST_VIDEO_TRANSFER_SMPTE2084 ? " PQ" : " HLG",
                  buffer == bars ? "bars" : "ramp", true);
    }
  }
}

// Both phases of single-pixel lines, horizontal and vertical, on black and
// white. Compare every RGB channel including the edges of the picture.
inline void check_chroma() {
  constexpr int w = 98, h = 66;
  GstVideoInfo rgba;
  g_assert_true(gst_video_info_set_format(&rgba, GST_VIDEO_FORMAT_RGBA, w, h));
  g_autoptr(GstCaps) caps = gst_video_info_to_caps(&rgba);
  g_autoptr(GstBuffer) buffer =
      gst_buffer_new_allocate(nullptr, rgba.size, nullptr);
  GstMapInfo bytes;
  g_assert_true(gst_buffer_map(buffer, &bytes, GST_MAP_WRITE));
  for (int y = 0; y < h; ++y) {
    for (int x = 0; x < w; ++x) {
      auto* p = bytes.data + y * rgba.stride[0] + 4 * x;
      const int phase = (y < h / 2 ? x : y) % 10;
      const bool white = x >= w / 2;
      p[0] = phase == 0 ? 255 : phase == 5 ? 0 : white * 255;
      p[1] = phase == 0 || phase == 5 ? 0 : white * 255;
      p[2] = phase == 5 ? 255 : phase == 0 ? 0 : white * 255;
      p[3] = 255;
    }
  }
  gst_buffer_unmap(buffer, &bytes);
  g_autoptr(GstSample) lines = gst_sample_new(buffer, caps, nullptr, nullptr);
  Draw draw;
  GLuint read;
  glGenFramebuffers(1, &read);
  glBindFramebuffer(GL_READ_FRAMEBUFFER, read);
  for (auto format : {GST_VIDEO_FORMAT_I420, GST_VIDEO_FORMAT_NV12,
                      GST_VIDEO_FORMAT_I420_10LE, GST_VIDEO_FORMAT_P010_10LE}) {
    for (auto site : {GST_VIDEO_CHROMA_SITE_MPEG2, GST_VIDEO_CHROMA_SITE_JPEG}) {
      GstVideoInfo info;
      g_assert_true(gst_video_info_set_format(&info, format, w, h));
      g_assert_true(
          gst_video_colorimetry_from_string(&info.colorimetry, "bt709"));
      info.chroma_site = site;
      g_autoptr(GstSample) planes = videoconvert(lines, info);
      Frame frame;
      g_assert_true(frame.map(planes));
      g_assert_cmpint(frame.pixels.info.chroma_site, ==, site);
      rgba.colorimetry.primaries = info.colorimetry.primaries;
      rgba.colorimetry.transfer = info.colorimetry.transfer;
      g_assert_true(draw.upload(&frame));
      g_assert_true(draw.used_planes);
      glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                             GL_TEXTURE_2D, draw.output, 0);
      std::vector<uint8_t> pixels(w * h * 4);
      glReadPixels(0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, pixels.data());
      g_assert_cmpint(glGetError(), ==, GL_NO_ERROR);
      auto compare = [&](GstSample* input, const char* via, bool filtered) {
        g_autoptr(GstSample) expected = videoconvert(input, rgba);
        Frame reference;
        g_assert_true(reference.map(expected));
        compare_rgb(pixels, reference, GST_VIDEO_INFO_NAME(&info), via,
                    site == GST_VIDEO_CHROMA_SITE_MPEG2 ? "left" : "center",
                    filtered);
      };
      compare(planes, "", format != GST_VIDEO_FORMAT_I420);
      if (format == GST_VIDEO_FORMAT_I420) {
        // The direct I420 -> RGBA fast path in GStreamer 1.28 duplicates
        // chroma. Also exercise its filtered path with the same samples.
        GstVideoInfo nv12;
        g_assert_true(gst_video_info_set_format(&nv12, GST_VIDEO_FORMAT_NV12,
                                                w, h));
        nv12.colorimetry = info.colorimetry;
        nv12.chroma_site = site;
        g_autoptr(GstSample) packed = videoconvert(planes, nv12);
        Frame other;
        g_assert_true(other.map(packed));
        for (int c = 0; c < 3; ++c) {
          const auto sample = [c](const GstVideoFrame& f, int x, int y) {
            return GST_VIDEO_FRAME_COMP_DATA(&f, c)
                [y * GST_VIDEO_FRAME_COMP_STRIDE(&f, c) +
                 x * GST_VIDEO_FRAME_COMP_PSTRIDE(&f, c)];
          };
          for (int y = 0; y < (c ? h / 2 : h); ++y)
            for (int x = 0; x < (c ? w / 2 : w); ++x)
              g_assert_cmpint(sample(frame.pixels, x, y), ==,
                              sample(other.pixels, x, y));
        }
        compare(packed, " via NV12", true);
      }
    }
  }
  // A final populate after detach replaces the registered image in place.
  const auto output = draw.output;
  g_assert_true(draw.upload(nullptr));
  g_assert_cmpuint(draw.output, ==, output);
  g_assert_cmpint(draw.width, ==, 1);
  g_assert_cmpint(draw.height, ==, 1);
  uint8_t clear[4]{};
  glReadPixels(0, 0, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, clear);
  g_assert_cmpint(glGetError(), ==, GL_NO_ERROR);
  for (auto channel : clear) g_assert_cmpint(channel, ==, 0);
  glDeleteFramebuffers(1, &read);
}
}  // namespace video
