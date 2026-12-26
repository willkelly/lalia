#ifndef RUNNER_PICTURE_BUFFER_H_
#define RUNNER_PICTURE_BUFFER_H_

#include <mutex>
#include <utility>

#include "../../../backend/screen/feed.h"

class PictureBuffer {
 public:
  explicit PictureBuffer(const LaliaFeed* feed)
      : feed_(feed), drop_(feed->drop) {}
  PictureBuffer(const PictureBuffer&) = delete;
  PictureBuffer& operator=(const PictureBuffer&) = delete;
  ~PictureBuffer() {
    Close();
    if (picture_.owner) drop_(picture_);
  }

  // Only the render thread replaces pixels. They live until its next draw
  // or the end of the texture, even if the platform thread closes the feed.
  LaliaPicture Newest() {
    std::lock_guard<std::mutex> lock(mutex_);
    LaliaPicture next;
    if (feed_ && feed_->take(feed_, &next)) {
      if (picture_.owner) drop_(picture_);
      picture_ = next;
    }
    return picture_;
  }

  // Release ends the stream's listener. Do it before another texture can
  // start listening, even when Flutter will finish with this one later.
  void Close() {
    const LaliaFeed* feed;
    {
      std::lock_guard<std::mutex> lock(mutex_);
      feed = std::exchange(feed_, nullptr);
    }
    if (feed) feed->release(feed);
  }

 private:
  std::mutex mutex_;
  const LaliaFeed* feed_;
  void (*const drop_)(LaliaPicture);
  LaliaPicture picture_{};
};

#endif  // RUNNER_PICTURE_BUFFER_H_
