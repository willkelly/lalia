#ifndef RUNNER_PICTURE_SINK_H_
#define RUNNER_PICTURE_SINK_H_

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <memory>
#include <mutex>
#include <optional>
#include <utility>

// One per texture, for both films and watched streams. The current feed
// gives us RGBA after colour conversion, with the crop already applied.
// No platform handle or C++ object crosses the feed ABI.
class PictureSink {
 public:
  struct Frame {
    uint64_t epoch = 0;
    uint64_t revision = 0;  // Film revision or picture group, when known.
    uint64_t sequence = 0;  // Increasing within the epoch.
    std::optional<int64_t> pts_us;
    uint32_t width = 0, height = 0;
    // A consumer can retain the plane past replacement, clear or close.
    std::shared_ptr<const uint8_t> rgba;
    size_t length = 0, offset = 0, stride = 0;

    bool validSize() const {
      return width && width <= 4096 && height && height <= 4096;
    }

    bool valid() const {
      if (!rgba || !validSize() || offset > length) return false;
      const size_t row = width * 4;
      const size_t bytes = length - offset;
      return stride >= row && bytes >= row &&
             height - 1 <= (bytes - row) / stride;
    }
  };

  // No upload or packing while hidden. Release a replaced plane outside
  // the lock: its owner may have a callback of its own.
  bool submit(Frame frame) {
    if (!frame.valid()) return false;
    std::lock_guard<std::mutex> lock(mutex_);
    if (closed_ || frame.epoch != latest_.epoch ||
        (latest_.rgba && frame.sequence <= latest_.sequence)) {
      return false;
    }
    std::swap(frame, latest_);
    return true;
  }

  // Start a new epoch. A delayed clear cannot erase a newer target or
  // the first frame of a target that has already been cleared.
  void clear(uint64_t epoch) {
    Frame old;
    std::lock_guard<std::mutex> lock(mutex_);
    if (closed_ || epoch <= latest_.epoch) return;
    std::swap(old, latest_);
    latest_.epoch = epoch;
  }

  // Only the raster thread calls draw. It gets an owned, packed image.
  // A padded source is packed once, only if Flutter asks to see it.
  Frame draw() {
    Frame frame;
    {
      std::lock_guard<std::mutex> lock(mutex_);
      frame = latest_;
    }
    if (!frame.rgba) return {};
    const size_t row = frame.width * 4;
    if (frame.stride == row && frame.offset == 0) return frame;
    const size_t size = row * frame.height;
    auto packed = std::shared_ptr<uint8_t>(new uint8_t[size],
                                           std::default_delete<uint8_t[]>());
    for (size_t y = 0; y < frame.height; ++y) {
      std::memcpy(packed.get() + y * row,
                  frame.rgba.get() + frame.offset + y * frame.stride, row);
    }
    frame.rgba = std::move(packed);
    frame.stride = row;
    frame.length = size;
    frame.offset = 0;
    std::lock_guard<std::mutex> lock(mutex_);
    if (closed_ || frame.epoch != latest_.epoch) return {};
    if (frame.sequence == latest_.sequence) {
      std::swap(frame, latest_);
      return latest_;
    }
    return frame;
  }

  void close() {
    Frame old;
    std::lock_guard<std::mutex> lock(mutex_);
    closed_ = true;
    std::swap(old, latest_);
  }

 private:
  std::mutex mutex_;
  Frame latest_;
  bool closed_ = false;
};

#endif  // RUNNER_PICTURE_SINK_H_
