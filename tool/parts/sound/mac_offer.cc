// A stand-in for the already loaded Rust library in voice_channel_check.
#include "line.h"

#include <atomic>

namespace {
std::atomic<unsigned> drops[2]{};
bool taken = false;
}  // namespace

extern "C" bool lalia_take_voice(uint64_t session, uint64_t join, LaliaLine* lines) {
  if (taken || session != 42 || join != 7) return false;
  taken = true;
  for (unsigned i = 0; i < 2; ++i) {
    lines[i] = {};
    lines[i].end = &drops[i];
    lines[i].stop = [](void*) {};
    lines[i].drop = [](void* end) { ++*static_cast<std::atomic<unsigned>*>(end); };
  }
  return true;
}

extern "C" bool offer_returned() {
  return taken && drops[0] == 1 && drops[1] == 1;
}
