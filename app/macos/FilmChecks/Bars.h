#pragma once

#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <initializer_list>

// Eight 64-pixel bars. Stay at least 16 pixels inside each edge. Keep
// individual samples so a bad row or channel cannot hide in an average.
inline void print_bars(const uint8_t* data, size_t stride, bool bgra) {
  std::printf("rgb=");
  for (int bar = 0; bar < 8; ++bar) {
    for (int y : {64, 128, 192}) {
      for (int x : {16, 32, 47}) {
        const auto* p = data + y * stride + (64 * bar + x) * 4;
        std::printf("%02x%02x%02x", p[bgra ? 2 : 0], p[1], p[bgra ? 0 : 2]);
      }
    }
  }
  std::puts("");
}
