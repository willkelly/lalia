#pragma once

#include <CoreVideo/CoreVideo.h>
#include <gst/video/video.h>

// One converter per screen for software codecs. The result is owned by
// the caller and remains valid after releasing the sample and the player.
class FilmPixels {
 public:
  FilmPixels() = default;
  ~FilmPixels();
  FilmPixels(const FilmPixels&) = delete;
  FilmPixels& operator=(const FilmPixels&) = delete;

  CVPixelBufferRef frame(GstSample* sample);
  // Borrowed from the buffer. Null for ordinary CPU memory.
  static CVPixelBufferRef native(GstBuffer* buffer);

 private:
  bool configure(const GstVideoInfo& input);
  GstVideoInfo input_{}, output_{};
  GstVideoConverter* converter_ = nullptr;
  CVPixelBufferPoolRef pool_ = nullptr;
};
