// In-memory pixels only. Public assets and an installed system family.
#include "subtitle_text.h"
#include "subtitle_packets.h"
#include "subtitle_pictures.h"

#include <gst/video/video.h>
#if defined(_WIN32)
#include <windows.h>
#elif defined(__APPLE__)
#include <CoreText/CoreText.h>
#else
#include <fontconfig/fontconfig.h>
#endif

#include <algorithm>

using namespace subtitles;
namespace {
std::string read_face(const char* folder, const char* file) {
  g_autofree char* path = g_build_filename(folder, file, nullptr);
  g_autofree char* data = nullptr;
  gsize size;
  g_assert_true(g_file_get_contents(path, &data, &size, nullptr));
  return {data, size};
}

struct Ink {
  int white = 0, edge = 0, red = 0, partial = 0;
  int left = 4096, right = 0, top = 4096, bottom = 0;
  std::string pixels;
};

Ink draw(Text& text, int width = 640, int size = 100, int lift = 0) {
  bool changed = false;
  g_autoptr(GstSample) sample = nullptr;
  g_assert_true(text.draw(width, width * 9 / 16, size, 1000, changed, sample, lift));
  g_assert_true(changed);
  g_assert_nonnull(sample);
  GstVideoInfo info;
  g_assert_true(gst_video_info_from_caps(&info, gst_sample_get_caps(sample)));
  g_assert_cmpint(info.width, ==, width);
  g_assert_cmpint(info.height, ==, width * 9 / 16);
  auto* buffer = gst_sample_get_buffer(sample);
  Ink ink;
  ink.pixels.resize(info.size);
  g_assert_cmpuint(gst_buffer_extract(buffer, 0, ink.pixels.data(), info.size),
                   ==, info.size);
  for (size_t i = 0; i < info.size; i += 4) {
    const auto* p = reinterpret_cast<const guint8*>(ink.pixels.data() + i);
    g_assert_cmpuint(std::max({p[0], p[1], p[2]}), <=, p[3]);
    if (p[3] > 0 && p[3] < 255) ++ink.partial;
    if (p[3] < 200) continue;
    const int x = (i / 4) % width, y = (i / 4) / width;
    ink.left = std::min(ink.left, x);
    ink.right = std::max(ink.right, x);
    ink.top = std::min(ink.top, y);
    ink.bottom = std::max(ink.bottom, y);
    if (p[0] > 180 && p[1] > 180 && p[2] > 180) ++ink.white;
    if (p[0] < 45 && p[1] < 45 && p[2] < 45) ++ink.edge;
    if (p[0] > 180 && p[1] < 45 && p[2] < 45) ++ink.red;
  }
  return ink;
}

void plain(Format format, const Fonts& fonts) {
  auto text = Text::open(format, {}, fonts);
  g_assert_nonnull(text.get());
  g_assert_true(text->add("Line one\nLine two", 1000, 2000));
  bool changed;
  g_autoptr(GstSample) sample = nullptr;
  g_assert_true(text->draw(640, 360, 100, 999, changed, sample));
  g_assert_null(sample);
  const auto ink = draw(*text);
  g_assert_cmpint(ink.white, >, 30);
  g_assert_cmpint(ink.edge, >, 30);
  g_assert_cmpint(ink.partial, >, 30);
  g_assert_true(text->draw(640, 360, 100, 2999, changed, sample));
  g_assert_false(changed);
  g_assert_null(sample);
  const auto lifted = draw(*text, 640, 100, 65);
  g_assert_cmpint(lifted.bottom, ==, ink.bottom - 65);
  g_assert_cmpint(draw(*text, 640, 100, 360).white, ==, ink.white);
  g_assert_true(draw(*text).pixels == ink.pixels);
  g_assert_cmpint(draw(*text, 1280).white, >, 2 * ink.white);
#if defined(__APPLE__) || defined(_WIN32)
  // The desktop packs use portable C libass. Measure just the render and
  // blend, before the check copies or inspects any pixels.
  const auto start = g_get_monotonic_time();
  g_assert_true(text->draw(3840, 2160, 100, 1000, changed, sample));
  const auto elapsed = g_get_monotonic_time() - start;
  g_assert_true(changed);
  g_assert_nonnull(sample);
  static gint64 slowest = 0;
  slowest = std::max(slowest, elapsed);
  g_print("Subtitle 3840x2160: %" G_GINT64_FORMAT " us, slowest %" G_GINT64_FORMAT
          " us\n", elapsed, slowest);
  g_clear_pointer(&sample, gst_sample_unref);
#endif
  g_assert_cmpint(draw(*text, 640, 200).white, >, 2 * ink.white);
  g_assert_true(text->draw(640, 360, 200, 3000, changed, sample));
  g_assert_true(changed);
  g_assert_null(sample);
  g_assert_true(draw(*text).pixels == ink.pixels);

  auto long_line = Text::open(format, {}, fonts);
  g_assert_nonnull(long_line.get());
  std::string words;
  for (int i = 0; i < 58; ++i) words += "go ";
  g_assert_true(long_line->add(words, 0, 3000));
  for (int size : {100, 200}) {
    const auto line = draw(*long_line, 640, size);
    // Allow two pixels for the outline on either side.
    const int margin = (size == 100 ? 64 : 32) - 2;
    g_assert_cmpint(line.white, >, ink.white);
    g_assert_cmpint(line.left, >=, margin);
    g_assert_cmpint(line.right, <, 640 - margin);
  }
}

void pictures() {
  // Only the type and state are needed by the packet store.
  auto start = [](unsigned char state) {
    std::string bytes(14, '\0');
    bytes[0] = 0x16;
    bytes[2] = 11;
    bytes[10] = state;
    return bytes;
  };
  PicturePackets saved;
  PicturePackets::Cursor cursor;
  auto at = [&](uint64_t time) { return saved.take(1, time, true, cursor); };
  for (int pass = 0; pass < 2; ++pass) {
    PictureOrder order;
    saved.add(1, 1, order.next(1), start(0x80));
    saved.add(1, 1, order.next(1), "second");
    saved.add(1, 1, order.next(1), "second");
    saved.add(1, 2, order.next(2), "third");
  }
  g_assert_true(at(0).packets.empty());
  auto first = at(1);
  g_assert_true(first.reset && first.packets.size() == 3);
  g_assert_true(*first.packets[1].data == "second");
  g_assert_true(*first.packets[2].data == "second");
  auto same = at(1);
  g_assert_true(!same.reset && same.packets.empty());
  auto more = at(2);
  g_assert_true(!more.reset && more.packets.size() == 1);
  g_assert_true(*more.packets[0].data == "third");
  for (int i = 3; i <= 15; ++i) saved.add(1, i, 0, "update");
  cursor = {};
  g_assert_cmpuint(at(14).packets.size(), ==, 16);
  g_assert_cmpuint(at(15).packets.size(), ==, 1);  // Playing through.
  cursor = {};
  g_assert_true(at(15).packets.empty());  // Jumping there.
  saved.add(1, 16, 0, start(0x40));
  saved.add(1, 17, 0, "palette");
  g_assert_cmpuint(at(17).packets.size(), ==, 2);
  saved.add(1, 18, 0, std::string(PicturePackets::maximum + 1, 'x'));
  auto broken = at(18);
  g_assert_true(broken.reset && broken.packets.empty());
  saved.add(1, 19, 0, "update");
  g_assert_true(at(19).packets.empty());
  saved.add(1, 20, 0, start(0x80));
  g_assert_cmpuint(at(20).packets.size(), ==, 1);
  for (int i = 21; i <= 40; ++i) saved.add(1, i, 0, "update");
  auto many = at(40);
  g_assert_true(!many.reset && many.more && many.packets.size() == 16);
  auto rest = at(40);
  g_assert_true(!rest.reset && !rest.more && rest.packets.size() == 4);
  saved.add(1, 40, 1, "late part");
  auto late = at(40);
  g_assert_true(!late.reset && late.packets.size() == 1);
  cursor = {};
  g_assert_true(at(40).packets.empty());
  saved.add(2, 3, 0, "old");
  saved.add(2, 6, 0, "new");
  saved.add(2, 9, 0, "later");
  cursor = {};
  auto dvd = saved.take(2, 8, false, cursor);
  g_assert_true(dvd.reset && dvd.packets.size() == 1);
  g_assert_cmpuint(dvd.packets[0].start, ==, 6);
  g_assert_true(*dvd.packets[0].data == "new");
  // A missing DVD packet must end even a picture with no stop. The
  // demuxer may have brought it before the lookup, or may fill it later.
  for (bool early : {false, true}) {
    PicturePackets disc;
    disc.add(1, 1, 0, "first", true);
    if (early) disc.add(1, 2, 0, "second");
    disc.add(1, 2, 0, {}, true);
    cursor = {};
    g_assert_cmpuint(disc.take(1, 1, false, cursor).packets.size(), ==, 1);
    if (!early) {
      g_assert_true(disc.take(1, 2, false, cursor).packets.empty());
      disc.add(1, 2, 0, "second");
    }
    auto next = disc.take(1, 2, false, cursor);
    g_assert_cmpuint(next.packets.size(), ==, 1);
    g_assert_true(*next.packets[0].data == "second");
  }
  // The indexed start wins, then the pad fills the gap and finishes
  // that same display set, all at one timestamp.
  PicturePackets split;
  split.add(1, 1, 0, start(0x80), true);
  split.add(1, 1, 1, {}, true);
  split.add(1, 1, 0, "ignored");
  split.add(1, 1, 1, "middle");
  split.add(1, 1, 2, "end");
  cursor = {};
  auto filled = split.take(1, 1, true, cursor);
  g_assert_cmpuint(filled.packets.size(), ==, 3);
  g_assert_true(*filled.packets[0].data == start(0x80));
  g_assert_true(*filled.packets[1].data == "middle");
  g_assert_true(*filled.packets[2].data == "end");
  // An indexed acquisition may have earlier neighbours at the same
  // time. The demuxer's numbering must not splice the two sets.
  for (bool early : {false, true}) {
    PicturePackets both;
    auto demux = [&] {
      both.add(1, 1, 0, start(0x80));
      both.add(1, 1, 1, "old");
      both.add(1, 1, 2, start(0x40));
      both.add(1, 1, 3, "current");
    };
    if (early) demux();
    both.add(1, 1, 0, start(0x40), true);
    both.add(1, 1, 1, "current", true);
    if (!early) demux();
    cursor = {};
    auto group = both.take(1, 1, true, cursor);
    g_assert_true(group.reset && group.packets.size() == 2);
    g_assert_true(*group.packets.front().data == start(0x40));
    g_assert_true(*group.packets.back().data == "current");
    cursor = {};
    cursor.earliest = 10;
    g_assert_true(both.take(1, 9, true, cursor).packets.empty());
    both.add(1, 11, 0, "after the gap");
    g_assert_true(both.take(1, 11, true, cursor).packets.empty());
    both.add(1, 12, 0, start(0x40));
    g_assert_cmpuint(both.take(1, 12, true, cursor).packets.size(), ==, 1);
  }

  PicturePackets full;
  full.protect(1);
  const auto maximum = PicturePackets::maximum;
  for (int track = 1; track <= 4; ++track)
    for (int i = 1; i <= 4; ++i)
      full.add(track, i, 0, std::string(maximum, 'x'));
  auto kept = [&](int track, uint64_t time) {
    PicturePackets::Cursor fresh;
    auto batch = full.take(track, time, false, fresh);
    return !batch.packets.empty() && batch.packets[0].start == time;
  };
  for (int i = 1; i <= 4; ++i) g_assert_true(kept(i, 1));
  full.add(5, 1, 0, "one more");
  g_assert_true(kept(1, 1) && kept(5, 1));
  g_assert_cmpint(kept(2, 1) + kept(3, 1) + kept(4, 1), ==, 2);
  full.add(1, 0, 0, "looked up");
  g_assert_false(kept(1, 1));
  g_assert_true(kept(1, 0) && kept(1, 2) && kept(1, 4));
  // A decoder can keep its small snapshot through eviction.
  cursor = {};
  auto drawing = full.take(1, 2, false, cursor);
  full.add(1, 5, 0, std::string(maximum, 'z'));
  g_assert_cmpuint(drawing.packets.size(), ==, 1);
  g_assert_cmpuint(drawing.packets[0].data->size(), ==, maximum);
  g_assert_false(kept(1, 2));

  // An earlier jump can leave the acquisition in memory after its
  // clear or palette update goes. Never play across that gap.
  PicturePackets gap;
  gap.add(1, 2, 0, std::string(maximum, 'c'));
  gap.add(1, 1, 0, start(0x80), true);
  gap.add(1, 3, 0, "palette");
  for (int i = 4; i <= 6; ++i) gap.add(1, i, 0, std::string(maximum, 'x'));
  cursor = {};
  g_assert_cmpuint(gap.take(1, 1, true, cursor).packets.size(), ==, 1);
  auto missing = gap.take(1, 2, true, cursor);
  g_assert_true(missing.reset && missing.packets.empty());
  cursor = {};
  g_assert_true(gap.take(1, 3, true, cursor).packets.empty());
  cursor = {};
  g_assert_true(gap.take(1, 2, false, cursor).packets.empty());
  gap.add(1, 2, 0, "recovered");
  cursor = {};
  g_assert_cmpuint(gap.take(1, 3, true, cursor).packets.size(), ==, 3);
}

void packets(const Fonts& fonts) {
  Markup markup;
  g_assert_true(markup.original("&amp;lt;&lt;&gt;&quot;&apos;") == "&lt;<>\"'");
  g_assert_true(markup.original("&amp;<i>b</i>") == "&amp;<i>b</i>");
  g_assert_true(markup.original("&amp;") == "&amp;");
  Packets saved;
  auto show = [&] {
    auto* text = saved.select(1, Format::srt, {}, fonts, 5000);
    g_assert_nonnull(text);
    return draw(*text).pixels;
  };
  const Packet first{1, 0, GST_CLOCK_TIME_NONE, "First"};
  g_assert_true(saved.add(first));
  auto one = show();
  g_assert_true(saved.add(first));
  g_assert_true(saved.add({2, GST_SECOND, GST_SECOND, "Another track"}));
  saved.reset();
  g_assert_true(show() == one);
  g_assert_true(saved.add({1, GST_SECOND, GST_SECOND, "Next"}));
  auto next = show();
  g_assert_true(next != one);
  auto reference = Text::open(Format::srt, {}, fonts);
  g_assert_true(reference->add("Next", 1000, 1000));
  g_assert_true(draw(*reference).pixels == next);
  g_assert_true(saved.add({1, GST_SECOND, GST_SECOND, "Sign"}));
  g_assert_true(show() != next);
  Packets ended;
  g_assert_true(ended.add(first));
  g_assert_true(draw(*ended.select(1, Format::srt, {}, fonts, 5000)).pixels == one);
  g_assert_true(ended.add({1, 0, GST_SECOND, "First"}));
  auto* after = ended.select(1, Format::srt, {}, fonts, 5000);
  bool changed;
  g_autoptr(GstSample) blank = nullptr;
  g_assert_true(after->draw(640, 360, 100, 1000, changed, blank));
  g_assert_null(blank);
  Packets full;
  full.protect(1);
  g_assert_true(full.header(Packets::maximum));
  g_assert_true(full.add({2, 0, 1, "Other"}));
  for (size_t i = 0; i + 1 < Packets::limit / Packets::maximum; ++i)
    g_assert_true(full.add({1, i, 1, std::string(Packets::maximum, 'a')}));
  g_assert_true(full.add({1, 0, 1, std::string(Packets::maximum, 'a')}));
  g_assert_true(full.add({2, 0, 1, "x"}));
  g_assert_false(full.add({1, 0, 1, "x"}));
  g_assert_false(full.header(1));
}

void ssa(const Fonts& fonts) {
  const std::string header =
      "[Script Info]\nScriptType: v4.00\nPlayResX: 640\nPlayResY: 360\n"
      "[V4 Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, Alignment\n"
      "Style: Sign,DejaVu Sans,40,255,5\n[Events]\n"
      "Format: Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
  auto text = Text::open(Format::ssa, header, fonts);
  g_assert_nonnull(text.get());
  g_assert_true(text->add("1,0,Sign,,0,0,0,,Red sign", 0, 3000));
  auto file = Text::script(header +
      "Dialogue: Marked=0,0:00:00.00,0:00:03.00,Sign,,0,0,0,,Red sign\n", fonts);
  g_assert_nonnull(file.get());
  const auto ink = draw(*text);
  g_assert_cmpint(ink.red, >, 50);
  g_assert_true(draw(*file).pixels == ink.pixels);
}

// The fallback file is a last resort. It does not install its family for
// lookup by name. Check that prerequisite before comparing the renderings.
const char* installed_family() {
#if defined(_WIN32)
  const char* family = "Arial";
  HDC dc = CreateCompatibleDC(nullptr);
  g_assert_nonnull(dc);
  bool found = false;
  EnumFontFamiliesA(dc, family,
                    [](const LOGFONTA*, const TEXTMETRICA*, DWORD, LPARAM data) {
                      *reinterpret_cast<bool*>(data) = true;
                      return 0;
                    }, reinterpret_cast<LPARAM>(&found));
  DeleteDC(dc);
#elif defined(__APPLE__)
  const char* family = "Helvetica";
  auto names = CTFontManagerCopyAvailableFontFamilyNames();
  g_assert_nonnull(names);
  const bool found = CFArrayContainsValue(
      names, CFRangeMake(0, CFArrayGetCount(names)), CFSTR("Helvetica"));
  CFRelease(names);
#else
  const char* family = "DejaVu Sans";
  auto* pattern = FcPatternBuild(nullptr, FC_FAMILY, FcTypeString, family, nullptr);
  auto* fields = FcObjectSetBuild(FC_FAMILY, nullptr);
  auto* matches = FcFontList(nullptr, pattern, fields);
  const bool found = matches && matches->nfont > 0;
  if (matches) FcFontSetDestroy(matches);
  FcObjectSetDestroy(fields);
  FcPatternDestroy(pattern);
#endif
  if (!found) g_error("Subtitle check requires installed font family: %s", family);
  return family;
}

Ink styled(const Fonts& fonts, const std::string& face) {
  const std::string header =
      "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n"
      "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, "
      "Alignment, ScaleX, ScaleY, MarginL\nStyle: Sign," + face +
      ",40,&H000000FF,7,100,100,12\n[Events]\n"
      "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, "
      "Effect, Text\n";
  auto text = Text::open(Format::ass, header, fonts);
  g_assert_nonnull(text.get());
  g_assert_true(text->add("1,0,Sign,,0,0,0,,Wide iii", 0, 3000));
  auto ink = draw(*text);
  auto file = Text::script(header +
      "Dialogue: 0,0:00:00.00,0:00:03.00,Sign,,0,0,0,,Wide iii\n", fonts);
  g_assert_nonnull(file.get());
  g_assert_true(draw(*file).pixels == ink.pixels);
  g_assert_null(Text::script(header, fonts).get());
  g_assert_cmpint(ink.left, <, 24);
  g_assert_cmpint(ink.red, >, 50);
  g_assert_cmpint(ink.white, ==, 0);
  g_assert_true(draw(*text, 640, 100, 65).pixels == ink.pixels);
  g_assert_true(text->add("2,0,Sign,,0,0,0,,{\\an2}Dialogue", 0, 3000));
  const auto both = draw(*text);
  const auto raised = draw(*text, 640, 100, 65);
  g_assert_cmpint(raised.top, ==, ink.top);
  g_assert_cmpint(raised.bottom, ==, both.bottom - 65);
  const auto close = draw(*text, 640, 100, 290);
  g_assert_cmpint(close.top, ==, ink.top);
  g_assert_cmpint(close.bottom, >, ink.bottom);
  g_assert_cmpint(close.red, ==, both.red);
  return ink;
}

void four_lines(const Fonts& fonts) {
  auto text = Text::open(Format::srt, {}, fonts);
  g_assert_true(text->add("High up\nMiddle g\nMiddle g\nLow g", 0, 3000));
  const auto before = draw(*text, 640, 200);
  g_assert_cmpint(before.top, <, 180);
  const auto after = draw(*text, 640, 200, 65);
  // Every mask, including outline and antialiasing, moved together.
  constexpr int bytes = 65 * 640 * 4;
  g_assert_true(after.pixels == before.pixels.substr(bytes) + std::string(bytes, 0));
}

// Give the public face its own family name in memory, distinct from
// both Flutter's alias and every installed copy of Roboto.
std::string renamed(std::string font) {
  const std::string original("\0R\0o\0b\0o\0t\0o", 12);
  const std::string changed("\0A\0v\0e\0n\0u\0e", 12);
  for (auto at = font.find(original); at != std::string::npos;
       at = font.find(original, at + original.size()))
    font.replace(at, original.size(), changed);
  return font;
}

Ink reading_line(const Fonts& fonts) {
  auto text = Text::open(Format::srt, {}, fonts);
  g_assert_nonnull(text.get());
  g_assert_true(text->add("Wide iii", 0, 3000));
  return draw(*text);
}
}  // namespace

