#include "voice_settings.h"

#include <windows.h>

#include <charconv>
#include <filesystem>

#include "apm.h"
#include "core_library.h"
#include "utils.h"

namespace {
constexpr DWORD kSize = 32768;

enum class Contents { unavailable, no_folder, missing, damaged, ini };
constexpr wchar_t kBom = L'\xfeff';

// Profile reads alone cannot distinguish a locked file from missing keys.
// Read through the end before treating a missing mark as damage.
Contents Inspect(HANDLE handle) {
  wchar_t mark = 0;
  DWORD bytes = 0;
  if (!ReadFile(handle, &mark, sizeof(mark), &bytes, nullptr))
    return Contents::unavailable;
  const bool unicode = bytes == sizeof(mark) && mark == kBom;
  char rest[4096];
  size_t trailing = 0;
  do {
    if (!ReadFile(handle, rest, sizeof(rest), &bytes, nullptr))
      return Contents::unavailable;
    trailing = (trailing + bytes) % sizeof(wchar_t);
  } while (bytes);
  return unicode && !trailing ? Contents::ini : Contents::damaged;
}

Contents Inspect(const std::wstring& file) {
  if (file.empty()) return Contents::unavailable;
  auto handle = CreateFileW(file.c_str(), GENERIC_READ,
                            FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
                            OPEN_EXISTING, 0, nullptr);
  if (handle == INVALID_HANDLE_VALUE) {
    const auto error = GetLastError();
    if (error == ERROR_PATH_NOT_FOUND) return Contents::no_folder;
    if (error == ERROR_FILE_NOT_FOUND) return Contents::missing;
    return Contents::unavailable;
  }
  const auto state = Inspect(handle);
  return CloseHandle(handle) ? state : Contents::unavailable;
}

// Only a save may make a new Unicode file. Recheck damage with exclusive
// access so another copy's intervening repair survives.
bool Ready(const std::wstring& file) {
  auto state = Inspect(file);
  if (state == Contents::unavailable) return false;
  if (state == Contents::ini) return true;
  if (state == Contents::no_folder) {
    // A custom profile can leave the default folder absent. Use the same
    // protected, inheritable permissions as a first start there.
    const auto folder = std::filesystem::path(file).parent_path();
    if (folder.filename() != L"lalia-profiles") return false;
    const auto local = folder.parent_path();
    const auto core = PinnedCore();
    if (!core || !local.is_absolute()) return false;
    using Prepare = int (*)(const wchar_t*, size_t);
    const auto prepare = reinterpret_cast<Prepare>(
        GetProcAddress(core, "lalia_private_profiles"));
    if (!prepare || !prepare(local.c_str(), local.native().size())) return false;
    state = Contents::missing;
  }
  const auto mode = state == Contents::missing ? CREATE_NEW : OPEN_EXISTING;
  const auto handle = CreateFileW(file.c_str(), GENERIC_READ | GENERIC_WRITE,
                                  0, nullptr, mode, 0, nullptr);
  if (handle == INVALID_HANDLE_VALUE) return false;
  const auto current = Inspect(handle);
  DWORD bytes = 0;
  const bool ok = current == Contents::ini ||
                  (current == Contents::damaged &&
                   SetFilePointerEx(handle, {}, nullptr, FILE_BEGIN) &&
                   SetEndOfFile(handle) &&
                   WriteFile(handle, &kBom, sizeof(kBom), &bytes, nullptr) &&
                   bytes == sizeof(kBom));
  return CloseHandle(handle) && ok;
}

std::wstring Wide(const std::string& text) {
  if (text.empty() || text.size() >= kSize) return {};
  const auto n = static_cast<int>(text.size());
  std::wstring out(n, L'\0');
  out.resize(MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text.data(),
                                 n, out.data(), n));
  return out;
}

