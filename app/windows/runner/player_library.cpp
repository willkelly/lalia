#include "player_library.h"

#include <string>
#include <utility>

#include "../../player/library.h"
#include "core_library.h"
#include "pictures.h"
#include "utils.h"

namespace {
// The callback consumes the feed even if the window has gone. Start copies
// the folder and borrows the bus. On failure it leaves no callbacks running.
using Start = decltype(&lalia_player_start_windows);
using Call = decltype(&lalia_player_call);

template <typename Function>
Function Find(HMODULE module, const char* name) {
  return reinterpret_cast<Function>(GetProcAddress(module, name));
}

// Like the native control loop this lives until process exit. In particular,
// the DLL's picture drop function may run after the channel has closed.
struct Library {
  PlayerInbox inbox;
  std::shared_ptr<MediaBus> audio;
  Call call = nullptr;
  bool attempted = false;
  std::vector<std::string> reading;

  static Library& Instance() {
    static auto* library = new Library;
    return *library;
  }

  bool StartOnce(const std::shared_ptr<MediaBus>& bus) {
    if (call) return bus == audio;
    if (!bus || attempted) return false;
    const auto core = PinnedCore();
    if (!core) return false;
    const auto take = Find<LaliaTakeFilmStream>(core, "lalia_take_film_stream");
    if (!take) return false;
    std::wstring dir(32768, L'\0');
    const auto length =
        GetModuleFileNameW(nullptr, dir.data(), static_cast<DWORD>(dir.size()));
    if (!length || length >= dir.size()) return false;
    dir.resize(length);
    const auto slash = dir.find_last_of(L"\\/");
    if (slash == std::wstring::npos) return false;
    dir.resize(slash + 1);
    const auto folder = Utf8FromUtf16(dir.c_str());
    if (folder.empty()) return false;
    const auto module = LoadLibraryExW(
        (dir + L"lalia_player.dll").c_str(), nullptr,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!module) return false;
    // The old Dart-port entry point creates its own bus. Never use it here.
    const auto start = Find<Start>(module, "lalia_player_start_windows");
    const auto send = Find<Call>(module, "lalia_player_call");
    const auto post = [](const uint8_t* bytes, size_t size) {
      return Instance().inbox.Post(bytes, size);
    };
    if (!start || !send) {
      FreeLibrary(module);
      return false;
    }
    // Start is a one-shot operation. GLib may have initialized process
    // state even on failure; keep the DLL loaded and remember the refusal.
    attempted = true;
    std::vector<LaliaReadingFace> faces;
    for (const auto& face : reading) faces.push_back({face.data(), face.size()});
    const LaliaPlayerSubtitles captions{
        Find<decltype(&lalia_film_subtitles_through)>(core, "lalia_film_subtitles_through"),
        Find<decltype(&lalia_subtitle_file)>(core, "lalia_subtitle_file"),
        Find<decltype(&lalia_subtitle_dvd)>(core, "lalia_subtitle_dvd"),
        faces.data(), faces.size()};
    const bool started = start(post, take, folder.c_str(), bus.get(), &captions);
    reading.clear();
    if (!started) return false;
    audio = bus;
    call = send;
    return true;
  }
};
}  // namespace

std::unique_ptr<PlayerChannel> RegisterPlayer(
    flutter::BinaryMessenger* messenger, HWND window, Pictures& pictures,
    std::shared_ptr<MediaBus> bus) {
  auto& library = Library::Instance();
  return std::make_unique<PlayerChannel>(
      messenger, library.inbox,
      [window] {
        return PostMessageW(window, kPlayerMessage, 0, 0) ||
               SendNotifyMessageW(window, kPlayerMessage, 0, 0);
      },
      [&library, bus = std::move(bus)](const uint8_t* bytes, size_t size) {
        if (!library.StartOnce(bus)) return false;
        library.call(bytes, size);
        return true;
      },
      [&pictures](const LaliaFeed* feed) { return pictures.OpenFeed(feed); },
      [&pictures](int64_t texture) { pictures.CloseFeed(texture); },
      [&library](std::vector<std::string> files) {
        // Dart loads its verified faces before it loads the core.
        if (!library.attempted) library.reading = std::move(files);
      });
}
