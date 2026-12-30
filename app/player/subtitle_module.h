#pragma once

#include "subtitles.h"

namespace subtitles {
// Built with the player in the same invocation and with the same C++ runtime.
// Only the renderer links the fonts and codecs. An absent renderer leaves
// the player, its control loop and the film texture usable.
struct Module {
  std::unique_ptr<Overlay> (*create)();
  void (*reading)(Fonts&, std::vector<std::string>);
};

// Called once, before any stream can be opened. The module remains loaded
// for the process lifetime: a subtitle worker can outlive its player.
void load(const char* plugin_folder);
const Module& module();
}  // namespace subtitles
