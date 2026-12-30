// The Windows texture consumes one LaliaFeed. Neither the renderer nor
// Flutter needs GStreamer headers or owns any of the DLL's allocations.
#include "library.h"

#include <gst/video/video.h>

#include <cstring>
#include <mutex>
#include <new>
#include <utility>

#include "../../backend/screen/feed.h"
#include "player.h"

namespace {

// A read mapping holds its own reference, even after the player closes.
struct Frame {
  GstVideoFrame video{};
  std::unique_ptr<uint8_t[]> packed;

  ~Frame() {
    if (video.buffer) gst_video_frame_unmap(&video);
  }

  bool map(GstSample* sample) {
    auto* caps = gst_sample_get_caps(sample);
    auto* buffer = gst_sample_get_buffer(sample);
    GstVideoInfo info;
    if (!buffer || !caps || !gst_caps_is_fixed(caps) ||
        !gst_video_info_from_caps(&info, caps) ||
        GST_VIDEO_INFO_FORMAT(&info) != GST_VIDEO_FORMAT_RGBA ||
        info.width < 1 || info.width > 4096 ||
        info.height < 1 || info.height > 4096)
      return false;
    const auto* meta = gst_buffer_get_video_meta(buffer);
    if (meta && (meta->format != GST_VIDEO_FORMAT_RGBA || meta->n_planes != 1 ||
                 meta->width != static_cast<guint>(info.width) ||
                 meta->height != static_cast<guint>(info.height)))
      return false;
    GstVideoFrame mapped{};
    if (!gst_video_frame_map(&mapped, &info, buffer, GST_MAP_READ)) return false;
    video = mapped;
    const auto& plane = video.map[0];
    const auto offset = reinterpret_cast<uintptr_t>(video.data[0]) -
                        reinterpret_cast<uintptr_t>(plane.data);
    const int stride = GST_VIDEO_FRAME_PLANE_STRIDE(&video, 0);
    const int row = info.width * 4;
    return plane.data && offset <= plane.size && stride >= row &&
           uint64_t(stride) * (info.height - 1) + row <= plane.size - offset;
  }

  LaliaPicture picture() {
    // A failed take leaves the old picture on screen. Publish a transparent
    // pixel instead when the player clears it (e.g. an audio-only tail).
    static constexpr uint8_t clear[4]{};
    if (!video.buffer) return {clear, 1, 1, this};
    const uint32_t width = GST_VIDEO_FRAME_WIDTH(&video);
    const uint32_t height = GST_VIDEO_FRAME_HEIGHT(&video);
    const size_t row = width * 4;
    const size_t stride = GST_VIDEO_FRAME_PLANE_STRIDE(&video, 0);
    const auto* data = static_cast<const uint8_t*>(video.data[0]);
    if (stride == row) return {data, width, height, this};
    // Only pack a padded frame if Flutter actually asks to draw it.
    packed.reset(new (std::nothrow) uint8_t[row * height]);
    if (!packed) return {};
    for (size_t y = 0; y < height; ++y)
      std::memcpy(packed.get() + y * row, data + y * stride, row);
    gst_video_frame_unmap(&video);
    video = {};
    return {packed.get(), width, height, this};
  }
};

struct Frames {
  std::mutex mutex;
  std::unique_ptr<Frame> latest;
  void (*wake)(void*) = nullptr;
  void* data = nullptr;

  // The feed contract prohibits re-entry. Holding the lock through wake
  // lets release wait for the last callback before its target disappears.
  void notify() const {
    if (wake && latest) wake(data);
  }
};

struct Feed final : LaliaFeed {
  explicit Feed(std::shared_ptr<Frames> frames)
      : LaliaFeed{take_picture, drop_picture, listen_to_frames, release_feed},
        frames(std::move(frames)) {}

  const std::shared_ptr<Frames> frames;

  static bool take_picture(const LaliaFeed* feed, LaliaPicture* out) {
    auto& frames = *static_cast<const Feed*>(feed)->frames;
    std::unique_ptr<Frame> next;
    {
      std::lock_guard<std::mutex> lock(frames.mutex);
      next = std::move(frames.latest);
    }
    if (!next) return false;
    *out = next->picture();
    if (!out->owner) return false;
    next.release();  // Now owned by the picture, independent of the feed.
    return true;
  }

  static void drop_picture(LaliaPicture picture) {
    delete static_cast<Frame*>(picture.owner);
  }

  static void listen_to_frames(const LaliaFeed* feed, void (*wake)(void*),
                               void* data) {
    auto& frames = *static_cast<const Feed*>(feed)->frames;
    std::lock_guard<std::mutex> lock(frames.mutex);
    frames.wake = wake;
    frames.data = data;
    frames.notify();
  }

  static void release_feed(const LaliaFeed* feed) {
    listen_to_frames(feed, nullptr, nullptr);
    delete static_cast<const Feed*>(feed);
  }
};

class Plane {
 public:
  int64_t id() {
    // Once, after preroll or track listing. Even late replies own a feed.
    const LaliaFeed* feed = new Feed(frames_);
    return reinterpret_cast<int64_t>(feed);
  }

  bool show(GstSample* sample) {
    auto frame = std::make_unique<Frame>();
    if (sample && !frame->map(sample)) return false;
    std::lock_guard<std::mutex> lock(frames_->mutex);
    frames_->latest.swap(frame);
    frames_->notify();
    return true;
  }

 private:
  const std::shared_ptr<Frames> frames_ = std::make_shared<Frames>();
};

class FilmScreen final : public PlayerScreen {
 public:
  int64_t id() override { return picture_.id(); }
  bool show(GstSample* sample) override { return picture_.show(sample); }
  int64_t subtitle_id() override { return subtitles_.id(); }
  bool subtitle(GstSample* sample, std::function<void()>) override {
    return subtitles_.show(sample);
  }

 private:
  Plane picture_, subtitles_;
};
}  // namespace

std::unique_ptr<PlayerScreen> make_film_screen() {
  return std::make_unique<FilmScreen>();
}
