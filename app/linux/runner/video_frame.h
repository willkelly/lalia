#pragma once

#include <gst/video/video.h>

#include <atomic>
#include <memory>

#include "../../../backend/screen/feed.h"

namespace video {
// One per opening. A late GL refusal can only affect its own film.
struct FilmFrames {
  std::atomic_bool software{false};

  // Takes the appsink's reference on the streaming thread. Returns an
  // owned sample ready for the window, or null on failure.
  GstSample* prepare(GstSample* sample) const;
};

// One read mapping keeps the decoder's buffer (or the feed's owner) alive.
// GstVideoFrame carries the dimensions, colour, planes and byte strides.
struct Frame {
  GstVideoFrame pixels{};
  std::shared_ptr<FilmFrames> film;
  void* native_surface = nullptr;
  GstClockTime pts = GST_CLOCK_TIME_NONE;

  Frame() = default;
  Frame(const Frame&) = delete;
  Frame& operator=(const Frame&) = delete;
  ~Frame();

  bool map(GstSample* sample);
  // Takes ownership even on refusal.
  bool take(LaliaFrame frame, void (*drop)(LaliaPicture));
  std::unique_ptr<Frame> rgba() const;

 private:
  bool map(const GstVideoInfo& info, GstBuffer* buffer);
};

// The shader reconstructs code values from one or two little-endian bytes.
struct Conversion {
  int planes;
  int bytes;
  float unpack[2];
  float black[3];
  float matrix[9];  // column major
};
bool conversion(const GstVideoInfo& info, Conversion& result);
}  // namespace video
