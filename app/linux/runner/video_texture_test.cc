// Exercise the real FlTextureGL callback with a recording destination.
// No GL entry points or Flutter engine are needed.
#include "video_texture.h"

#include <random>

#include "video_draw.h"

namespace {
int uploads = 0;
VideoTexture* clear_during_draw = nullptr;

int paint(VideoTexture* texture) {
  auto* gl = FL_TEXTURE_GL(texture);
  uint32_t target, name, width, height;
  g_assert_true(FL_TEXTURE_GL_GET_CLASS(gl)->populate(
      gl, &target, &name, &width, &height, nullptr));
  return name - 1;
}

void submit(VideoTexture* texture, int n) {
  GstVideoInfo info;
  g_assert_true(gst_video_info_set_format(&info, GST_VIDEO_FORMAT_NV12, 16, 12));
  g_autoptr(GstCaps) caps = gst_video_info_to_caps(&info);
  g_autoptr(GstBuffer) buffer =
      gst_buffer_new_allocate(nullptr, info.size, nullptr);
  gst_buffer_memset(buffer, 0, n, info.size);
  GST_BUFFER_PTS(buffer) = (100 + n) * GST_MSECOND;
  GstSegment segment;
  gst_segment_init(&segment, GST_FORMAT_TIME);
  segment.start = 100 * GST_MSECOND;
  g_autoptr(GstSample) sample = gst_sample_new(buffer, caps, &segment, nullptr);
  g_assert_true(video_texture_push(texture, sample, nullptr));
}

void films() {
  g_autoptr(VideoTexture) a = video_texture_new();
  g_autoptr(VideoTexture) b = video_texture_new();
  int latest[2]{};
  bool dirty[] = {true, true};
  int expected = 0;
  std::mt19937 random(992);
  for (int i = 0; i < 1000; ++i) {
    const int id = random() % 2;
    auto* slot = id ? a : b;
    const int op = random() % 8;
    if (op == 0) {
      latest[id] = 0;
      dirty[id] = true;
      video_texture_clear(slot);
    } else if (op <= 2) {
      g_assert_cmpint(paint(slot), ==, latest[id]);
      if (dirty[id]) ++expected;
      dirty[id] = false;
      const auto shown = video_texture_displayed(slot);
      const auto pts = latest[id] ? latest[id] * GST_MSECOND : GST_CLOCK_TIME_NONE;
      g_assert_true(shown.pts == pts);
    } else {
      latest[id] = 1 + random() % 254;
      dirty[id] = true;
      submit(slot, latest[id]);
    }
    g_assert_cmpint(uploads, ==, expected);
  }
  submit(a, 18);
  clear_during_draw = a;
  g_assert_cmpint(paint(a), ==, 0);
  g_assert_cmpint(paint(a), ==, 42);
}

struct Legacy : LaliaFeed {
  uint8_t latest[4]{};
  int takes = 0, drops = 0, releases = 0;
  Legacy() {
    take = [](const LaliaFeed* f, LaliaPicture* picture) {
      auto* self = const_cast<Legacy*>(static_cast<const Legacy*>(f));
      ++self->takes;
      *picture = {self->latest, 1, 1, self};
      return true;
    };
    drop = [](LaliaPicture p) { ++static_cast<Legacy*>(p.owner)->drops; };
    release = [](const LaliaFeed* f) {
      ++const_cast<Legacy*>(static_cast<const Legacy*>(f))->releases;
    };
  }
};

void shares() {
  Legacy first, second;
  g_autoptr(VideoTexture) slot = video_texture_new();
  video_texture_feed(slot, &first);
  for (int n = 1; n <= 30; ++n) first.latest[0] = n;
  g_assert_cmpint(first.takes, ==, 0);
  g_assert_cmpint(paint(slot), ==, 30);
  g_assert_cmpint(first.drops, ==, 1);
  video_texture_feed(slot, nullptr);
  g_assert_cmpint(first.releases, ==, 1);
  g_assert_cmpint(paint(slot), ==, 0);
  video_texture_feed(slot, &second);
  second.latest[0] = 42;
  g_assert_cmpint(paint(slot), ==, 42);
  video_texture_feed(slot, nullptr);
  g_assert_cmpint(first.takes, ==, 1);
  g_assert_cmpint(second.drops, ==, 1);
  g_assert_cmpint(second.releases, ==, 1);
}
}  // namespace

bool video::Draw::upload(const Frame* frame) {
  ++uploads;
  output = frame ? 1 + *static_cast<const uint8_t*>(frame->pixels.data[0]) : 1;
  if (clear_during_draw) {
    video_texture_clear(clear_during_draw);
    submit(clear_during_draw, 42);
    clear_during_draw = nullptr;
  }
  return true;
}

int main() {
  gst_init(nullptr, nullptr);
  films();
  shares();
}
