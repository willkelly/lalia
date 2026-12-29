#include "subtitle_text.h"

#include <ass/ass.h>
#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_SFNT_NAMES_H
#include FT_TRUETYPE_TABLES_H
#include <gst/video/video.h>
extern "C" {
#include <libavcodec/avcodec.h>
}

#include <algorithm>
#include <cstring>

namespace subtitles {
namespace {
constexpr size_t packet_limit = 64 * 1024;
constexpr size_t header_limit = 1024 * 1024;

// The Flutter family is an alias. libass matches an in-memory face by
// the names in the file. Use the legacy family (ID 1), which groups the
// regular face with its own bold, even within a larger typographic family.
std::string family_name(FT_Face face) {
  std::string other;
  for (FT_UInt i = 0; i < FT_Get_Sfnt_Name_Count(face); ++i) {
    FT_SfntName name;
    if (FT_Get_Sfnt_Name(face, i, &name) || name.name_id != 1 ||
        !name.string_len || name.string_len > 512 ||
        !(name.platform_id == 0 || (name.platform_id == 3 &&
          (name.encoding_id == 1 || name.encoding_id == 10)))) continue;
    gsize size;
    g_autofree char* value = g_convert(reinterpret_cast<char*>(name.string),
        name.string_len, "UTF-8", "UTF-16BE", nullptr, &size, nullptr);
    if (!value || !size || strlen(value) != size || strpbrk(value, ",\r\n"))
      continue;
    if (name.platform_id == 3 && name.language_id == 0x409) return value;
    if (other.empty()) other = value;
  }
  return other;
}

// The masks come in painting order, with inverse alpha in the low byte.
// Flutter wants premultiplied colour. The last row has no stride padding.
bool paint(const ASS_Image* image, guint8* out, int width, int height, int lift) {
  // Group the covered lines, including their outlines and nearby lines.
  // Bucket by bottom edge so joining them costs one sweep up the picture,
  // regardless of the number or painting order of the masks.
  std::vector<int> tops(lift ? height + 1 : 0, height);
  for (auto* part = image; part; part = part->next) {
    if (!part->w || !part->h) continue;
    if (part->w < 0 || part->h < 0 || part->stride < part->w ||
        part->dst_x < 0 || part->dst_x > width - part->w ||
        part->dst_y < 0 || part->dst_y > height - part->h || !part->bitmap)
      return false;
    if (lift) {
      auto& top = tops[part->dst_y + part->h];
      top = std::min(top, part->dst_y);
    }
  }
  int block = height;
  if (lift) {
    const int controls = height - lift;
    int bottom = height;
    for (; bottom > 0; --bottom) {
      if (tops[bottom] == height) continue;
      if (bottom <= controls &&
          (block == height || bottom + height / 40 < block)) break;
      block = std::min(block, tops[bottom]);
    }
    lift = std::min(lift, block - bottom);
  }
  for (; image; image = image->next) {
    if (!image->w || !image->h) continue;
    const auto colour = image->color;
    const unsigned rgba[] = {colour >> 24, (colour >> 16) & 255,
                             (colour >> 8) & 255, 255};
    const unsigned opacity = 255 - (colour & 255);
    const int top = image->dst_y - (image->dst_y >= block ? lift : 0);
    for (int y = 0; y < image->h; ++y) {
      const auto* mask = image->bitmap + size_t(y) * image->stride;
      auto* pixel = out + 4 * ((top + y) * width + image->dst_x);
      for (int x = 0; x < image->w; ++x, pixel += 4) {
        const unsigned alpha = (mask[x] * opacity + 127) / 255;
        for (int c = 0; c < 4; ++c)
          pixel[c] = (rgba[c] * alpha + pixel[c] * (255 - alpha) + 127) / 255;
      }
    }
  }
  return true;
}

std::string plain(const std::string& family) {
  return "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n"
         "ScaledBorderAndShadow: yes\n[V4+ Styles]\n"
         "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, "
         "OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, "
         "ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, "
         "Alignment, MarginL, MarginR, MarginV, Encoding\n"
         "Style: Default," + family +
         ",22,&H00FFFFFF,&H00FFFFFF,&H00121212,&H80000000,"
         "0,0,0,0,100,100,0,0,1,1.4,0,2,64,64,14,1\n"
         "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, "
         "MarginR, MarginV, Effect, Text\n";
}

class Renderer final : public Text {
 public:
  ~Renderer() override {
    avcodec_free_context(&decoder);
    if (track) ass_free_track(track);
    if (renderer) ass_renderer_done(renderer);
    if (library) ass_library_done(library);
  }

