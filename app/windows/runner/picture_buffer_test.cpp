// The Rust histories stop at the feed. Flutter may draw an old texture
// after a new one is listening to the very same stream.
#include "picture_buffer.h"

#include <array>
#include <cstdio>
#include <limits>
#include <memory>
#include <random>
#include <thread>

namespace {
struct Stream {
  // Each open gets a handle. They share the listener and the newest picture.
  struct Handle {
    LaliaFeed feed;
    Stream* stream;
  };
  static Stream& Of(const LaliaFeed* feed) {
    return *reinterpret_cast<const Handle*>(feed)->stream;
  }
  static bool Take(const LaliaFeed* feed, LaliaPicture* out) {
    auto& s = Of(feed);
    if (!s.next) return false;
    *out = {s.next, 1, 1, &s};
    s.next = nullptr;
    ++s.taken;
    return true;
  }
  static void Drop(LaliaPicture picture) {
    ++static_cast<Stream*>(picture.owner)->dropped;
  }
  static void Listen(const LaliaFeed* feed, void (*wake)(void*), void* data) {
    auto& s = Of(feed);
    s.wake = wake;
    s.data = data;
    if (wake && s.next) wake(data);
  }
  static void Release(const LaliaFeed* feed) {
    Listen(feed, nullptr, nullptr);
    ++Of(feed).released;
  }
  void Put(const uint8_t* rgba) {
    next = rgba;
    if (wake) wake(data);
  }

  const uint8_t* next = nullptr;
  void (*wake)(void*) = nullptr;
  void* data = nullptr;
  int taken = 0, dropped = 0, released = 0;
};
}  // namespace

