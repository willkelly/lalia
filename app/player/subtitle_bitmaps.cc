#include "subtitle_bitmaps.h"

#include <math.h>

#include <array>
#include <cstring>

extern "C" {
#include <libavcodec/avcodec.h>
}

#include "subtitle_disc.h"
#include "subtitle_pictures.h"
#include "subtitle_surface.h"

namespace subtitles {
namespace {
struct Image {
  const AVSubtitleRect* rect;
  int left, top, width, height;

  uint32_t colour(int x, int y) const {
    x -= rect->x;
    y -= rect->y;
    if (x < 0 || y < 0 || x >= width || y >= height) return 0;
    auto index = rect->data[0][(top + y) * rect->linesize[0] + left + x];
    if (index >= rect->nb_colors) return 0;
    uint32_t value;
    memcpy(&value, rect->data[1] + index * 4, 4);
    return value;
  }
};

struct Row {
  int left = 4096, right = 0;
};
struct Block {
  int left, top, width, height;  // Ink on the original disc canvas.
  int x, y, w, h;               // After scaling into the film rectangle.
};

// A single bitmap can contain both a sign and dialogue. Group the rows
// with ink, so the transparent space between them never moves the sign.
std::vector<Block> blocks(const std::vector<Image>& images, disc::Size canvas,
                          disc::Size film, bool pgs, const Choice& layout) {
  std::vector<Row> rows(canvas.height);
  for (const auto& image : images) {
    const auto* rect = image.rect;
    for (int y = rect->y; y < rect->y + image.height; ++y) {
      auto& row = rows[y];
      for (int x = rect->x; x < rect->x + image.width; ++x) {
        if (!(image.colour(x, y) >> 24)) continue;
        row.left = std::min(row.left, x);
        row.right = std::max(row.right, x + 1);
      }
    }
  }
  double across = double(layout.width) / canvas.width;
  double down = double(layout.height) / canvas.height;
  // A rip can lose its black bars but keep the full disc canvas. Centre
  // it over the film. PGS has square pixels; a cropped DVD keeps the
  // pixel shape of the film. Matching canvases follow the film exactly.
  if (pgs && (canvas.width != film.width || canvas.height != film.height))
    across = down = std::max(across, down);
  else if (!pgs && canvas.width == film.width && film.height > 0 &&
           canvas.height > film.height)
    down = double(layout.height) / film.height;
  const double dx = (layout.width - canvas.width * across) / 2;
  const double dy = (layout.height - canvas.height * down) / 2;
  std::vector<Block> result;
  int total = 0;
  for (int y = 0; y < canvas.height; ++y) {
    if (!rows[y].right) continue;
    int left = rows[y].left, right = rows[y].right, bottom = y + 1;
    for (int i = bottom; i < canvas.height && i - bottom <= canvas.height / 40; ++i) {
      if (!rows[i].right) continue;
      left = std::min(left, rows[i].left);
      right = std::max(right, rows[i].right);
      bottom = i + 1;
    }
    const double scale = std::min({layout.size / 100.,
        layout.width / ((right - left) * across),
        layout.height / ((bottom - y) * down)});
    const int w = std::clamp(int(round((right - left) * scale * across)),
                             1, layout.width);
    const int h = std::clamp(int(round((bottom - y) * scale * down)),
                             1, layout.height);
    result.push_back({left, y, right - left, bottom - y, 0, 0, w, h});
    total += h;
    y = bottom - 1;
  }
  // Only shrink if even closing all the gaps would not suffice. Round
  // cumulative heights, leaving at least one row for every other block.
  if (total > layout.height) {
    if (result.size() > size_t(layout.height)) return {};
    const double fit = double(layout.height) / total;
    int used = 0, sum = 0, remaining = int(result.size());
    for (auto& b : result) {
      sum += b.h;
      --remaining;
      b.h = std::clamp(int(round(sum * fit)) - used, 1,
                       layout.height - used - remaining);
      b.w = std::max(1, int(round(b.w * fit)));
      used += b.h;
    }
    total = used;
  }
  // Anchor at the bottom middle. Move dialogue out of the cut-off bar,
  // reserving room above it for earlier lines and signs.
  int bottom = layout.height;
  for (auto it = result.rbegin(); it != result.rend(); ++it) {
    auto& b = *it;
    total -= b.h;
    const double centre = dx + (b.left + b.width * .5) * across;
    b.x = std::clamp(int(round(centre - b.w * .5)), 0, layout.width - b.w);
    b.y = std::clamp(int(round(dy + (b.top + b.height) * down)) - b.h,
                     total, bottom - b.h);
    bottom = b.y;
  }
  return result;
}

// Measure in units of 1/(2 * to) source pixels so all edges and centres
// are exact. Average the source interval covered by each output pixel.
// When enlarging, use a one-pixel interval at the same centre instead:
// its overlap with the two neighbours gives linear interpolation.
struct Axis {
  int from, to;
  int span() const { return 2 * std::max(from, to); }

