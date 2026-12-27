#ifndef RUNNER_PICTURE_BUFFER_H_
#define RUNNER_PICTURE_BUFFER_H_

#include <mutex>
#include <utility>

#include "../../../backend/screen/feed.h"
#include "picture_sink.h"

class PictureBuffer {
 public:
  explicit PictureBuffer(const LaliaFeed* feed) : feed_(feed) {}
  PictureBuffer(const PictureBuffer&) = delete;
  PictureBuffer& operator=(const PictureBuffer&) = delete;
  ~PictureBuffer() { Close(); }

  // Only the render thread replaces pixels. They live until its next draw
  // or the end of the texture, even if the platform thread closes the feed.
  const PictureSink::Frame& Newest() {
    LaliaPicture next{};
    void (*drop)(LaliaPicture) = nullptr;
    {
      std::lock_guard<std::mutex> lock(mutex_);
      if (!feed_) return shown_;
      if (feed_->take(feed_, &next)) drop = feed_->drop;
    }
    if (drop) {
      // A successful take owns one picture, independent of the feed.
      // The packed ABI gives no timestamps or strides. Count takes only.
      PictureSink::Frame frame;
      frame.sequence = ++sequence_;
      frame.width = next.width;
      frame.height = next.height;
      if (frame.validSize()) {
        frame.stride = size_t(next.width) * 4;
        frame.length = frame.stride * next.height;
      }
      frame.rgba = {next.rgba, [drop, next](const uint8_t*) { drop(next); }};
      sink_.submit(std::move(frame));
    }
    if (auto frame = sink_.draw(); frame.rgba) shown_ = std::move(frame);
    return shown_;
  }

  // Release ends the stream's listener. Do it before another texture can
  // start listening, even when Flutter will finish with this one later.
  void Close() {
    const LaliaFeed* feed;
    {
      std::lock_guard<std::mutex> lock(mutex_);
      feed = std::exchange(feed_, nullptr);
    }
    if (feed) {
      sink_.close();
      feed->release(feed);
    }
  }

 private:
  std::mutex mutex_;
  const LaliaFeed* feed_;
  PictureSink sink_;
  uint64_t sequence_ = 0;
  PictureSink::Frame shown_;
};

#endif  // RUNNER_PICTURE_BUFFER_H_
