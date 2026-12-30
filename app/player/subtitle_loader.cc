#include "subtitle_module.h"

#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#endif

namespace subtitles {
namespace {
const Module* loaded = nullptr;
using Entry = const Module* (*)();
}  // namespace

void load(const char* folder) {
  if (!folder || !g_path_is_absolute(folder)) return;
#ifdef _WIN32
  g_autofree char* path = g_build_filename(folder, "lalia_subtitles.dll", nullptr);
  g_autofree auto* wide = g_utf8_to_utf16(path, -1, nullptr, nullptr, nullptr);
  if (!wide) return;
  auto handle = LoadLibraryExW(reinterpret_cast<const wchar_t*>(wide), nullptr,
                               LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                                   LOAD_LIBRARY_SEARCH_SYSTEM32);
  if (!handle) return;
  auto entry = reinterpret_cast<Entry>(GetProcAddress(handle, "lalia_subtitles"));
#else
  g_autofree char* parent = g_path_get_dirname(folder);
  g_autofree char* path = g_build_filename(parent, "liblalia_subtitles.dylib", nullptr);
  auto handle = dlopen(path, RTLD_NOW | RTLD_LOCAL | RTLD_FIRST);
  if (!handle) return;
  auto entry = reinterpret_cast<Entry>(dlsym(handle, "lalia_subtitles"));
#endif
  if (entry) loaded = entry();
}

const Module& module() {
  static const Module absent{[] { return std::make_unique<Overlay>(); },
                             [](Fonts&, std::vector<std::string>) {}};
  return loaded ? *loaded : absent;
}
}  // namespace subtitles