  template <class Add>
  void sample(int index, Add add) const {
    const int unit = 2 * to;
    const int start = std::clamp((2 * index + 1) * from - span() / 2,
                                 0, from * unit - span());
    const int end = start + span();
    for (int pos = start; pos < end;) {
      const int source = pos / unit;
      const int next = std::min(end, (source + 1) * unit);
      add(source, next - pos);
      pos = next;
    }
  }
};

// Composite before filtering. Transparent pixels contribute neither
// colour nor opacity to a partly covered edge.
using Pixel = std::array<unsigned, 4>;
Pixel ink(const std::vector<Image>& images, int x, int y) {
  Pixel pixel{};
  for (auto& image : images) {
    const auto value = image.colour(x, y);
    const unsigned alpha = value >> 24;
    if (!alpha) continue;
    const unsigned rgba[] = {(value >> 16) & 255, (value >> 8) & 255,
                             value & 255, 255};
    for (int c = 0; c < 4; ++c)
      pixel[c] = (rgba[c] * alpha + pixel[c] * (255 - alpha) + 127) / 255;
  }
  return pixel;
}

void paint(const std::vector<Image>& images, const std::vector<Block>& parts,
           const Choice& layout, guint8* out) {
  Lift lift(layout.height, layout.lift);
  for (auto& b : parts) lift.include(b.y, b.h);
  lift.finish();
  for (auto& b : parts) {
    const Axis across{b.width, b.w}, down{b.height, b.h};
    const int top = lift.top(b.y);
    const uint64_t area = across.span() * down.span();
    // A row fits in 32 bits per channel; the full sum can reach 255*8192².
    std::vector<Pixel> row(b.w);
    std::vector<uint64_t> sum(4 * b.w);
    int last = -1;
    for (int y = 0; y < b.h; ++y) {
      std::fill(sum.begin(), sum.end(), 0);
      down.sample(y, [&](int sy, uint64_t height) {
        if (sy != last) {
          last = sy;
          for (int x = 0; x < b.w; ++x) {
            row[x] = {};
            across.sample(x, [&](int sx, unsigned width) {
              auto colour = ink(images, b.left + sx, b.top + sy);
              for (int c = 0; c < 4; ++c) row[x][c] += colour[c] * width;
            });
          }
        }
        for (int x = 0; x < b.w; ++x)
          for (int c = 0; c < 4; ++c) sum[4 * x + c] += row[x][c] * height;
      });
      auto* dest = out + 4 * ((top + y) * layout.width + b.x);
      for (size_t i = 0; i < sum.size(); ++i) dest[i] = (sum[i] + area / 2) / area;
    }
  }
}

class Decoder final : public Bitmaps {
 public:
  Decoder(bool pgs, disc::Size film) : pgs(pgs), film(film) {}
  ~Decoder() override {
    avsubtitle_free(&sub);
    avcodec_free_context(&context);
  }

  bool init(const std::string& header) {
    codec = avcodec_find_decoder_by_name(pgs ? "pgssub" : "dvdsub");
    return codec && (pgs || dvd.read(header, film));
  }