int CheckPictureBuffers() {
  int failures = 0;
  const auto check = [&](bool good, const char* why) {
    if (!good) {
      ++failures;
      std::printf("FAILED: %s\n", why);
    }
  };
  const uint8_t red[] = {255, 0, 0, 255}, blue[] = {0, 0, 255, 255};
  using Frame = PictureSink::Frame;
  int made = 0, returned = 0;
  auto pixel = [&](uint64_t epoch, uint64_t sequence, const uint8_t* data) {
    Frame frame;
    frame.width = frame.height = 1;
    frame.stride = frame.length = 4;
    frame.epoch = epoch;
    frame.sequence = sequence;
    ++made;
    frame.rgba = {data, [&](const uint8_t*) { ++returned; }};
    return frame;
  };
  {
    PictureSink sink;
    const uint8_t padded[] = {42, 255, 0, 0, 255, 53, 54, 0, 0, 255, 255};
    auto frame = pixel(0, 1, padded);
    frame.pts_us = 123;
    frame.revision = 8;
    frame.offset = 1;
    frame.height = 2;
    frame.stride = 6;
    frame.length = sizeof(padded);
    check(sink.submit(std::move(frame)), "accept padded rows");
    check(returned == 0, "hidden picture stays in its source format");
    auto packed = sink.draw();
    check(packed.pts_us == 123 && packed.revision == 8 &&
              packed.width == 1 && packed.height == 2 && packed.stride == 4 &&
              packed.offset == 0 && packed.length == 8 && packed.rgba &&
              std::memcmp(packed.rgba.get(), red, 4) == 0 &&
              std::memcmp(packed.rgba.get() + 4, blue, 4) == 0,
          "draw packs only pixels, retaining size and timing");
    check(returned == 1 && sink.draw().rgba == packed.rgba,
          "release source once and reuse the packed plane while paused");
    const auto huge = std::numeric_limits<size_t>::max();
    for (unsigned fault = 0; fault < 7; ++fault) {
      auto bad = pixel(0, 2, padded);
      bad.height = 2;
      bad.length = 8;
      switch (fault) {
        case 0: bad.width = 0; break;
        case 1: bad.height = 4097; break;
        case 2: bad.width = 4097; break;
        case 3: bad.offset = huge; break;
        case 4: bad.stride = 3; break;
        case 5: bad.stride = huge; break;
        case 6: bad.length = 7; break;
      }
      check(!sink.submit(std::move(bad)), "reject invalid layout");
    }
    check(sink.draw().rgba == packed.rgba, "a refusal leaves the picture");
  }
  check(made == returned, "return even the refused planes");

  // Flutter holds a picture on the raster thread while the producer
  // replaces it and the window goes away on the platform thread.
  {
    PictureSink sink;
    check(sink.submit(pixel(0, 1, red)), "submit before the seek");
    auto held = sink.draw();
    std::thread platform([&] {
      sink.clear(1);
      check(sink.submit(pixel(1, 0, blue)), "first picture after the seek");
      check(!sink.submit(pixel(0, 2, red)), "late picture before the seek");
      sink.close();
    });
    platform.join();
    check(made == returned + 1 && held.rgba.get() == red && !sink.draw().rgba,
          "the raster thread owns its picture through seek and close");
  }
  check(made == returned, "end the last draw after close");

  // Two independent sources. Hold a consumer across replacement, clear
  // and close. Check every draw against the last accepted submission.
  std::mt19937 random(145);
  for (int run = 0; run < 300; ++run) {
    struct Model {
      uint64_t epoch = 0, sequence = 0;
      const uint8_t* latest = nullptr;
      bool closed = false;
    };
    std::array<Model, 2> model{};
    std::array<PictureSink, 2> sinks;
    Frame held;
    for (int n = 0; n < 80; ++n) {
      const auto i = random() % 2;
      auto& s = sinks[i];
      auto& m = model[i];
      const auto which = random() % 10;
      if (which < 6) {
        const auto epoch = m.epoch && !which ? m.epoch - 1 : m.epoch;
        const auto sequence = m.sequence + (which == 1 ? 0 : 1);
        const auto* data = random() % 2 ? red : blue;
        const bool accept = !m.closed && epoch == m.epoch &&
                            (!m.latest || sequence > m.sequence);
        check(s.submit(pixel(epoch, sequence, data)) == accept,
              "accept only fresh pictures");
        if (accept) {
          m.sequence = sequence;
          m.latest = data;
        }
      } else if (which == 6) {
        s.clear(++m.epoch);
        m.latest = nullptr;
        m.sequence = 0;
      } else if (which == 7) {
        s.clear(m.epoch);
      } else if (which == 8 && n > 50) {
        s.close();
        m.latest = nullptr;
        m.closed = true;
      } else {
        held = s.draw();
      }
      for (size_t j = 0; j < sinks.size(); ++j) {
        const auto drawn = sinks[j].draw();
        const auto& expected = model[j];
        check(drawn.rgba.get() == expected.latest &&
                  (!drawn.rgba || (drawn.epoch == expected.epoch &&
                                   drawn.sequence == expected.sequence)),
              "draw agrees with this source alone");
      }
    }
    for (auto& s : sinks) s.close();
    check(made - returned == (held.rgba ? 1 : 0),
          "only the consumer can keep pixels after close");
    held = {};
    check(made == returned, "all source pixels returned once");
  }

  const LaliaFeed feed{Stream::Take, Stream::Drop, Stream::Listen, Stream::Release};
  {
    // The raster thread holds the frame while the window closes. Keep
    // premultiplied RGBA until Flutter has sampled the semi-transparent edge.
    const uint8_t edge[] = {128, 64, 32, 128};
    Stream s;
    Stream::Handle overlay{feed, &s};
    s.Put(edge);
    {
      PictureBuffer subtitles(&overlay.feed);
      const auto& drawing = subtitles.Newest();
      std::thread window([&] { subtitles.Close(); });
      window.join();
      check(s.released == 1 && s.dropped == 0 && drawing.valid(),
            "window close leaves the current subtitle drawing alive");
      if (drawing.valid()) {
        const auto* p = drawing.rgba.get();
        check(p[0] == 128 && p[1] == 64 && p[2] == 32 && p[3] == 128,
              "subtitle edge over black");
        const int white = 255 - p[3];
        check(p[0] + white == 255 && p[1] + white == 191 && p[2] + white == 159,
              "subtitle edge over white");
      }
    }
    check(s.dropped == 1, "return the last subtitle drawing only once");
  }
  // No texture, a texture before a picture, and one with a picture already.
  for (bool first : {false, true}) {
    Stream s;
    Stream::Handle a{feed, &s}, b{feed, &s};
    int wakes = 0;
    auto count = [](void* data) { ++*static_cast<int*>(data); };
    {
      auto old = std::make_unique<PictureBuffer>(&a.feed);
      if (first) s.Put(red);
      a.feed.listen(&a.feed, count, &wakes);
      check(wakes == int(first), "wake on a waiting picture only");
      check(old->Newest().rgba.get() == (first ? red : nullptr), "first draw");
      s.Put(red);
      s.Put(blue);
      check(old->Newest().rgba.get() == blue && old->Newest().rgba.get() == blue,
            "draw the newest picture and keep it");
      old->Close();
      check(s.released == 1 && !s.wake, "close releases the listener now");
      check(s.taken == s.dropped + 1, "close keeps the pixels");

      PictureBuffer next(&b.feed);
      b.feed.listen(&b.feed, count, &wakes);
      s.Put(red);
      check(old->Newest().rgba.get() == blue,
            "old draw leaves the new frame alone");
      old.reset();
      check(s.taken == s.dropped, "Flutter finished with the old picture");
      const int before = wakes;
      s.Put(blue);
      check(wakes == before + 1, "old disposal leaves the new listener alone");
      check(next.Newest().rgba.get() == blue, "the new texture draws");
      next.Close();
    }
    check(s.released == 2 && s.taken == s.dropped, "each returned once");
    { PictureBuffer refused(&a.feed); }
    check(s.released == 3 && !s.wake, "refusal returns the feed");
  }
  std::printf("Windows picture buffers: %d failures\n", failures);
  return failures;
}
