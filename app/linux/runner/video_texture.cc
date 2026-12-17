#include "video_texture.h"

#include <gst/video/video.h>

#include <cstring>
#include <utility>

struct _VideoTexture {
  FlPixelBufferTexture parent_instance;
  GMutex mutex;
  GstVideoFrame pending;
  bool clear;
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
  GstClockTime pending_pts;
  GstClockTime displayed_pts;
  gint64 copied_at_us;
#endif

  // Only the render thread replaces the pixels returned to Flutter.
  GstVideoFrame displayed;
  uint8_t* packed;
  gsize capacity;
};

G_DEFINE_TYPE(VideoTexture, video_texture, fl_pixel_buffer_texture_get_type())

static gboolean copy_pixels(FlPixelBufferTexture* base, const uint8_t** buffer,
                            uint32_t* width, uint32_t* height, GError**) {
  auto* self = LALIA_VIDEO_TEXTURE(base);
  g_mutex_lock(&self->mutex);
  GstVideoFrame next = std::exchange(self->pending, GstVideoFrame{});
  const bool clear = std::exchange(self->clear, false);
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
  const auto pts = self->pending_pts;
  if (clear) {
    self->displayed_pts = GST_CLOCK_TIME_NONE;
    self->copied_at_us = 0;
  }
#endif
  g_mutex_unlock(&self->mutex);

  auto& frame = self->displayed;
  if (next.buffer || clear) {
    if (frame.buffer) gst_video_frame_unmap(&frame);
    frame = next;
  }
  if (!frame.buffer) {
    static constexpr uint8_t transparent[4] = {};
    *buffer = transparent;
    *width = *height = 1;
    return TRUE;
  }

  *width = GST_VIDEO_FRAME_WIDTH(&frame);
  *height = GST_VIDEO_FRAME_HEIGHT(&frame);
  const auto* data = static_cast<const uint8_t*>(frame.data[0]);
  const gsize stride = GST_VIDEO_FRAME_PLANE_STRIDE(&frame, 0);
  const gsize row = *width * 4;
  if (stride != row && next.buffer) {
    const gsize size = row * *height;
    if (size > self->capacity) {
      self->packed = static_cast<uint8_t*>(g_realloc(self->packed, size));
      self->capacity = size;
    }
    for (gsize y = 0; y < *height; ++y)
      std::memcpy(self->packed + y * row, data + y * stride, row);
  }
  *buffer = stride == row ? data : self->packed;
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
  if (next.buffer) {
    g_mutex_lock(&self->mutex);
    self->displayed_pts = pts;
    self->copied_at_us = g_get_monotonic_time();
    g_mutex_unlock(&self->mutex);
  }
#endif
  return TRUE;
}

static void video_texture_finalize(GObject* object) {
  auto* self = LALIA_VIDEO_TEXTURE(object);
  if (self->pending.buffer) gst_video_frame_unmap(&self->pending);
  if (self->displayed.buffer) gst_video_frame_unmap(&self->displayed);
  g_free(self->packed);
  g_mutex_clear(&self->mutex);
  G_OBJECT_CLASS(video_texture_parent_class)->finalize(object);
}

static void video_texture_class_init(VideoTextureClass* klass) {
  FL_PIXEL_BUFFER_TEXTURE_CLASS(klass)->copy_pixels = copy_pixels;
  G_OBJECT_CLASS(klass)->finalize = video_texture_finalize;
}

static void video_texture_init(VideoTexture* self) {
  g_mutex_init(&self->mutex);
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
  self->displayed_pts = GST_CLOCK_TIME_NONE;
#endif
}

#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
DisplayedFrame video_texture_displayed(VideoTexture* texture) {
  g_mutex_lock(&texture->mutex);
  const DisplayedFrame frame{texture->displayed_pts, texture->copied_at_us,
                             g_get_monotonic_time()};
  g_mutex_unlock(&texture->mutex);
  return frame;
}
#endif

VideoTexture* video_texture_new() {
  return LALIA_VIDEO_TEXTURE(g_object_new(video_texture_get_type(), nullptr));
}

void video_texture_clear(VideoTexture* texture) {
  g_mutex_lock(&texture->mutex);
  auto old = std::exchange(texture->pending, GstVideoFrame{});
  texture->clear = true;
  g_mutex_unlock(&texture->mutex);
  if (old.buffer) gst_video_frame_unmap(&old);
}

bool video_texture_push(VideoTexture* texture, GstSample* sample) {
  if (!texture || !sample) return false;
  GstCaps* caps = gst_sample_get_caps(sample);
  GstBuffer* buffer = gst_sample_get_buffer(sample);
  GstVideoInfo info;
  if (!buffer || !caps || !gst_caps_is_fixed(caps) ||
      !gst_video_info_from_caps(&info, caps) ||
      GST_VIDEO_INFO_FORMAT(&info) != GST_VIDEO_FORMAT_RGBA || info.width < 1 ||
      info.width > 4096 || info.height < 1 || info.height > 4096)
    return false;
  const auto* meta = gst_buffer_get_video_meta(buffer);
  if (meta && (meta->format != GST_VIDEO_FORMAT_RGBA || meta->n_planes != 1 ||
               meta->width != static_cast<guint>(info.width) ||
               meta->height != static_cast<guint>(info.height)))
    return false;

  // A read mapping owns a buffer reference and respects per-buffer video meta.
  GstVideoFrame frame{};
  if (!gst_video_frame_map(&frame, &info, buffer, GST_MAP_READ)) return false;
  const int stride = GST_VIDEO_FRAME_PLANE_STRIDE(&frame, 0);
  const int row = info.width * 4;
  const auto& map = frame.map[0];
  const auto offset = reinterpret_cast<uintptr_t>(frame.data[0]) -
                      reinterpret_cast<uintptr_t>(map.data);
  if (stride < row || !map.data || offset > map.size ||
      static_cast<uint64_t>(stride) * (info.height - 1) + row >
          map.size - offset) {
    gst_video_frame_unmap(&frame);
    return false;
  }

  g_mutex_lock(&texture->mutex);
  texture->clear = false;
  std::swap(texture->pending, frame);
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
  // Position queries use stream time, not the container's timestamp origin.
  const auto* segment = gst_sample_get_segment(sample);
  texture->pending_pts =
      segment && segment->format == GST_FORMAT_TIME
          ? gst_segment_to_stream_time(segment, GST_FORMAT_TIME,
                                       GST_BUFFER_PTS(buffer))
          : GST_CLOCK_TIME_NONE;
#endif
  g_mutex_unlock(&texture->mutex);
  if (frame.buffer) gst_video_frame_unmap(&frame);
  return true;
}
