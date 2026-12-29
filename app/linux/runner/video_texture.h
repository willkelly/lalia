#pragma once

#include <flutter_linux/flutter_linux.h>

#include <functional>
#include <memory>

#include "../../../backend/screen/feed.h"

G_DECLARE_FINAL_TYPE(VideoTexture, video_texture, LALIA, VIDEO_TEXTURE,
                     FlTextureGL)

// Returns one owning reference. The caller manages texture registration.
VideoTexture* video_texture_new();

// Owns the feed and takes the newest share on demand. Pass null after
// stopping the listener; a draw already in progress delays release.
void video_texture_feed(VideoTexture* texture, const LaliaFeed* feed);

// Replace the picture with a transparent pixel on the next render tick.
void video_texture_clear(VideoTexture* texture);

// Borrows sample on any thread. On success the caller can signal a new frame.
typedef struct _GstSample GstSample;
namespace video {
struct FilmFrames;
}
bool video_texture_push(VideoTexture* texture, GstSample* sample,
                        const std::shared_ptr<video::FilmFrames>& film,
                        std::function<void()> failed = {});

#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
// One snapshot under the texture lock. Both instants are monotonic.
struct DisplayedFrame {
  guint64 pts;
  gint64 copied_at_us;
  gint64 read_at_us;
  uint64_t uploads = 0, plane_draws = 0;
};
DisplayedFrame video_texture_displayed(VideoTexture* texture);
#endif
