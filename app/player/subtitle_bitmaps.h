#pragma once

#include "subtitles.h"

namespace subtitles {
// Owned by the subtitle thread. An invalid display set clears the layer
// until the decoder has a complete picture again.
class Bitmaps {
 public:
  static std::unique_ptr<Bitmaps> open(Format format, const std::string& header,
                                      int film_width, int film_height);
  virtual ~Bitmaps() = default;
  virtual bool add(const std::string& packet, uint64_t start) = 0;
  virtual bool draw(const Choice& layout, uint64_t time, bool refresh,
                    bool& changed, GstSample*& sample) = 0;
};
}  // namespace subtitles
