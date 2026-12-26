#include "FilmPixels.h"

#import <Foundation/Foundation.h>

#include <cstring>

// The bridge expects this private applemedia GstCoreVideoMeta layout:
// GstMeta followed by cvbuf and pixbuf (the same object for a pixel buffer).
// Do not infer a pointer from a mapped video plane or GstMemory.
CVPixelBufferRef FilmPixels::native(GstBuffer* buffer) {
  const auto* info = gst_meta_get_info("GstCoreVideoMeta");
  if (!info || info->size != sizeof(GstMeta) + 2 * sizeof(CVBufferRef))
    return nullptr;
  auto* meta = gst_buffer_get_meta(buffer, info->api);
  if (!meta || meta->info != info) return nullptr;
  CVBufferRef refs[2];
  std::memcpy(refs, meta + 1, sizeof(refs));
  if (!refs[0] || refs[0] != refs[1] ||
      CFGetTypeID(refs[0]) != CVPixelBufferGetTypeID())
    return nullptr;
  auto pixels = refs[0];
  if (CVPixelBufferGetPixelFormatType(pixels) != kCVPixelFormatType_32BGRA)
    return nullptr;
  return CVPixelBufferGetIOSurface(pixels) ? pixels : nullptr;
}

FilmPixels::~FilmPixels() {
  if (converter_) gst_video_converter_free(converter_);
  if (pool_) CVPixelBufferPoolRelease(pool_);
}

bool FilmPixels::configure(const GstVideoInfo& input) {
  if (converter_ && pool_ && gst_video_info_is_equal(&input, &input_))
    return true;
  if (converter_) gst_video_converter_free(converter_);
  if (pool_) CVPixelBufferPoolRelease(pool_);
  converter_ = nullptr;
  pool_ = nullptr;
  input_ = input;
  if (!gst_video_info_set_format(&output_, GST_VIDEO_FORMAT_BGRA, input.width,
                                 input.height))
    return false;
  output_.fps_n = input.fps_n;
  output_.fps_d = input.fps_d;
  output_.interlace_mode = input.interlace_mode;
  converter_ = gst_video_converter_new(&input_, &output_, nullptr);
  if (!converter_) return false;
  NSDictionary* attributes = @{
    (__bridge NSString*)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA),
    (__bridge NSString*)kCVPixelBufferWidthKey : @(input.width),
    (__bridge NSString*)kCVPixelBufferHeightKey : @(input.height),
    (__bridge NSString*)kCVPixelBufferIOSurfacePropertiesKey : @{},
    (__bridge NSString*)kCVPixelBufferMetalCompatibilityKey : @YES
  };
  return CVPixelBufferPoolCreate(nullptr, nullptr,
                                 (__bridge CFDictionaryRef)attributes,
                                 &pool_) == kCVReturnSuccess;
}

CVPixelBufferRef FilmPixels::frame(GstSample* sample) {
  GstVideoInfo info;
  auto* buffer = gst_sample_get_buffer(sample);
  auto* caps = gst_sample_get_caps(sample);
  if (!buffer || !caps || !gst_video_info_from_caps(&info, caps) ||
      info.width <= 0 || info.height <= 0 || info.width > 4096 ||
      info.height > 4096)
    return nullptr;
  if (auto pixels = native(buffer);
      pixels && GST_VIDEO_INFO_FORMAT(&info) == GST_VIDEO_FORMAT_BGRA &&
      CVPixelBufferGetWidth(pixels) == size_t(info.width) &&
      CVPixelBufferGetHeight(pixels) == size_t(info.height))
    return CVPixelBufferRetain(pixels);

  // For decoders without a usable surface, do the player's usual colour
  // conversion straight into Metal-compatible storage. Flutter never has
  // to copy the result and the pool cannot reuse a still-visible picture.
  if (!configure(info)) return nullptr;
  CVPixelBufferRef pixels = nullptr;
  if (CVPixelBufferPoolCreatePixelBuffer(nullptr, pool_, &pixels) !=
      kCVReturnSuccess)
    return nullptr;
  GstVideoFrame source{}, dest{};
  if (!gst_video_frame_map(&source, &input_, buffer, GST_MAP_READ)) {
    CVPixelBufferRelease(pixels);
    return nullptr;
  }
  if (CVPixelBufferLockBaseAddress(pixels, 0) != kCVReturnSuccess) {
    gst_video_frame_unmap(&source);
    CVPixelBufferRelease(pixels);
    return nullptr;
  }
  dest.info = output_;
  dest.info.stride[0] = static_cast<gint>(CVPixelBufferGetBytesPerRow(pixels));
  dest.data[0] = CVPixelBufferGetBaseAddress(pixels);
  gst_video_converter_frame(converter_, &source, &dest);
  CVPixelBufferUnlockBaseAddress(pixels, 0);
  gst_video_frame_unmap(&source);
  return pixels;
}
