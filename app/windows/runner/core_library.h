#pragma once

#include <windows.h>

#include <string>

// Dart loads the core before joining voice or opening a film. Both channels
// call here on the window thread. Pin that same instance for callbacks that
// can outlive the window; never load a second copy with separate sessions.
inline HMODULE PinnedCore() {
  static HMODULE core = nullptr;
  if (core) return core;
  constexpr auto pin = GET_MODULE_HANDLE_EX_FLAG_PIN;
  constexpr auto path = L"LALIA_API_LIB";
  std::wstring name(GetEnvironmentVariableW(path, nullptr, 0), L'\0');
  if (!name.empty()) {
    const auto size = GetEnvironmentVariableW(
        path, name.data(), static_cast<DWORD>(name.size()));
    if (size && size < name.size() &&
        GetModuleHandleExW(pin, name.c_str(), &core))
      return core;
  }
  if (!GetModuleHandleExW(pin, L"lalia_api.dll", &core)) return nullptr;
  return core;
}