  bool add(const std::string& bytes, uint64_t start) override {
    avsubtitle_free(&sub);
    sub = {};
    dirty = true;
    std::string spu;
    if (bytes.size() > PicturePackets::maximum ||
        !(pgs ? epoch.valid(bytes, film) : dvd.prepare(bytes, spu))) return damaged();
    const auto& data = pgs ? bytes : spu;
    // Only normal PGS updates may inherit state. FFmpeg's PGS flush
    // forgets palette IDs but retains colours in the underlying slots.
    if (!pgs || epoch.acquisition) avcodec_free_context(&context);
    if (!context) {
      context = avcodec_alloc_context3(codec);
      if (!context) return false;
      context->log_level_offset = 128;
      context->err_recognition = AV_EF_EXPLODE;
      AVDictionary* options = nullptr;
      if (!dvd.palette.empty() &&
          av_dict_set(&options, "palette", dvd.palette.c_str(), 0) < 0) {
        av_dict_free(&options);
        return false;
      }
      int rc = avcodec_open2(context, codec, &options);
      av_dict_free(&options);
      if (rc < 0) return false;
    }
    auto* packet = av_packet_alloc();
    if (!packet || av_new_packet(packet, int(data.size())) < 0) {
      av_packet_free(&packet);
      return false;
    }
    memcpy(packet->data, data.data(), data.size());
    int got = 0;
    const int rc = avcodec_decode_subtitle2(context, &sub, &got, packet);
    av_packet_free(&packet);
    if (rc < 0 || (pgs && (bool(got) == epoch.pending ||
        (got && sub.num_rects != unsigned(epoch.count))))) return damaged();
    if (!pgs && (!got || sub.num_rects != 1 ||
        (dvd.stop && sub.end_display_time <= sub.start_display_time))) return damaged();
    when = start;
    return true;
  }

  bool draw(const Choice& layout, uint64_t time, bool refresh, bool& changed,
            GstSample*& sample) override {
    sample = nullptr;
    if (layout.width < 1 || layout.height < 1 || layout.width > 4096 ||
        layout.height > 4096 || layout.size < 75 || layout.size > 200 ||
        layout.lift < 0 || layout.lift > layout.height) return false;
    bool show = sub.num_rects && time >= when;
    if (show && !pgs) {
      const auto elapsed = (time - when) / GST_MSECOND;
      show = elapsed >= sub.start_display_time &&
             (!dvd.stop || elapsed < sub.end_display_time);
    }
    changed = dirty || show != visible || refresh;
    visible = show;
    dirty = false;
    if (!show || !changed) return true;
    const auto canvas = pgs ? epoch.canvas : dvd.canvas;
    std::vector<Image> images;
    for (unsigned i = 0; i < sub.num_rects; ++i) {
      const auto* r = sub.rects[i];
      if (!r || r->type != SUBTITLE_BITMAP || !r->data[0] || !r->data[1] ||
          r->nb_colors < 1 || r->nb_colors > 256 || r->x < 0 || r->y < 0 ||
          r->x >= canvas.width || r->y >= canvas.height ||
          !canvas.fits(r->w, r->h) || r->linesize[0] < r->w ||
          r->linesize[0] > 4096) return damaged();
      Image image{r, 0, 0, r->w, r->h};
      if (pgs) {
        const auto& ref = epoch.refs[i];
        image = {r, ref.left, ref.top, ref.width, ref.height};
      }
      if (image.left + image.width > r->w || image.top + image.height > r->h ||
          !canvas.fits(r->x + image.width, r->y + image.height)) return damaged();
      images.push_back(image);
    }
    auto parts = blocks(images, canvas, film, pgs, layout);
    if (parts.empty()) return true;
    return surface(layout.width, layout.height, time, sample, [&](guint8* out) {
      paint(images, parts, layout, out);
      return true;
    });
  }

 private:
  bool damaged() {
    avsubtitle_free(&sub);
    sub = {};
    avcodec_free_context(&context);
    epoch = {};
    return true;  // Clear only this picture. Playback continues.
  }

  const bool pgs;
  const disc::Size film;
  disc::Pgs epoch;
  disc::Dvd dvd;
  const AVCodec* codec = nullptr;
  AVCodecContext* context = nullptr;
  AVSubtitle sub{};
  uint64_t when = 0;
  bool dirty = false, visible = false;
};
}  // namespace

std::unique_ptr<Bitmaps> Bitmaps::open(Format format, const std::string& header,
                                       int film_width, int film_height) {
  auto result = std::make_unique<Decoder>(format == Format::pgs,
                                          disc::Size{film_width, film_height});
  if (!result->init(header)) return nullptr;
  return result;
}
}  // namespace subtitles
