// The Rust histories stop at the feed. Flutter may draw an old texture
// after a new one is listening to the very same stream.
#include "picture_buffer.h"

#include <cstdio>
#include <memory>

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
  const LaliaFeed feed{Stream::Take, Stream::Drop, Stream::Listen, Stream::Release};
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
      check(old->Newest().rgba == (first ? red : nullptr), "first draw");
      s.Put(red);
      s.Put(blue);
      check(old->Newest().rgba == blue && old->Newest().rgba == blue,
            "draw the newest picture and keep it");
      old->Close();
      check(s.released == 1 && !s.wake, "close releases the listener now");
      check(s.taken == s.dropped + 1, "close keeps the pixels");

      PictureBuffer next(&b.feed);
      b.feed.listen(&b.feed, count, &wakes);
      s.Put(red);
      check(old->Newest().rgba == blue, "old draw leaves the new frame alone");
      old.reset();
      check(s.taken == s.dropped, "Flutter finished with the old picture");
      const int before = wakes;
      s.Put(blue);
      check(wakes == before + 1, "old disposal leaves the new listener alone");
      check(next.Newest().rgba == blue, "the new texture draws");
      next.Close();
    }
    check(s.released == 2 && s.taken == s.dropped, "each returned once");
    { PictureBuffer refused(&a.feed); }
    check(s.released == 3 && !s.wake, "refusal returns the feed");
  }
  std::printf("Windows picture buffers: %d failures\n", failures);
  return failures;
}
