#pragma once

#include "video_frame.h"

namespace video {
// One per registered slot. Only Flutter's raster callback touches GL. The
// slots live until the engine tears down its private render context.
struct Draw {
  unsigned output = 0;
  int width = 0, height = 0;
  bool used_planes = false;
#ifdef LALIA_PLAYER_CHECK
  bool inject_upload_error = false;
#endif
  void new_source() { refused = false; }
  bool available() const { return output && !lost; }
  bool upload(const Frame* frame);  // null clears to transparent

 private:
  const char* convert(const GstVideoFrame& pixels, const Conversion& colour);
  unsigned program = 0;
  unsigned inputs[3]{};
  GstVideoFormat input_format = GST_VIDEO_FORMAT_UNKNOWN;
  int input_width = 0, input_height = 0;
  unsigned framebuffer = 0;
  unsigned vao = 0;
  bool refused = false;
  bool lost = false;
};
}  // namespace video
