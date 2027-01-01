#ifndef RUNNER_NOTIFY_STORE_H_
#define RUNNER_NOTIFY_STORE_H_

#include "notify_setup.h"

#include <cwchar>
#include <optional>
#include <string>
#include <string_view>

namespace notify::setup {

struct Shortcut {
  std::wstring target, arguments, app;
  GUID activator{};

  bool operator==(const Shortcut&) const = default;
};

// Recognize an absolute drive path to Lalia without probing the target.
// An update can leave the previous folder in place.
inline bool LaliaPath(const std::wstring& path) {
  if (path.size() < 3 || path[1] != L':' || path[2] != L'\\' ||
      !((path[0] >= L'A' && path[0] <= L'Z') ||
        (path[0] >= L'a' && path[0] <= L'z')) ||
      path.find_first_of(L":/*?\"<>|%", 2) != path.npos) {
    return false;
  }
  for (size_t start = 3;;) {
    const auto end = path.find(L'\\', start);
    if (end == path.npos) {
      return _wcsicmp(path.c_str() + start, L"lalia.exe") == 0;
    }
    if (end == start || path[end - 1] == L'.' || path[end - 1] == L' ') {
      return false;
    }
    start = end + 1;
  }
}

// A developer build has no starter. A download always keeps the same
// target, including while two versions are open.
inline std::wstring StartPath(const std::wstring& path) {
  if (!LaliaPath(path)) return path;
  const auto end = path.rfind(L'\\');
  constexpr std::wstring_view app = L"\\app";
  if (end >= app.size() && path.compare(end - app.size(), app.size(), app) == 0)
    return path.substr(0, end - app.size()) + L"\\lalia.exe";
  constexpr std::wstring_view versions = L"\\versions\\";
  const auto at = path.rfind(versions, end);
  if (at == path.npos || at + versions.size() >= end) return path;
  const auto first = at + versions.size();
  const auto number = path.substr(first, end - first);
  if (number.find_first_not_of(L"0123456789") != number.npos ||
      (number.size() > 1 && number.front() == L'0'))
    return path;
  return path.substr(0, at) + L"\\lalia.exe";
}

inline bool Owned(const Shortcut& shortcut) {
  return shortcut.app == kApp && shortcut.activator == kActivator &&
         shortcut.arguments.empty() && LaliaPath(shortcut.target);
}

// Read returns nullopt for absence and throws Damaged only for bytes that
// couldn't be decoded as a shortcut. Neither conflicts nor I/O errors qualify.
struct Damaged {};

template <class Store>
Link Apply(Action action, Store& store, Problem& problem) noexcept {
  try {
    if (!store.NoServer()) return Link::unavailable;
    const Shortcut wanted{store.Executable(), L"", kApp, kActivator};
    if (!FindPrograms(action, store)) return Link::absent;
    const std::optional<Shortcut> found = store.Read(Action::status);
    if (!found) {
      if (action != Action::enable) return Link::absent;
    } else {
      if (!Owned(*found)) return Link::unavailable;
      if (action != Action::remove) {
        if (found->target == wanted.target) return Link::installed;
        if (action != Action::repair) return Link::moved;
      }
    }

    if (action != Action::remove) {
      if (!LaliaPath(wanted.target)) return Link::unavailable;
      store.Prepare(wanted);
    }
    if (found) {
      // Recheck under the same exclusive handle used for deletion.
      if (store.Read(Action::remove) != found || !store.NoServer()) {
        return Link::unavailable;
      }
      store.Remove();
    }
    if (action != Action::remove) {
      // An interrupted repair leaves an empty slot. Never overwrite a
      // shortcut someone else put there in the meantime.
      if (!store.NoServer()) return Link::unavailable;
      store.Create();
    }

    const auto after = store.Read(Action::status);
    if (!store.NoServer()) return Link::unavailable;
    if (action == Action::remove) return after ? Link::unavailable : Link::absent;
    return after == wanted ? Link::installed : Link::unavailable;
  } catch (const Damaged&) {
    return Link::damaged;
  } catch (const Problem& failure) {
    problem = failure;
    return Link::unavailable;
  } catch (...) {
    return Link::unavailable;
  }
}

}  // namespace notify::setup

#endif  // RUNNER_NOTIFY_STORE_H_
