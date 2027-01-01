#include "notify_store.h"

#include <windows.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <initguid.h>
#include <propkey.h>
#include <propvarutil.h>
#include <wrl/client.h>

#include <memory>
#include <vector>

namespace notify {
namespace {

using Microsoft::WRL::ComPtr;
using setup::Shortcut;
using Bytes = std::vector<BYTE>;

struct Failure {};

void Require(bool ok) {
  if (!ok) throw Failure{};
}

ComPtr<IShellLinkW> ShellLink() {
  ComPtr<IShellLinkW> link;
  Require(CoCreateInstance(CLSID_ShellLink, nullptr, CLSCTX_INPROC_SERVER,
                           IID_PPV_ARGS(link.GetAddressOf())) == S_OK);
  return link;
}

struct Property {
  PROPVARIANT value{};
  ~Property() { PropVariantClear(&value); }
};

std::optional<Shortcut> Decode(const Bytes& bytes) {
  if (bytes.empty()) return std::nullopt;
  ComPtr<IStream> stream;
  stream.Attach(SHCreateMemStream(bytes.data(), static_cast<UINT>(bytes.size())));
  Require(stream.Get() != nullptr);
  auto link = ShellLink();
  ComPtr<IPersistStream> persist;
  Require(link.As(&persist) == S_OK);
  const HRESULT result = persist->Load(stream.Get());
  Require(result != E_OUTOFMEMORY && result != STG_E_INSUFFICIENTMEMORY);
  if (result != S_OK) return std::nullopt;
  // Inspect the saved path without asking the shell to find a replacement.
  // Leave room to detect truncation at the shell's path limit.
  wchar_t target[MAX_PATH]{}, arguments[1024]{};
  Require(link->GetPath(target, MAX_PATH, nullptr, SLGP_RAWPATH) == S_OK &&
          target[0] && wcsnlen(target, MAX_PATH) < MAX_PATH - 1);
  Require(link->GetArguments(arguments, 1024) == S_OK && !arguments[0]);

  ComPtr<IPropertyStore> properties;
  Property app, activator;
  Require(link.As(&properties) == S_OK);
  Require(properties->GetValue(PKEY_AppUserModel_ID, &app.value) == S_OK &&
          app.value.vt == VT_LPWSTR && app.value.pwszVal);
  Require(properties->GetValue(PKEY_AppUserModel_ToastActivatorCLSID,
                               &activator.value) == S_OK &&
          activator.value.vt == VT_CLSID && activator.value.puuid);
  return Shortcut{target, arguments, app.value.pwszVal, *activator.value.puuid};
}

// Prepare and round-trip the entire shortcut before touching the file.
Bytes Encode(const Shortcut& shortcut) {
  auto link = ShellLink();
  Require(link->SetPath(shortcut.target.c_str()) == S_OK);
  Require(link->SetArguments(shortcut.arguments.c_str()) == S_OK);
  ComPtr<IPropertyStore> properties;
  Property app, activator;
  Require(link.As(&properties) == S_OK);
  Require(InitPropVariantFromString(shortcut.app.c_str(), &app.value) == S_OK);
  Require(InitPropVariantFromCLSID(shortcut.activator, &activator.value) == S_OK);
  Require(properties->SetValue(PKEY_AppUserModel_ID, app.value) == S_OK);
  Require(properties->SetValue(PKEY_AppUserModel_ToastActivatorCLSID,
                               activator.value) == S_OK);
  Require(properties->Commit() == S_OK);

  ComPtr<IStream> stream;
  stream.Attach(SHCreateMemStream(nullptr, 0));
  Require(stream.Get() != nullptr);
  ComPtr<IPersistStream> persist;
  Require(link.As(&persist) == S_OK && persist->Save(stream.Get(), TRUE) == S_OK);
  STATSTG stat{};
  Require(stream->Stat(&stat, STATFLAG_NONAME) == S_OK && !stat.cbSize.HighPart);
  Bytes bytes(stat.cbSize.LowPart);
  Require(stream->Seek({}, STREAM_SEEK_SET, nullptr) == S_OK);
  Require(stream->Read(bytes.data(), stat.cbSize.LowPart, nullptr) == S_OK);
  Require(Decode(bytes) == shortcut);
  return bytes;
}

std::wstring ShortcutPath(DWORD flags) {
  PWSTR folder = nullptr;
  const HRESULT result =
      SHGetKnownFolderPath(FOLDERID_Programs, flags, nullptr, &folder);
  std::unique_ptr<wchar_t, decltype(&CoTaskMemFree)> path(folder, CoTaskMemFree);
  if (result != S_OK)
    throw Problem{Step::programs, static_cast<std::uint32_t>(result)};
  if (!path || !*path) throw Problem{Step::programs, ERROR_INVALID_DATA};
  return std::wstring(path.get()) + L"\\Lalia.lnk";
}

class Programs {
 public:
  Programs() = default;
  Programs(const Programs&) = delete;
  Programs& operator=(const Programs&) = delete;
  ~Programs() { Close(); }