int main(int argc, char** argv) {
  gst_init(nullptr, nullptr);
  g_assert_cmpint(argc, ==, 2);
  g_autofree char* folder = g_canonicalize_filename(argv[1], nullptr);
  Fonts fonts{std::string(folder) + "/DejaVuSans.ttf", "", {}};
  Fonts reading_fonts = fonts;
  reading_fonts.reading({read_face(folder, "DejaVuSansMono-Bold.ttf"),
                         renamed(read_face(folder, "Roboto-Regular.ttf")),
                         renamed(read_face(folder, "Roboto-Bold.ttf"))});
  g_assert_cmpstr(reading_fonts.family.c_str(), ==, "Avenue");
  for (int i = 1; i <= 2; ++i) {
    const auto start = g_get_monotonic_time();
    auto opened = Text::open(Format::srt, {}, reading_fonts);
    g_print("Text::open %d: %" G_GINT64_FORMAT " us\n", i,
            g_get_monotonic_time() - start);
    g_assert_nonnull(opened.get());
  }
  const auto fallback = reading_line(fonts);
  ssa(fonts);
  four_lines(fonts);
  g_assert_true(reading_line(reading_fonts).pixels != fallback.pixels);
  reading_fonts.reading({"no name"});
  g_assert_true(reading_fonts.faces.empty());
  g_assert_true(reading_line(reading_fonts).pixels == fallback.pixels);
  for (auto format : {Format::srt, Format::mp4, Format::webvtt})
    plain(format, fonts);
  packets(fonts);
  pictures();
  auto long_line = Text::open(Format::srt, {}, fonts);
  std::string words;
  // Even narrow fallback glyphs must need more than one line.
  for (int i = 0; i < 24; ++i) words += "長い字幕の折り返し";
#ifdef __linux__
  auto* pattern = FcPatternCreate();
  auto* fields = FcObjectSetBuild(FC_CHARSET, nullptr);
  auto* system = FcFontList(nullptr, pattern, fields);
  for (const auto* p = "長い字幕の折り返し"; *p; p = g_utf8_next_char(p)) {
    const auto c = g_utf8_get_char(p);
    bool found = false;
    for (int i = 0; system && i < system->nfont && !found; ++i) {
      FcCharSet* chars;
      found = FcPatternGetCharSet(system->fonts[i], FC_CHARSET, 0, &chars) ==
                  FcResultMatch && FcCharSetHasChar(chars, c);
    }
    if (!found) g_print("No system glyph for U+%04X\n", c);
  }
  if (system) FcFontSetDestroy(system);
  FcObjectSetDestroy(fields);
  FcPatternDestroy(pattern);
#endif
  g_assert_true(long_line->add(words, 0, 2000));
  auto line = draw(*long_line);
  g_print("Unspaced Japanese at 640x360: x=%d..%d y=%d..%d\n",
          line.left, line.right, line.top, line.bottom);
  g_assert_cmpint(line.left, >=, 62);
  g_assert_cmpint(line.right, <, 578);
  g_assert_cmpint(line.bottom - line.top, >, 30);
  g_assert_cmpint(line.white, >, 50);
  const auto family = installed_family();
  const auto named = styled(fonts, family);
  fonts.family = "Roboto";
  fonts.faces = {read_face(folder, "Roboto-Regular.ttf"),
                 read_face(folder, "Roboto-Bold.ttf")};
  plain(Format::srt, fonts);
  g_assert_true(styled(fonts, family).pixels == named.pixels);
  const auto reading = styled(fonts, "Roboto");
  g_assert_true(reading.pixels != named.pixels);
  g_assert_true(styled(fonts, "").pixels == reading.pixels);
  g_assert_true(styled(fonts, "A face that is absent").pixels == reading.pixels);
  auto text = Text::open(Format::srt, {}, fonts);
  g_assert_false(text->add(std::string(65537, 'a'), 0, 100));
  g_assert_false(Text::open(Format::ass, std::string(1048577, 'a'), fonts));
  g_assert_false(Text::open(Format::unknown, {}, fonts));
  fonts.fallback.clear();
  g_assert_false(Text::open(Format::srt, {}, fonts));
  g_print("Subtitle text passed\n");
}
