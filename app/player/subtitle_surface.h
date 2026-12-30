#pragma once

#include <gst/video/video.h>

#include <algorithm>
#include <cstdint>
#include <vector>

namespace subtitles {
// Group the covered lines, including their outlines and nearby lines.
// Bucket by bottom edge so joining them costs one sweep up the picture,
// regardless of the number or painting order of the masks.
class Lift {
 public:
  Lift(int height, int lift)
      : height(height), lift(lift), block(height),
        tops(lift ? height + 1 : 0, height) {}

  void include(int y, int h) {
    if (lift) tops[y + h] = std::min(tops[y + h], y);
  }
  void finish() {
    if (!lift) return;
    const int controls = height - lift;
    int bottom = height;
    for (; bottom > 0; --bottom) {
      if (tops[bottom] == height) continue;
      if (bottom <= controls &&
          (block == height || bottom + height / 40 < block)) break;
      block = std::min(block, tops[bottom]);
    }
    lift = std::min(lift, block - bottom);
  }
  int top(int y) const { return y - (y >= block ? lift : 0); }

 private:
  int height, lift, block;
  std::vector<int> tops;
};

// The second texture is transparent premultiplied RGBA at the size of
// the displayed film. It is never painted into a decoded video frame.
template <class Paint>
bool surface(int width, int height, uint64_t place, GstSample*& sample, Paint paint) {
  if (width < 1 || height < 1 || width > 4096 || height > 4096) return false;
  const size_t size = size_t(width) * height * 4;
  auto* pixels = static_cast<guint8*>(g_try_malloc0(size));
  if (!pixels) return false;
  g_autoptr(GstBuffer) buffer = gst_buffer_new_wrapped(pixels, size);
  if (!paint(pixels)) return false;
  GST_BUFFER_PTS(buffer) = place;
  GstVideoInfo info;
  if (!gst_video_info_set_format(&info, GST_VIDEO_FORMAT_RGBA, width, height))
    return false;
  g_autoptr(GstCaps) caps = gst_video_info_to_caps(&info);
  sample = gst_sample_new(buffer, caps, nullptr, nullptr);
  return sample != nullptr;
}
}  // namespace subtitles
