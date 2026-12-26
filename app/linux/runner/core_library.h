#pragma once

#include <dlfcn.h>

#include <array>
#include <cstdint>
#include <cstdlib>

#include "line.h"

// The core is a library of its own, which Dart has loaded before. What it gives
// to the runner it gives by a number that Dart knows, once and to the first who
// asks. So Dart never has the thing itself.
using TakeSound = bool (*)(uint64_t, uint64_t, LaliaLine*);

inline TakeSound sound_function(const char* name) {
  // Keep the library loaded for the lifetime of every line's callbacks.
  static auto* core = [] {
    constexpr int flags = RTLD_NOW | RTLD_NOLOAD;
    if (const auto* path = std::getenv("LALIA_API_LIB"))
      if (auto* loaded = dlopen(path, flags)) return loaded;
    return dlopen("liblalia_api.so", flags);
  }();
  return core ? reinterpret_cast<TakeSound>(dlsym(core, name)) : nullptr;
}

// Controls and packets of the sound worker of a join. False: it is over, or
// has one.
inline bool take_voice(uint64_t session, uint64_t join,
                       std::array<LaliaLine, 2>& lines) {
  static const auto take = sound_function("lalia_take_voice");
  return take && take(session, join, lines.data());
}

// The line for the sound of the app that is shared by this choice.
inline bool take_app_sound(uint64_t session, uint64_t number, LaliaLine& line) {
  static const auto take = sound_function("lalia_take_app_sound");
  return take && take(session, number, &line);
}