  bool NoServer() const {
    wchar_t guid[40];
    if (!StringFromGUID2(kActivator, guid, 40))
      throw Problem{Step::guid, ERROR_INSUFFICIENT_BUFFER};
    // Even a partial class registration is ambiguous. Don't rely on the
    // merged HKCR view, which can hide a machine LocalServer32.
    const auto key = std::wstring(L"Software\\Classes\\CLSID\\") + guid;
    for (auto root : {HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE}) {
      for (auto view : {KEY_WOW64_32KEY, KEY_WOW64_64KEY}) {
        HKEY found;
        const auto result =
            RegOpenKeyExW(root, key.c_str(), 0, KEY_READ | view, &found);
        if (result == ERROR_SUCCESS) RegCloseKey(found);
        if (result != ERROR_FILE_NOT_FOUND && result != ERROR_PATH_NOT_FOUND) {
          const bool user = root == HKEY_CURRENT_USER;
          const auto step = view == KEY_WOW64_32KEY
                                ? (user ? Step::user32 : Step::machine32)
                                : (user ? Step::user64 : Step::machine64);
          throw Problem{step, static_cast<std::uint32_t>(result)};
        }
      }
    }
    return true;
  }

  std::wstring Executable() const {
    wchar_t exe[MAX_PATH];
    const auto length = GetModuleFileNameW(nullptr, exe, MAX_PATH);
    if (!length) throw Problem{Step::executable, GetLastError()};
    if (length >= MAX_PATH - 1)
      throw Problem{Step::executable, ERROR_INSUFFICIENT_BUFFER};
    return setup::StartPath({exe, length});
  }

  void Find(Folder how) {
    const DWORD flags = how == Folder::create ? KF_FLAG_CREATE
                        : how == Folder::locate ? KF_FLAG_DONT_VERIFY
                                               : KF_FLAG_DEFAULT;
    path_ = ShortcutPath(flags);
  }

  std::optional<Shortcut> Read(Action action) {
    const bool observe = action == Action::status;
    const DWORD access = observe ? GENERIC_READ : GENERIC_READ | DELETE;
    file_ = CreateFileW(path_.c_str(), access, observe ? FILE_SHARE_READ : 0,
                        nullptr, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT,
                        nullptr);
    if (file_ == INVALID_HANDLE_VALUE) {
      const auto error = GetLastError();
      if (error != ERROR_FILE_NOT_FOUND) throw Problem{Step::open, error};
      return std::nullopt;
    }
    BY_HANDLE_FILE_INFORMATION info{};
    Require(GetFileInformationByHandle(file_, &info) &&
            !(info.dwFileAttributes &
              (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) &&
            info.nNumberOfLinks == 1 && !info.nFileSizeHigh &&
            info.nFileSizeLow <= 1024 * 1024);
    Bytes bytes(info.nFileSizeLow);
    if (!bytes.empty()) {
      DWORD count = 0;
      Require(ReadFile(file_, bytes.data(), info.nFileSizeLow, &count, nullptr) &&
              count == info.nFileSizeLow);
    }
    if (observe) {
      Close();
      original_.swap(bytes);
    } else {
      // Refuse even an edit outside the four fields we understand.
      Require(bytes == original_);
    }
    auto shortcut = Decode(original_);
    if (!shortcut) throw setup::Damaged{};
    return shortcut;
  }

  void Prepare(const Shortcut& shortcut) { prepared_ = Encode(shortcut); }

  void Create() {
    file_ = CreateFileW(path_.c_str(), GENERIC_WRITE | DELETE, 0, nullptr,
                        CREATE_NEW, FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    Require(file_ != INVALID_HANDLE_VALUE);
    const auto size = static_cast<DWORD>(prepared_.size());
    DWORD count = 0;
    if (!WriteFile(file_, prepared_.data(), size, &count, nullptr) ||
        count != size || !FlushFileBuffers(file_)) {
      Discard();
      throw Failure{};
    }
    Changed(SHCNE_CREATE);
  }

  void Remove() {
    Discard();
    Changed(SHCNE_DELETE);
  }

 private:
  void Close() {
    if (file_ != INVALID_HANDLE_VALUE) CloseHandle(file_);
    file_ = INVALID_HANDLE_VALUE;
  }

  void Changed(LONG event) {
    Close();
    SHChangeNotify(event, SHCNF_PATHW, path_.c_str(), nullptr);
  }

  void Discard() {
    FILE_DISPOSITION_INFO discard{TRUE};
    Require(SetFileInformationByHandle(file_, FileDispositionInfo, &discard,
                                       sizeof(discard)) != FALSE);
  }

  std::wstring path_;
  HANDLE file_ = INVALID_HANDLE_VALUE;
  Bytes original_, prepared_;
};

}  // namespace

Link Setup(Action action, Problem& problem) noexcept {
  Programs store;
  return setup::Apply(action, store, problem);
}

// Windows copies the window properties when the person pins it. Set the
// relaunch properties before the explicit app id and before the first show.
void Relaunch(HWND window) noexcept {
  try {
    const auto exe = Programs().Executable();
    if (!setup::LaliaPath(exe)) return;
    ComPtr<IPropertyStore> properties;
    Require(SHGetPropertyStoreForWindow(
                window, IID_PPV_ARGS(properties.GetAddressOf())) == S_OK);
    auto set = [&](const PROPERTYKEY& key, const std::wstring& value) {
      Property prop;
      Require(InitPropVariantFromString(value.c_str(), &prop.value) == S_OK);
      Require(properties->SetValue(key, prop.value) == S_OK);
    };
    set(PKEY_AppUserModel_RelaunchCommand, L"\"" + exe + L"\"");
    set(PKEY_AppUserModel_RelaunchDisplayNameResource, L"@" + exe + L",-101");
    set(PKEY_AppUserModel_RelaunchIconResource, exe + L",0");
    set(PKEY_AppUserModel_ID, kApp);
  } catch (...) {
    // A shell without pinning must still let the window open.
  }
}

}  // namespace notify
