#pragma once

#include <flutter_linux/flutter_linux.h>
#include <gst/gst.h>

G_DECLARE_FINAL_TYPE(VideoTexture, video_texture, LALIA, VIDEO_TEXTURE,
                     FlPixelBufferTexture)

// Returns one owning reference. The caller manages texture registration.
VideoTexture* video_texture_new();

// Replace the picture with a transparent pixel on the next render tick.
void video_texture_clear(VideoTexture* texture);

// Borrows sample on any thread. On success the caller can signal a new frame.
bool video_texture_push(VideoTexture* texture, GstSample* sample);

#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
// One snapshot under the texture lock. Both instants are monotonic.
struct DisplayedFrame {
  GstClockTime pts;
  gint64 copied_at_us;
  gint64 read_at_us;
};
DisplayedFrame video_texture_displayed(VideoTexture* texture);
#endif
