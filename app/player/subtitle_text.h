#pragma once

#include <gst/gst.h>

#include <memory>
#include <string>
#include <vector>

namespace subtitles {
enum class Format { unknown, srt, webvtt, mp4, ass, ssa, pgs, vobsub };

inline bool bitmap(Format format) {
  return format == Format::pgs || format == Format::vobsub;
}

struct Fonts {
  std::string fallback;  // Absolute path to the public asset.
  std::string family;
  std::vector<std::string> faces;  // Only from unpackFonts.
  void reading(std::vector<std::string> files);
};

// Owned by the subtitle thread. A null sample on a change means clear.
class Text {
 public:
  static std::unique_ptr<Text> open(Format format, const std::string& header,
                                    const Fonts& fonts);
  static std::unique_ptr<Text> script(std::string bytes, const Fonts& fonts);
  virtual ~Text() = default;
  virtual bool add(const std::string& bytes, int64_t start_ms,
                   int64_t length_ms) = 0;
  virtual bool draw(int width, int height, int percent, int64_t place_ms,
                    bool& changed, GstSample*& sample, int lift = 0,
                    bool refresh = false) = 0;
};
}  // namespace subtitles
