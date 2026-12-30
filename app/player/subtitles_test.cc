// Made packets and pads, and a reader held inside a lookup. No film
// files, GL context or Flutter engine are needed.
#include "subtitles.h"
#include "subtitle_bitmaps.h"

#include <gst/video/video.h>

#include <future>

namespace {
using namespace subtitles;

void bytes(std::string& out, std::initializer_list<int> data) {
  for (auto value : data) out += char(value);
}

// Two 8x2 rectangles, a sign and dialogue. A normal display set
// changes just the palette. No objects means clear.
std::string pgs(int state, int luma, int count = 2) {
  std::string packet;
  bytes(packet, {0x16, 0, 11 + count * 8, 1, 64, 0, 180, 16, 0, 1, state,
                 state ? 0 : 128, 0, count});
  for (int i = 0; i < count; ++i)
    bytes(packet, {0, i, 0, 0, 0, i ? 150 : 80, 0, i ? 170 : 10});
  if (count) bytes(packet, {0x14, 0, 7, 0, 0, 1, luma, 128, 128, 255});
  if (state) {
    for (int i = 0; i < count; ++i)
      bytes(packet, {0x15, 0, 21, 0, i, 0, 192, 0, 0, 14, 0, 8, 0, 2,
                     0, 0x88, 1, 0, 0, 0, 0x88, 1, 0, 0});
  }
  bytes(packet, {0x80, 0, 0});
  return packet;
}

// A sign and dialogue in the bars of a full HD film. Each is a 60x60
// octagon. For filtering, use just two white pixels on a 2x2 diagonal.
std::string shapes(bool diagonal) {
  const int n = diagonal ? 2 : 60;
  const int count = diagonal ? 1 : 2;
  std::string packet, rows;
  bytes(packet, {0x16, 0, 11 + 8 * count, 7, 128, 4, 56, 16, 0, 1, 128,
                 0, 0, count});
  for (int i = 0; i < count; ++i) {
    const int x = diagonal ? 80 : 930, y = i ? 1000 : 20;
    bytes(packet, {0, 0, 0, 0, x >> 8, x & 255, y >> 8, y & 255});
  }
  bytes(packet, {0x14, 0, 7, 0, 0, 1, 235, 128, 128, 255});
  for (int y = 0; y < n; ++y) {
    const int inset = std::max(0, 12 - std::min(y, n - 1 - y));
    for (int x = 0; x < n; ++x)
      rows += (diagonal ? x == y : x >= inset && x < n - inset) ? '\1' : '\2';
    bytes(rows, {0, 0});
  }
  const int size = int(rows.size()) + 4;
  bytes(packet, {0x15, (size + 7) >> 8, (size + 7) & 255,
                 0, 0, 0, 192, 0, size >> 8, size & 255, 0, n, 0, n});
  packet += rows;
  bytes(packet, {0x80, 0, 0});
  return packet;
}

// Two interlaced fields, a rectangle at (90,90), palette index 1.
// Start at 9 and stop at 90 ticks of the DVD clock.
std::string dvd() {
  std::string packet;
  bytes(packet, {0, 36, 0, 6, 0x21, 0x21, 0, 9, 0, 30, 1,
                 3, 0, 0x10, 4, 0, 0xf0, 5, 5, 0xa0, 97, 5, 0xa0, 91,
                 6, 0, 4, 0, 5, 255, 0, 90, 0, 30, 2, 255});
  return packet;
}

void bitmaps() {
  auto decoder = Bitmaps::open(Format::pgs, {}, 320, 180);
  g_assert_nonnull(decoder.get());
  Choice layout{1, 320, 180};
  auto draw = [&](uint64_t ms) {
    bool changed;
    g_autoptr(GstSample) sample = nullptr;
    g_assert_true(decoder->draw(layout, ms * GST_MSECOND, true, changed, sample));
    g_assert_true(changed);
    std::string pixels;
    if (sample) {
      auto* buffer = gst_sample_get_buffer(sample);
      pixels.resize(layout.width * layout.height * 4);
      g_assert_cmpuint(gst_buffer_extract(buffer, 0, pixels.data(), pixels.size()),
                       ==, pixels.size());
    }
    return pixels;
  };
  auto pixel = [&](const std::string& pixels, int x, int y) {
    return pixels.substr(4 * (y * layout.width + x), 4);
  };
  auto first = pgs(0x80, 235);
  g_assert_true(decoder->add(first.substr(0, 30), 0));
  g_assert_true(draw(0).empty());
  g_assert_true(decoder->add(first.substr(30), 0));
  const auto shown = draw(1000);
  g_assert_false(shown.empty());
  const std::string white(4, '\xff'), blank(4, '\0');
  g_assert_true(pixel(shown, 80, 10) == white);
  g_assert_true(pixel(shown, 150, 170) == white);
  layout.lift = 30;
  const auto lifted = draw(1000);
  g_assert_true(pixel(lifted, 80, 10) == white);
  g_assert_true(pixel(lifted, 150, 140) == white);
  g_assert_true(pixel(lifted, 150, 170) == blank);
  layout.size = 200;
  const auto larger = draw(1000);
  g_assert_true(pixel(larger, 146, 138) == white);
  g_assert_true(pixel(larger, 145, 138) == blank);
  g_assert_true(pixel(larger, 161, 141) == white);
  g_assert_true(pixel(larger, 161, 142) == blank);
  layout = {1, 320, 180};
  g_assert_true(decoder->add(pgs(0, 16), GST_SECOND));
  g_assert_true(pixel(draw(1500), 150, 170) == std::string("\0\0\0\xff", 4));
  g_assert_true(decoder->add(pgs(0, 16, 0), 2 * GST_SECOND));
  g_assert_true(draw(2000).empty());
  // An incomplete set cannot swallow the next independent picture.
  g_assert_true(decoder->add(first.substr(0, 30), 0));
  g_assert_true(draw(0).empty());
  g_assert_true(decoder->add(pgs(0x40, 235), GST_SECOND));
  g_assert_true(draw(1000) == shown);
  // An acquisition defining only colour 2 must not inherit colour 1.
  auto other = pgs(0x40, 235);
  other[35] = 2;
  g_assert_true(decoder->add(other, 2 * GST_SECOND));
  g_assert_true(draw(2000).empty());
  g_assert_true(decoder->add(pgs(0, 235), 3 * GST_SECOND));
  g_assert_true(draw(3000) == shown);
  // Crop four pixels out of the first object, keeping its screen origin.
  auto cropped = first;
  cropped[2] += 8;
  cropped[17] = char(0x80);
  cropped.insert(22, std::string("\0\2\0\0\0\4\0\2", 8));
  g_assert_true(decoder->add(cropped, 0));
  const auto sign = draw(0);
  g_assert_true(pixel(sign, 83, 10) == white);
  g_assert_true(pixel(sign, 84, 10) == blank);
  g_assert_true(pixel(sign, 150, 170) == white);
  cropped[23] = 5;  // Crop runs past the object's right edge.
  g_assert_true(decoder->add(cropped, 0));
  g_assert_true(draw(0).empty());
  for (auto [at, value] : {std::pair{3, 16}, {13, 3}, {33, 8}, {47, 255},
                           {50, 127}, {53, 128}}) {
    auto broken = first;
    broken[at] = char(value);
    g_assert_true(decoder->add(broken, 0));
    g_assert_true(draw(0).empty());
    g_assert_true(decoder->add(pgs(0x40, 235), 0));
    g_assert_true(draw(0) == shown);
  }
  for (auto [w, h] : {std::pair{1920, 800}, {1280, 536}}) {
    layout = {1, w, h};
    decoder = Bitmaps::open(Format::pgs, {}, w, h);
    g_assert_true(decoder->add(shapes(false), 0));
    const auto frame = draw(0);
    const int side = w / 32;
    const int left = (w - side) / 2;
    for (int top : {0, h - side}) {
      const int middle = top + side / 2;
      g_assert_true(pixel(frame, left, top) == blank);
      g_assert_true(pixel(frame, left - 1, middle) == blank);
      g_assert_true(pixel(frame, left, middle) == white);
      g_assert_true(pixel(frame, left + side - 1, middle) == white);
      g_assert_true(pixel(frame, left + side, middle) == blank);
      g_assert_true(pixel(frame, w / 2, top) == white);
      g_assert_true(pixel(frame, w / 2, top + side - 1) == white);
    }
    g_assert_true(pixel(frame, w / 2, side) == blank);
    g_assert_true(pixel(frame, w / 2, h - side - 1) == blank);
  }
  decoder = Bitmaps::open(Format::pgs, {}, 1920, 1080);
  g_assert_true(decoder->add(shapes(true), 0));
  layout = {1, 960, 540};
  g_assert_true(pixel(draw(0), 40, 10) == std::string(4, char(128)));
  layout = {1, 1920, 1080, 200};
  const auto twice = draw(0);
  g_assert_true(pixel(twice, 79, 18) == white);
  g_assert_true(pixel(twice, 80, 18) == std::string(4, char(191)));
  g_assert_true(pixel(twice, 80, 19) == std::string(4, char(159)));
  g_assert_true(pixel(twice, 82, 18) == blank);

  layout = {1, 320, 180};
  const std::string header =
      "size: 320x180\r\npalette: 000000, ff0000, 111111, 111111, 111111, 111111, "
      "111111, 111111, 111111, 111111, 111111, 111111, 111111, 111111, 111111, 111111\n";
  g_assert_null(Bitmaps::open(Format::vobsub, "size: 4096x4096", 320, 180));
  g_assert_null(Bitmaps::open(Format::vobsub, "size: 320x1800oops", 320, 180));
  g_assert_null(Bitmaps::open(Format::vobsub, header + "size: 720x480", 320, 180));
  g_assert_null(Bitmaps::open(Format::vobsub, header + "palette: ff0000", 320, 180));
  decoder = Bitmaps::open(Format::vobsub, header, 320, 180);
  g_assert_nonnull(decoder.get());
  g_assert_true(decoder->add(dvd(), GST_SECOND));
  g_assert_true(draw(1101).empty());
  layout.width = 640;
  const auto red = draw(1102);
  g_assert_false(red.empty());
  g_assert_true(pixel(red, 180, 90) == std::string("\xff\0\0\xff", 4));
  g_assert_true(pixel(red, 195, 91) == pixel(red, 180, 90));
  g_assert_true(pixel(red, 196, 91) == blank);
  g_assert_true(draw(2023) == red);
  g_assert_true(draw(2024).empty());
  auto broken = dvd();
  broken[18] = char(0xaf);  // Right edge beyond the canvas.
  g_assert_true(decoder->add(broken, GST_SECOND));
  g_assert_true(draw(1500).empty());
  g_assert_true(decoder->add(dvd(), GST_SECOND));
  g_assert_true(draw(1500) == red);
  g_assert_true(decoder->add(dvd() + "trailing data", GST_SECOND));
  g_assert_true(draw(1500) == red);
  auto colour = dvd();
  colour.insert(11, std::string("\7\0\6\17\377\377\377", 7));
  colour[1] = 43;
  colour[9] = colour[40] = 37;
  g_assert_true(decoder->add(colour, GST_SECOND));
  g_assert_true(draw(1500) == red);
  g_assert_true(draw(2024).empty());
  colour[13] = 32;  // Would skip past the next command list.
  g_assert_true(decoder->add(colour, GST_SECOND));
  g_assert_true(draw(1500).empty());
  auto open = dvd().substr(0, 30);
  open[1] = 30;
  open[9] = 6;
  g_assert_true(decoder->add(open, GST_SECOND));
  g_assert_true(draw(1101).empty());
  g_assert_true(draw(9000) == red);
  g_assert_true(decoder->add(dvd(), 10 * GST_SECOND));
  g_assert_true(draw(10001).empty());
  g_assert_true(draw(10500) == red);
  g_assert_true(draw(11024).empty());
  // The film lost twenty rows at either edge. Keep its double-width pixels.
  decoder = Bitmaps::open(Format::vobsub, header, 320, 140);
  layout = {1, 640, 140};
  g_assert_true(decoder->add(dvd(), GST_SECOND));
  const auto short_film = draw(1500);
  g_assert_true(pixel(short_film, 180, 70) == pixel(red, 180, 90));
  g_assert_true(pixel(short_film, 195, 71) == pixel(red, 195, 91));
  g_assert_true(pixel(short_film, 195, 72) == blank);
}

std::promise<void> entered, release;
std::promise<void> drawing, resume;
std::vector<uint64_t> looked_up;

bool lookup(uint64_t session, uint32_t film, uint64_t track, uint64_t place,
            uint64_t through, void* state, LaliaSubtitleTrack mark,
            LaliaSubtitleLine line) {
  g_assert_cmpuint(session, ==, 32);
  g_assert_cmpuint(film, ==, 17);
  if (!track) {
    mark(state, 3, 90, false, true, false, false);  // Wrong UID.
    mark(state, 3, 91, true, false, true, true);
  } else {
    g_assert_cmpuint(track, ==, 3);
    looked_up.push_back(place);
    if (place == 2 * GST_SECOND) {
      drawing.set_value();
      resume.get_future().wait();
    }
    if (place == 9 * GST_SECOND) {
      entered.set_value();
      release.get_future().wait();
    }
    const uint8_t bytes[] = "Already here";
    line(state, 0, 10 * GST_SECOND, bytes, sizeof(bytes) - 1);
    if (place == 7500 * GST_MSECOND) {
      g_assert_cmpuint(through, ==, 10 * GST_SECOND);
      const uint8_t later[] = "From the index";
      line(state, 9 * GST_SECOND, 2 * GST_SECOND, later, sizeof(later) - 1);
    }
  }
  return true;
}

struct Screen final : PlayerScreen {
  int64_t id() override { return 1; }
  bool show(GstSample*) override { g_assert_not_reached(); }
  int64_t subtitle_id() override { return 2; }
  int width = 0;
  std::string pixels;
  std::function<void()> late;
  bool subtitle(GstSample* sample, std::function<void()> failed) override {
    width = 0;
    pixels.clear();
    if (sample) {
      GstVideoInfo info;
      g_assert_true(gst_video_info_from_caps(&info, gst_sample_get_caps(sample)));
      width = info.width;
      pixels.resize(info.size);
      g_assert_cmpuint(gst_buffer_extract(gst_sample_get_buffer(sample), 0,
                                          pixels.data(), pixels.size()),
                       ==, pixels.size());
      late = std::move(failed);
    }
    return true;
  }
};

struct System final : PlayerSystem {
  int failures = 0;
  int64_t serial = 0;
  std::unique_ptr<PlayerScreen> screen() override { g_assert_not_reached(); }
  std::unique_ptr<FilmStream> take(int64_t, int64_t) override {
    g_assert_not_reached();
  }
  void hold(bool) override { g_assert_not_reached(); }
  bool tell(PlayerMap event) override {
    g_assert_true(std::get<std::string>(event.at("event")) == "subtitle_failed");
    serial = std::get<int64_t>(event.at("serial"));
    ++failures;
    return true;
  }
};

bool pictures(uint64_t, uint32_t, uint64_t track, uint64_t place,
              uint64_t through, void* state, LaliaSubtitleTrack mark,
              LaliaSubtitleLine line) {
  if (!track) {
    mark(state, 3, 91, false, false, false, false);
    return true;
  }
  g_assert_cmpuint(track, ==, 3);
  g_assert_cmpuint(through, >=, place);
  auto send = [&](int second, const std::string& bytes) {
    line(state, second * GST_SECOND, 0,
         reinterpret_cast<const uint8_t*>(bytes.data()), bytes.size());
  };
  const auto first = pgs(0x80, 235);
  if (place == 31 * GST_SECOND) {
    g_assert_cmpuint(through, ==, 34 * GST_SECOND);
    send(31, first);
    // The clear at 32 s is not yet available to the index.
    line(state, 32 * GST_SECOND, 0, nullptr, 0);
    return true;
  }
  if (place == 26 * GST_SECOND) {
    g_assert_cmpuint(through, ==, 29 * GST_SECOND);
    send(28, first.substr(0, 30));
    send(28, first.substr(30));
    send(29, pgs(0, 16));
    return true;
  }
  if (place == 4 * GST_SECOND) return true;  // Indexed but unavailable.
  if (place != 3 * GST_SECOND) return false;  // No cues; use the pad.
  send(1, first.substr(0, 30));
  send(1, first.substr(30));
  send(2, pgs(0, 16));
  return true;
}

void separate_layer(const char* folder) {
  g_autoptr(GstBus) bus = gst_bus_new();
  System system;
  Screen screen;
  Layer layer;
  g_assert_false(layer.available({}));
  bool empty = false;
  layer.start(bus, {}, 12000, [&](const char* error, PlayerMap reply) {
    g_assert_null(error);
    g_assert_cmpint(std::get<int64_t>(reply.at("subtitles")), ==, 0);
    empty = true;
  });
  g_assert_true(empty);
  auto fonts = std::make_shared<Fonts>();
  g_autofree char* path = g_canonicalize_filename(folder, nullptr);
  fonts->fallback = std::string(path) + "/DejaVuSans.ttf";
  Source source{32, 17, nullptr, std::move(fonts)};
  source.width = 320;
  source.height = 180;
  source.dvd = [](uint64_t session, uint32_t opening, uint32_t revision,
                  uint8_t stream, uint64_t place, void* state, LaliaDvdPicture show) {
    g_assert_cmpuint(session, ==, 32);
    g_assert_cmpuint(opening, ==, 9);
    g_assert_cmpuint(revision, ==, 4);
    const uint8_t header[] =
        "size: 320x180\npalette: 000000,ff0000,111111,111111,111111,111111,"
        "111111,111111,111111,111111,111111,111111,111111,111111,111111,111111\n";
    const auto packet = dvd();
    const bool before = place < GST_SECOND;
    const bool gap = stream != 1 && place >= 1800 * GST_MSECOND;
    show(state, before ? 0 : gap ? 1800 * GST_MSECOND : GST_SECOND,
         before ? GST_SECOND : gap || stream == 1 ? UINT64_MAX : 1800 * GST_MSECOND,
         header, sizeof(header) - 1, reinterpret_cast<const uint8_t*>(packet.data()),
         before || gap || stream > 1 ? 0 : packet.size());
    return true;
  };
  g_assert_true(layer.available(source));
  source.file = [](uint64_t session, uint32_t opening, uint32_t revision,
                   void* state, LaliaSubtitleScript script, LaliaSubtitleLine line) {
    g_assert_cmpuint(session, ==, 32);
    g_assert_cmpuint(opening, ==, 9);
    if (revision == 3) return false;
    if (!script(state, revision, nullptr, 0)) return false;
    const uint8_t first[] = "One";
    const uint8_t second[] = "Two";
    line(state, GST_SECOND, GST_SECOND, first, sizeof(first) - 1);
    line(state, GST_SECOND, 2 * GST_SECOND, second, sizeof(second) - 1);
    return true;
  };
  auto deliver = [&] {
    g_autoptr(GstMessage) message = gst_bus_timed_pop(bus, GST_CLOCK_TIME_NONE);
    g_assert_true(gst_message_has_name(message, "lalia-subtitles"));
    layer.deliver(screen, system, 1);
  };
  layer.picture(GST_SECOND, false, screen);
  layer.start(bus, std::move(source), 12000, [](const char* error, PlayerMap reply) {
    g_assert_null(error);
    g_assert_cmpint(std::get<int64_t>(reply.at("subtitles")), ==, 0);
    const auto& names = std::get<std::string>(reply.at("subtitle_languages"));
    g_assert_true(names.find("en\teng\teng\tEnglish\n") != std::string::npos);
    g_assert_cmpint(std::get<int64_t>(reply.at("subtitle_texture")), ==, 2);
  });
  deliver();
  g_assert_false(layer.choose({0, 640, 360, 100, 1, 0, 9, 0}, screen));
  g_assert_true(layer.choose({0, 640, 360, 100, 1, 0, 9, 1}, screen));
  deliver();
  const auto both = screen.pixels;
  g_assert_false(both.empty());
  layer.picture(2 * GST_SECOND, false, screen);
  deliver();
  g_assert_false(screen.pixels.empty());
  g_assert_true(screen.pixels != both);
  layer.picture(3 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  layer.picture(GST_SECOND, true, screen);
  deliver();
  g_assert_true(screen.pixels == both);
  // A timing choice redraws even when there is no new picture.
  auto timing = [&](int serial, int offset) {
    g_assert_true(layer.choose({0, 640, 360, 100, serial, 0, 9, 1, offset}, screen));
    g_assert_true(screen.pixels.empty());
  };
  timing(2, 500);
  deliver();
  g_assert_true(screen.pixels.empty());
  layer.picture(1500 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == both);
  timing(3, -500);
  deliver();
  g_assert_false(screen.pixels.empty());
  g_assert_true(screen.pixels != both);
  layer.picture(2500 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  timing(4, 3000);
  layer.picture(4000 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == both);
  layer.picture(2999 * GST_MSECOND, false, screen);
  g_assert_true(screen.pixels.empty());
  layer.picture(GST_SECOND, true, screen);
  g_assert_true(layer.choose({0, 320, 180, 100, 5, 0, 9, 1}, screen));
  deliver();
  g_assert_cmpint(screen.width, ==, 320);
  g_assert_true(layer.choose({0, 640, 360, 100, 6, 0, 9, 2}, screen));
  g_assert_true(screen.pixels.empty());
  deliver();
  g_assert_cmpint(screen.width, ==, 640);
  g_assert_true(layer.choose({0, 640, 360, 100, 7, 0, 9, 3}, screen));
  deliver();
  g_assert_cmpint(system.failures, ==, 1);
  g_assert_cmpint(system.serial, ==, 7);
  g_assert_true(screen.pixels.empty());
  auto stream = [&](int serial, int offset, int id) {
    g_assert_true(layer.choose({0, 640, 180, 100, serial, 0, 9, 4, offset, id}, screen));
    g_assert_true(screen.pixels.empty());
    deliver();
  };
  stream(8, 500, 0);
  g_assert_true(screen.pixels.empty());
  layer.picture(1700 * GST_MSECOND, false, screen);
  deliver();
  const auto red = screen.pixels;
  g_assert_false(red.empty());
  stream(9, 500, 7);
  g_assert_true(screen.pixels.empty());
  stream(10, 500, 0);
  g_assert_true(screen.pixels == red);
  layer.picture(2300 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  stream(11, 1000, 0);
  g_assert_true(screen.pixels == red);
  layer.picture(2 * GST_SECOND, true, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  layer.picture(2102 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == red);
  stream(12, 1000, 1);
  g_assert_true(screen.pixels == red);
  // Stream 1 has no following picture. Its stop command alone clears it.
  layer.picture(3024 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  layer.picture(3023 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == red);
  g_assert_cmpint(system.failures, ==, 1);
  layer.close();
}

void picture_layer() {
  g_autoptr(GstBus) bus = gst_bus_new();
  System system;
  Screen screen;
  Layer layer;
  auto pad = [&](const char* name, const char* id, const char* type) {
    auto* src = gst_pad_new(name, GST_PAD_SRC);
    g_assert_true(gst_pad_set_active(src, TRUE));
    gst_pad_push_event(src, gst_event_new_stream_start(id));
    g_autoptr(GstCaps) caps = gst_caps_new_empty_simple(type);
    gst_pad_push_event(src, gst_event_new_caps(caps));
    layer.found(src, caps);
    GstSegment segment;
    gst_segment_init(&segment, GST_FORMAT_TIME);
    gst_pad_push_event(src, gst_event_new_segment(&segment));
    return src;
  };
  g_autoptr(GstPad) p = pad("subtitle_0", "made/003:091", "subpicture/x-pgs");
  g_autoptr(GstPad) v = pad("subtitle_1", "made/004:092", "subpicture/x-dvd");
  auto push = [](GstPad* pad, int second, const std::string& bytes) {
    auto* buffer = gst_buffer_new_allocate(nullptr, bytes.size(), nullptr);
    gst_buffer_fill(buffer, 0, bytes.data(), bytes.size());
    GST_BUFFER_PTS(buffer) = second * GST_SECOND;
    g_assert_cmpint(gst_pad_push(pad, buffer), ==, GST_FLOW_OK);
  };
  auto deliver = [&] {
    g_autoptr(GstMessage) message = gst_bus_timed_pop(bus, GST_CLOCK_TIME_NONE);
    g_assert_true(gst_message_has_name(message, "lalia-subtitles"));
    layer.deliver(screen, system, 1);
    g_assert_cmpint(system.failures, ==, 0);
  };
  auto jump = [&](int second) {
    layer.picture(second * GST_SECOND, true, screen);
    g_assert_cmpint(screen.width, ==, 0);
    deliver();
  };
  push(p, 1, pgs(0x80, 235));
  push(p, 5, pgs(0, 235));
  push(p, 6, pgs(0x40, 235));
  push(p, 7, pgs(0, 0, 0));
  push(p, 8, pgs(0x80, 235));
  for (int i = 9; i <= 24; ++i) push(p, i, pgs(0, i == 24 ? 16 : 235));
  push(p, 25, pgs(0x40, 235));
  push(v, 6, dvd());
  layer.start(bus, {32, 17, pictures, {}, 320, 180}, 40000,
              [](const char* error, PlayerMap reply) {
    g_assert_null(error);
    g_assert_true(std::get<bool>(reply.at("subtitle_1_playable")));
    g_assert_true(std::get<bool>(reply.at("subtitle_2_playable")));
    g_assert_true(std::get<std::string>(reply.at("subtitle_1_format")) == "PGS");
    g_assert_true(std::get<std::string>(reply.at("subtitle_2_format")) == "VobSub");
  });
  deliver();
  layer.picture(GST_SECOND, false, screen);
  g_assert_true(layer.choose({1, 320, 180, 100, 1}, screen));
  deliver();
  g_assert_cmpint(screen.width, ==, 320);
  const auto white = screen.pixels;
  jump(3);
  const auto black = screen.pixels;
  g_assert_true(screen.pixels.substr(4 * (170 * 320 + 150), 4) ==
                std::string("\0\0\0\xff", 4));
  jump(4);
  g_assert_true(screen.pixels.empty());
  layer.picture(6 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == white);
  layer.picture(7 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  jump(23);  // Sixteen packets including the acquisition.
  g_assert_true(screen.pixels == white);
  layer.picture(24 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == black);
  jump(24);  // Seventeen: a jump here cannot use the playing decoder.
  g_assert_true(screen.pixels.empty());
  layer.picture(25 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == white);
  jump(1);
  g_assert_true(screen.pixels == white);
  g_assert_true(layer.choose({0, 320, 180, 100, 2}, screen));
  g_assert_true(screen.pixels.empty());
  layer.picture(6500 * GST_MSECOND, true, screen);
  g_assert_true(layer.choose({2, 320, 180, 100, 3}, screen));
  deliver();
  g_assert_cmpint(screen.width, ==, 320);
  layer.picture(7024 * GST_MSECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  auto shift = [&](int number, int serial, int offset) {
    g_assert_true(layer.choose({number, 320, 180, 100, serial, 0, 0, 0, offset}, screen));
    g_assert_true(screen.pixels.empty());
    deliver();
  };
  shift(2, 4, 100);
  g_assert_cmpint(screen.width, ==, 320);
  // The index only gives black at 3 s, and an empty answer at 4 s.
  shift(1, 5, 1000);
  jump(4);
  g_assert_true(screen.pixels == black);
  shift(1, 6, 0);
  g_assert_true(screen.pixels.empty());
  jump(1);
  g_assert_true(screen.pixels == white);
  shift(1, 7, -2000);
  g_assert_true(screen.pixels == black);
  // An early DVD subtitle can become available while the film stands.
  shift(2, 8, -8500);
  g_assert_true(screen.pixels.empty());
  push(v, 9, dvd());
  deliver();
  g_assert_cmpint(screen.width, ==, 320);
  // Nothing at 26 s: don't revive the cached acquisition at 25 s
  // just because the lookup supplied a later one.
  g_assert_true(layer.choose({0, 320, 180, 100, 9}, screen));
  layer.picture(29 * GST_SECOND, true, screen);
  shift(1, 10, 3000);
  g_assert_true(screen.pixels.empty());
  layer.picture(31 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == white);
  layer.picture(32 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels == black);
  // The demuxer resumes with a palette update after a missing clear.
  // It cannot use the acquisition on the far side of that gap.
  jump(34);
  g_assert_true(screen.pixels == white);
  push(p, 34, pgs(0, 16));
  layer.picture(37 * GST_SECOND, false, screen);
  deliver();
  g_assert_true(screen.pixels.empty());
  // Once the pad supplies that clear, replay through the update is safe.
  // Switch off during insertion so only the next choice posts a result.
  g_assert_true(layer.choose({0, 320, 180, 100, 11}, screen));
  push(p, 32, pgs(0, 0, 0));
  shift(1, 12, 3000);
  g_assert_true(screen.pixels == black);
  layer.close();
  gst_pad_set_active(p, FALSE);
  gst_pad_set_active(v, FALSE);
}
}  // namespace

int main(int argc, char** argv) {
  gst_init(nullptr, nullptr);
  g_assert_cmpint(argc, ==, 2);
  Choice timing;
  timing.offset_ms = 60000;
  g_assert_cmpuint(timing.at(60 * GST_SECOND - 1), ==, GST_CLOCK_TIME_NONE);
  g_assert_cmpuint(timing.at(60 * GST_SECOND), ==, 0);
  timing.offset_ms = -60000;
  g_assert_cmpuint(timing.at(0), ==, 60 * GST_SECOND);
  g_assert_cmpuint(timing.at(GST_CLOCK_TIME_NONE), ==, GST_CLOCK_TIME_NONE);
  g_assert_cmpuint(timing.at(GST_CLOCK_TIME_NONE - 1), ==, GST_CLOCK_TIME_NONE);
  bitmaps();
  picture_layer();
  separate_layer(argv[1]);
  g_autoptr(GstPad) pad = gst_pad_new("subtitle_0", GST_PAD_SRC);
  g_assert_true(gst_pad_set_active(pad, TRUE));
  gst_pad_push_event(pad, gst_event_new_stream_start("made/003:091"));
  g_autoptr(GstCaps) caps = gst_caps_new_empty_simple("application/x-subtitle-unknown");
  gst_pad_push_event(pad, gst_event_new_caps(caps));
  g_autoptr(GstBus) bus = gst_bus_new();
  System system;
  Screen screen;
  std::promise<void> freed;
  {
    Layer layer;
    layer.found(pad, caps);
    auto deliver = [&] {
      g_autoptr(GstMessage) message = gst_bus_timed_pop(bus, GST_CLOCK_TIME_NONE);
      g_assert_true(gst_message_has_name(message, "lalia-subtitles"));
      layer.deliver(screen, system, 1);
    };
    g_autofree char* folder = g_canonicalize_filename(argv[1], nullptr);
    auto fonts = std::shared_ptr<Fonts>(new Fonts, [&](Fonts* fonts) {
      delete fonts;
      freed.set_value();
    });
    fonts->fallback = std::string(folder) + "/DejaVuSans.ttf";
    layer.picture(GST_SECOND, false, screen);
    bool ready = false;
    layer.start(bus, {32, 17, lookup, std::move(fonts)}, 14000,
                [&](const char* error, PlayerMap reply) {
      g_assert_null(error);
      g_assert_cmpint(std::get<int64_t>(reply.at("subtitle_texture")), ==, 2);
      g_assert_true(std::get<bool>(reply.at("subtitle_1_forced")));
      g_assert_true(std::get<bool>(reply.at("subtitle_1_commentary")));
      g_assert_false(std::get<bool>(reply.at("subtitle_1_hearing")));
      g_assert_true(std::get<std::string>(reply.at("subtitle_1_format")) == "WebVTT");
      ready = true;
    });
    deliver();
    g_assert_true(ready);
    g_assert_true(layer.choose({1, 640, 360, 100, 1}, screen));
    deliver();
    g_assert_cmpint(screen.width, ==, 640);
    g_assert_true(layer.choose({0, 640, 360, 100, 2}, screen));
    g_assert_cmpint(screen.width, ==, 0);
    screen.late();
    layer.picture(2 * GST_SECOND, true, screen);
    g_assert_true(layer.choose({1, 320, 180, 100, 3}, screen));
    drawing.get_future().wait();
    // Timing supersedes the lookup still running. Resizing at the same
    // offset must reuse the result for 1.5 s.
    g_assert_true(layer.choose({1, 320, 180, 100, 4, 0, 0, 0, 500}, screen));
    resume.set_value();
    deliver();
    g_assert_cmpint(screen.width, ==, 320);
    g_assert_true(layer.choose({1, 640, 360, 100, 5, 0, 0, 0, 500}, screen));
    deliver();
    g_assert_cmpint(screen.width, ==, 640);
    // The indexed cue begins at zero. Keep it hidden until then.
    g_assert_true(layer.choose({1, 640, 360, 100, 6, 0, 0, 0, 2500}, screen));
    screen.late();
    g_assert_true(screen.pixels.empty());
    layer.picture(2500 * GST_MSECOND, false, screen);
    deliver();
    g_assert_cmpint(screen.width, ==, 640);
    const auto first = screen.pixels;
    layer.picture(10 * GST_SECOND, true, screen);
    deliver();
    g_assert_true(screen.pixels == first);
    // At 12.5 s only the second line stands, without another lookup.
    layer.picture(12500 * GST_MSECOND, false, screen);
    deliver();
    g_assert_cmpint(screen.width, ==, 640);
    g_assert_true(screen.pixels != first);
    screen.late();
    deliver();
    g_assert_cmpint(system.failures, ==, 1);
    g_assert_cmpint(system.serial, ==, 6);
    g_assert_cmpint(screen.width, ==, 0);
    layer.picture(9 * GST_SECOND, true, screen);
    g_assert_true(layer.choose({1, 320, 180, 100, 7}, screen));
    entered.get_future().wait();
    layer.picture(11 * GST_SECOND, true, screen);
    layer.close();
  }
  release.set_value();
  freed.get_future().wait();
  const std::vector<uint64_t> expected{GST_SECOND, 2 * GST_SECOND,
                                       1500 * GST_MSECOND, 0,
                                       7500 * GST_MSECOND, 9 * GST_SECOND};
  g_assert_true(looked_up == expected);
  g_assert_false(gst_bus_have_pending(bus));
  gst_pad_set_active(pad, FALSE);
  g_print("Subtitle layer passed\n");
}
