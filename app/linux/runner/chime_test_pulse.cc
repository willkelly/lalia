// Stands in for libpulse-simple in notifier_test.cc, which steers it.
#include <condition_variable>
#include <cstdint>
#include <mutex>

namespace {
std::mutex lock;
std::condition_variable changed;
bool running, held, breaks;
int asked, over;
size_t heard;
// Gone with its thread, when that sound has handed over how it ended.
struct Sound {
  bool any = false;
  ~Sound() {
    std::lock_guard<std::mutex> guard(lock);
    over += any;
    changed.notify_all();
  }
};
thread_local Sound sound;
struct Spec {
  int format;
  uint32_t rate;
  uint8_t channels;
};
}  // namespace

extern "C" {
void fake_set(bool run, bool hold, bool broken) {
  std::lock_guard<std::mutex> guard(lock);
  running = run;
  held = hold;
  breaks = broken;
  changed.notify_all();
}
// The calls so far, and the bytes that were played to their end.
void fake_count(int* calls, size_t* bytes) {
  std::lock_guard<std::mutex> guard(lock);
  *calls = asked;
  *bytes = heard;
}
// Until so many sounds have begun, and so many have ended.
void fake_wait(int begun, int ended) {
  std::unique_lock<std::mutex> guard(lock);
  changed.wait(guard, [&] { return asked >= begun && over >= ended; });
}
void* pa_simple_new(const char*, const char*, int direction, const char*,
                    const char*, const Spec* spec, const void*, const void*,
                    int* error) {
  std::unique_lock<std::mutex> guard(lock);
  ++asked;
  sound.any = true;
  changed.notify_all();
  changed.wait(guard, [] { return !held; });
  *error = 6;
  const bool right = direction == 1 && spec->format == 3 &&
                     spec->rate == 48000 && spec->channels == 1;
  return running && right ? new size_t(0) : nullptr;
}
int pa_simple_write(void* stream, const void*, size_t size, int*) {
  *static_cast<size_t*>(stream) += size;
  return 0;
}
int pa_simple_drain(void* stream, int* error) {
  std::lock_guard<std::mutex> guard(lock);
  *error = 11;
  if (breaks) return -1;
  heard += *static_cast<size_t*>(stream);
  return 0;
}
void pa_simple_free(void* stream) { delete static_cast<size_t*>(stream); }
}