// INI keys ignore case. Escape uppercase bytes as well as punctuation.
std::string GainKey(const std::string& source) {
  constexpr char hex[] = "0123456789ABCDEF";
  std::string key;
  for (unsigned char c : source) {
    if ((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9'))
      key += static_cast<char>(c);
    else
      key += {'%', hex[c >> 4], hex[c & 15]};
  }
  return key;
}

std::string Source(std::string key) {
  for (size_t i = 0; i < key.size(); ++i) {
    if (key[i] != '%') continue;
    if (key.size() - i < 3) return {};
    const auto start = key.data() + i + 1;
    unsigned code = 0;
    if (std::from_chars(start, start + 2, code, 16).ptr != start + 2 || !code)
      return {};
    key.replace(i, 3, 1, static_cast<char>(code));
  }
  return key;
}

// Windows serializes individual edits. A power cut can lose choices and
// leave the next call using the system defaults.
struct Ini final : VoiceSettings {
  explicit Ini(const std::wstring& path) : file(path) {}
  const std::wstring file;
  bool ok = true;

  void set(const char* group, const char* key, const std::string& text) override {
    const auto name = Wide(key), value = Wide(text);
    const auto quoted = L"\"" + value + L"\"";
    ok = ok && !name.empty() && (text.empty() || !value.empty()) &&
         text.find_first_of("\r\n\0", 0, 3) == text.npos &&
         name.size() + quoted.size() + 4 < kSize &&
         WritePrivateProfileStringW(Wide(group).c_str(), name.c_str(),
                                    quoted.c_str(), file.c_str());
  }
  bool remove_all(const char* group, const char* key) override {
    ok = ok && WritePrivateProfileStringW(Wide(group).c_str(), Wide(key).c_str(),
                                         nullptr, file.c_str());
    return ok;
  }
  void gain(const std::string& source, float db) override {
    if (source.empty()) return;
    char number[64];
    const auto end = std::to_chars(number, number + sizeof(number), db);
    set("gain", GainKey(source).c_str(), std::string(number, end.ptr));
  }
  bool save() override { return ok; }
};
}  // namespace

std::wstring VoiceIniPath() {
  std::wstring local(kSize, L'\0');
  const auto n = GetEnvironmentVariableW(L"LOCALAPPDATA", local.data(), kSize);
  if (!n || n >= kSize) return {};
  local.resize(n);
  std::error_code error;
  const auto path = std::filesystem::absolute(local, error);
  if (error) return {};
  return (path / L"lalia-profiles" / L"microphones.ini").native();
}

VoiceSettings::Read VoiceIni::recall(VoicePanel& panel) {
  const auto state = Inspect(file);
  std::wstring buffer(kSize, L'\0');
  const auto get = [&](const wchar_t* group, const wchar_t* key) {
    if (state != Contents::ini) return std::string{};
    const auto n = GetPrivateProfileStringW(group, key, L"", buffer.data(),
                                            kSize, file.c_str());
    if (!n || n == kSize - 1) return std::string{};
    return Utf8FromUtf16(buffer.c_str());
  };
  const auto device = [&](const wchar_t* group) -> std::optional<VoiceDevice> {
    const auto name = get(group, L"name"), label = get(group, L"label");
    if (name.empty()) return std::nullopt;
    return VoiceDevice{name, "", label.empty() ? name : label, false, false,
                       "", get(group, L"headset") == "true"};
  };
  VoiceChoice choice{device(L"speaker"), device(L"microphone")};
  if (first && state == Contents::ini) {
    std::wstring section(kSize, L'\0');
    // Use the keys that fit. Each value is read separately below.
    GetPrivateProfileSectionW(L"gain", section.data(), kSize, file.c_str());
    for (auto row = section.data(); *row; row += wcslen(row) + 1) {
      const auto equals = wcschr(row, L'=');
      if (!equals) continue;
      const std::wstring key(row, equals - row);
      const auto text = get(L"gain", key.c_str());
      const auto end = text.data() + text.size();
      float db = 0;
      const auto number = std::from_chars(text.data(), end, db);
      const auto source = Source(Utf8FromUtf16(key.c_str()));
      if (!source.empty() && number.ec == std::errc{} && number.ptr == end &&
          db >= 0 && db <= LALIA_VOICE_MOST_GAIN_DB)
        panel.learned(source, db);
    }
  }
  VoiceSettings::Read read;
  if (state != Contents::unavailable) {
    first = false;
    read = [path = file]() -> std::unique_ptr<VoiceSettings> {
      if (!Ready(path)) return nullptr;
      return std::make_unique<Ini>(path);
    };
  }
  panel.recall(choice, read);
  return read;
}