  bool init(Format format, const std::string& header, const Fonts& fonts) {
    if (header.size() > header_limit || !g_path_is_absolute(fonts.fallback.c_str()) ||
        !g_file_test(fonts.fallback.c_str(), G_FILE_TEST_IS_REGULAR))
      return false;
    library = ass_library_init();
    if (!library) return false;
    ass_set_message_cb(library, [](int, const char*, va_list, void*) {}, nullptr);
    ass_set_extract_fonts(library, 0);
    for (const auto& face : fonts.faces)
      ass_add_font(library, "reading", face.data(), face.size());
    renderer = ass_renderer_init(library);
    track = ass_new_track(library);
    if (!renderer || !track) return false;
    ass_set_cache_limits(renderer, 0, 64);
    std::string family = fonts.faces.empty() ? "DejaVu Sans" : fonts.family;
#if defined(_WIN32)
    constexpr auto provider = ASS_FONTPROVIDER_DIRECTWRITE;
#elif defined(__APPLE__)
    constexpr auto provider = ASS_FONTPROVIDER_CORETEXT;
#else
    constexpr auto provider = ASS_FONTPROVIDER_FONTCONFIG;
#endif
    ass_set_fonts(renderer, fonts.fallback.c_str(), family.c_str(), provider,
                  nullptr, 0);
    const char* name = nullptr;
    switch (format) {
      case Format::srt: name = "subrip"; break;
      case Format::webvtt: name = "webvtt"; break;
      case Format::mp4: name = "mov_text"; mp4 = true; break;
      case Format::ass:
      case Format::ssa: break;  // Already Matroska dialogue chunks.
      case Format::unknown: return false;
    }
    if (name) {
      const auto* codec = avcodec_find_decoder_by_name(name);
      if (!codec || !(decoder = avcodec_alloc_context3(codec))) return false;
      // Keep diagnostics from this decoder out of the shared player log.
      decoder->log_level_offset = 128;
      if (avcodec_open2(decoder, codec, nullptr) < 0) return false;
    }
    const auto styles = name || header.empty() ? plain(family) : header;
    ass_process_codec_private(track, styles.data(), styles.size());
    // Preserve authored ASS and SSA wrapping. For the other formats,
    // words need not be separated by spaces.
    if (name && ass_track_set_feature(track, ASS_FEATURE_WRAP_UNICODE, 1))
      return false;
    // The packet store already checks duplicates, including after a jump.
    ass_set_check_readorder(track, 0);
    return true;
  }

  bool add(const std::string& bytes, int64_t start, int64_t length) override {
    if (bytes.empty() || bytes.size() > packet_limit || start < 0 ||
        length <= 0 || length > INT64_MAX - start)
      return false;
    if (!decoder) {
      ass_process_chunk(track, bytes.data(), bytes.size(), start, length);
      return true;
    }
    // qtdemux hands us UTF-8 after removing the two-byte length.
    if (mp4 && bytes.size() > UINT16_MAX) return false;
    AVPacket* packet = av_packet_alloc();
    if (!packet) return false;
    if (av_new_packet(packet, bytes.size() + (mp4 ? 2 : 0)) < 0) {
      av_packet_free(&packet);
      return false;
    }
    if (mp4) {
      packet->data[0] = bytes.size() >> 8;
      packet->data[1] = bytes.size() & 255;
    }
    memcpy(packet->data + (mp4 ? 2 : 0), bytes.data(), bytes.size());
    AVSubtitle sub{};
    int got = 0;
    const int result = avcodec_decode_subtitle2(decoder, &sub, &got, packet);
    av_packet_free(&packet);
    if (result >= 0 && got) {
      for (unsigned i = 0; i < sub.num_rects; ++i) {
        const auto* text = sub.rects[i]->ass;
        if (text) ass_process_chunk(track, text, strlen(text), start, length);
      }
    }
    avsubtitle_free(&sub);
    return result >= 0;
  }

  bool draw(int width, int height, int percent, int64_t place,
            bool& changed, GstSample*& sample, int lift, bool refresh) override {
    sample = nullptr;
    if (width < 1 || height < 1 || width > 4096 || height > 4096 ||
        percent < 75 || percent > 200 || lift < 0 || lift > height)
      return false;
    ass_set_frame_size(renderer, width, height);
    ass_set_font_scale(renderer, percent / 100.);
    int change = 0;
    auto* image = ass_render_frame(renderer, track, place, &change);
    changed = change != 0 || refresh || lift != previous_lift;
    previous_lift = lift;
    if (!changed || !image) return true;
    const size_t size = size_t(width) * height * 4;
    auto* pixels = static_cast<guint8*>(g_try_malloc0(size));
    if (!pixels) return false;
    g_autoptr(GstBuffer) buffer = gst_buffer_new_wrapped(pixels, size);
    if (!paint(image, pixels, width, height, lift)) return false;
    GST_BUFFER_PTS(buffer) = place * GST_MSECOND;
    GstVideoInfo info;
    if (!gst_video_info_set_format(&info, GST_VIDEO_FORMAT_RGBA, width, height))
      return false;
    g_autoptr(GstCaps) caps = gst_video_info_to_caps(&info);
    sample = gst_sample_new(buffer, caps, nullptr, nullptr);
    return sample != nullptr;
  }

 private:
  ASS_Library* library = nullptr;
  ASS_Renderer* renderer = nullptr;
  ASS_Track* track = nullptr;
  AVCodecContext* decoder = nullptr;
  bool mp4 = false;
  int previous_lift = 0;
};
}  // namespace

void Fonts::reading(std::vector<std::string> files) {
  family.clear();
  faces.clear();
  FT_Library library;
  if (FT_Init_FreeType(&library)) return;
  int nearest = 1000;
  for (const auto& file : files) {
    FT_Face face;
    if (FT_New_Memory_Face(library, reinterpret_cast<const FT_Byte*>(file.data()),
                           file.size(), 0, &face)) continue;
    auto* metrics = static_cast<TT_OS2*>(FT_Get_Sfnt_Table(face, ft_sfnt_os2));
    if (metrics && !(face->style_flags & FT_STYLE_FLAG_ITALIC)) {
      const int distance = std::abs(int(metrics->usWeightClass) - 400);
      if (distance < nearest) {
        auto name = family_name(face);
        if (!name.empty()) {
          nearest = distance;
          family = std::move(name);
        }
      }
    }
    FT_Done_Face(face);
  }
  FT_Done_FreeType(library);
  if (!family.empty()) faces = std::move(files);
}

std::unique_ptr<Text> Text::open(Format format, const std::string& header,
                                 const Fonts& fonts) {
  auto result = std::make_unique<Renderer>();
  if (!result->init(format, header, fonts)) return nullptr;
  return result;
}
}  // namespace subtitles
