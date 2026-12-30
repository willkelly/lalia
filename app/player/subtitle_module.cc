#include "subtitle_module.h"

#include <utility>

#ifdef _WIN32
#define LALIA_RENDERER __declspec(dllexport)
#else
#define LALIA_RENDERER __attribute__((visibility("default")))
#endif

extern "C" LALIA_RENDERER const subtitles::Module* lalia_subtitles() {
  static const subtitles::Module module{
      []() -> std::unique_ptr<subtitles::Overlay> {
        return std::make_unique<subtitles::Layer>();
      },
      [](subtitles::Fonts& fonts, std::vector<std::string> files) {
        fonts.reading(std::move(files));
      }};
  return &module;
}
