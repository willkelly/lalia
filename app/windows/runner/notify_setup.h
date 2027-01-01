#ifndef RUNNER_NOTIFY_SETUP_H_
#define RUNNER_NOTIFY_SETUP_H_

#include <cstdint>
#ifdef _WIN32
#include <windows.h>
#endif

namespace notify {

inline constexpr wchar_t kApp[] = L"org.lalia.lalia";
#ifdef _WIN32
inline constexpr GUID kActivator = {
    0xf51c74a9, 0x059b, 0x4733, {0xa4, 0xab, 0x90, 0x21, 0xfa, 0x76, 0x4f, 0xe3}};
#endif

enum class Action { status, enable, repair, remove };
// A moved shortcut is usable. Only explicit repair changes its target.
enum class Link { absent, installed, moved, unavailable, damaged };

// Stable numbers for the profile log. No path or channel argument crosses
// the boundary. A registry result of zero means the class already exists;
// shortcut/0 is the fallback when a link is unsafe or cannot be verified.
enum class Step : std::uint32_t {
  identity = 1, guid = 2, user32 = 3, user64 = 4, machine32 = 5,
  machine64 = 6, executable = 7, programs = 8, open = 9,
  shortcut = 10, session = 11, detached = 12,
};
struct Problem {
  Step step;
  std::uint32_t code;
};

enum class Folder { check, locate, create };

// A profile can have a known Programs path without the directory yet.
// Only Enable can ask the shell to make it. Never use the unverified path
// to read or write a link.
template <class Store>
bool FindPrograms(Action action, Store& store) {
  try {
    store.Find(Folder::check);
  } catch (const Problem& failure) {
    // HRESULT_FROM_WIN32(ERROR_PATH_NOT_FOUND)
    if (failure.step != Step::programs || failure.code != 0x80070003u) throw;
    store.Find(Folder::locate);
    if (action != Action::enable) return false;
    store.Find(Folder::create);
  }
  return true;
}

// Call with COM initialized. This checks registration, not permission.
Link Setup(Action action, Problem& problem) noexcept;
#ifdef _WIN32
void Relaunch(HWND window) noexcept;
#endif

}  // namespace notify

#endif  // RUNNER_NOTIFY_SETUP_H_
