#include "chime.h"

#include <dlfcn.h>
#include <glib.h>

#include <thread>
#include <utility>

namespace {
// tool/chime.py writes exactly this header and format.
constexpr gsize kWaveHeader = 44;

// The part of <pulse/simple.h> that one sound needs. PipeWire has it, too.
// The library is loaded when it is needed, so that Lalia also starts on a
// computer without it. Its binary interface has been the same since 2006.
struct SampleSpec {
  int format;
  uint32_t rate;
  uint8_t channels;
};
constexpr SampleSpec kFormat = {3 /* S16LE */, 48000, 1};
constexpr int kPlayback = 1;

// Why it did not play, else empty.
std::string play_samples(const std::string& library, const char* samples,
                         gsize size) {
  void* pulse = dlopen(library.c_str(), RTLD_NOW | RTLD_LOCAL);
  if (!pulse) {
    const char* why = dlerror();
    return std::string("the sound library is missing: ") + (why ? why : "");
  }
  auto* open = reinterpret_cast<void* (*)(
      const char* server, const char* name, int direction, const char* device,
      const char* stream, const SampleSpec*, const void* map,
      const void* buffer, int* error)>(dlsym(pulse, "pa_simple_new"));
  auto* write = reinterpret_cast<int (*)(void*, const void*, size_t, int*)>(
      dlsym(pulse, "pa_simple_write"));
  auto* drain = reinterpret_cast<int (*)(void*, int*)>(
      dlsym(pulse, "pa_simple_drain"));
  auto* close =
      reinterpret_cast<void (*)(void*)>(dlsym(pulse, "pa_simple_free"));
  // From libpulse, which comes with it.
  auto* text =
      reinterpret_cast<const char* (*)(int)>(dlsym(pulse, "pa_strerror"));
  if (!open || !write || !drain || !close)
    return "the sound library is missing: " + library + " is another one";
  int error = 0;
  auto failed = [&](const char* what) {
    const char* why = text ? text(error) : nullptr;
    return std::string(what) + (why ? why : std::to_string(error));
  };
  void* stream = open(nullptr, "Lalia", kPlayback, nullptr, "New message",
                      &kFormat, nullptr, nullptr, &error);
  if (!stream) return failed("no sound server: ");
  const bool played = write(stream, samples, size, &error) == 0 &&
                      drain(stream, &error) == 0;
  close(stream);
  return played ? "" : failed("the sound broke off: ");
}

std::string play_file(const std::string& library, const std::string& file) {
  g_autofree char* wave = nullptr;
  g_autoptr(GError) error = nullptr;
  gsize size = 0;
  if (!g_file_get_contents(file.c_str(), &wave, &size, &error))
    return std::string("the sound file is missing: ") + error->message;
  if (size <= kWaveHeader) return "the sound file is empty: " + file;
  return play_samples(library, wave + kWaveHeader, size - kWaveHeader);
}
}  // namespace

// Used on the main thread only. The thread of a sound just keeps it alive.
struct Chime::State {
  std::function<void(const std::string&)> told;
  bool playing = false;
  std::string silence;
};

Chime::Chime(std::string library, std::string file,
             std::function<void(const std::string&)> told)
    : library_(std::move(library)),
      file_(std::move(file)),
      state_(std::make_shared<State>()) {
  state_->told = std::move(told);
}

// A sound can still be on its way. It has nobody to tell any more.
Chime::~Chime() { state_->told = nullptr; }

bool Chime::playing() const { return state_->playing; }
const std::string& Chime::silence() const { return state_->silence; }

void Chime::play() {
  if (std::exchange(state_->playing, true)) return;
  struct End {
    std::shared_ptr<State> state;
    std::string silence;
  };
  std::thread([library = library_, file = file_, state = state_]() mutable {
    auto silence = play_file(library, file);
    g_idle_add_full(
        G_PRIORITY_DEFAULT,
        [](gpointer data) -> gboolean {
          auto* end = static_cast<End*>(data);
          auto& state = *end->state;
          state.playing = false;
          if (state.silence != end->silence) {
            state.silence = end->silence;
            if (state.told) state.told(end->silence);
          }
          return G_SOURCE_REMOVE;
        },
        new End{std::move(state), std::move(silence)},
        [](gpointer data) { delete static_cast<End*>(data); });
  }).detach();
}
