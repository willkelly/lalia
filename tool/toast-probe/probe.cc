// Interactive, synthetic Windows SDK experiment. See README.md before use.
#include <windows.h>
#include <bcrypt.h>
#include <notificationactivationcallback.h>
#include <roapi.h>
#include <shlobj.h>
#include <shlwapi.h>
#include <initguid.h>
#include <propkey.h>
#include <propvarutil.h>
#include <winrt/Windows.Data.Xml.Dom.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.UI.Notifications.h>

#include <cstdio>
#include <mutex>
#include <queue>
#include <string>
#include <string_view>
#include <thread>

namespace {
using namespace winrt::Windows::UI::Notifications;
using winrt::check_bool;
using winrt::check_hresult;

constexpr wchar_t kApp[] = L"org.lalia.synthetic.ToastProbe43";
constexpr wchar_t kRelay[] = L"Lalia.ToastProbe43.Relay";
constexpr GUID kClass = {0x84b5753e, 0x3641, 0x4715,
                         {0x8b, 0xa2, 0xa1, 0xa9, 0x76, 0x30, 0xde, 0x85}};
constexpr ULONG_PTR kTag = 0x54503433;
constexpr wchar_t kAlphabet[] =
    L"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

void Log(const char* event, DWORD value = 0) {
  std::printf("%llu %lu %s %lu\n", GetTickCount64(), GetCurrentProcessId(),
              event, value);
}

void Require(bool ok) {
  if (!ok) throw winrt::hresult_error(E_FAIL);
}

std::wstring Random() {
  unsigned char bytes[16];
  Require(BCryptGenRandom(nullptr, bytes, sizeof(bytes),
                          BCRYPT_USE_SYSTEM_PREFERRED_RNG) == 0);
  std::wstring result;
  for (auto byte : bytes) result += kAlphabet[byte & 63];
  return result;
}

void NoServer() {
  wchar_t guid[40];
  Require(StringFromGUID2(kClass, guid, 40) != 0);
  auto key = std::wstring(L"Software\\Classes\\CLSID\\") + guid +
             L"\\LocalServer32";
  for (auto root : {HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE}) {
    for (auto view : {KEY_WOW64_32KEY, KEY_WOW64_64KEY}) {
      HKEY found;
      auto status = RegOpenKeyExW(root, key.c_str(), 0, KEY_READ | view, &found);
      if (status == ERROR_SUCCESS) RegCloseKey(found);
      Require(status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND);
    }
  }
  Log("no-server");
}

// Exclusive creation; both users and the remover reload all four fields.
void Shortcut(std::wstring_view command) {
  PWSTR programs = nullptr;
  check_hresult(SHGetKnownFolderPath(FOLDERID_Programs, 0, nullptr, &programs));
  auto path = std::wstring(programs) + L"\\Lalia Toast Probe 43.lnk";
  CoTaskMemFree(programs);
  wchar_t exe[MAX_PATH];
  auto size = GetModuleFileNameW(nullptr, exe, MAX_PATH);
  Require(size && size < MAX_PATH);
  winrt::com_ptr<IShellLinkW> link;
  check_hresult(CoCreateInstance(CLSID_ShellLink, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_PPV_ARGS(link.put())));
  if (command == L"setup") {
    Require(GetFileAttributesW(path.c_str()) == INVALID_FILE_ATTRIBUTES &&
            GetLastError() == ERROR_FILE_NOT_FOUND);
    check_hresult(link->SetPath(exe));
    auto props = link.as<IPropertyStore>();
    PROPVARIANT value{};
    check_hresult(InitPropVariantFromString(kApp, &value));
    auto result = props->SetValue(PKEY_AppUserModel_ID, value);
    PropVariantClear(&value);
    check_hresult(result);
    check_hresult(InitPropVariantFromCLSID(kClass, &value));
    result = props->SetValue(PKEY_AppUserModel_ToastActivatorCLSID, value);
    PropVariantClear(&value);
    check_hresult(result);
    check_hresult(props->Commit());
    winrt::com_ptr<IStream> stream;
    check_hresult(SHCreateStreamOnFileEx(
        path.c_str(), STGM_WRITE | STGM_SHARE_EXCLUSIVE | STGM_FAILIFTHERE,
        FILE_ATTRIBUTE_NORMAL, TRUE, nullptr, stream.put()));
    try {
      check_hresult(link.as<IPersistStream>()->Save(stream.get(), TRUE));
      check_hresult(stream->Commit(STGC_DEFAULT));
    } catch (...) {
      stream = nullptr;
      check_bool(DeleteFileW(path.c_str()));
      throw;
    }
    stream = nullptr;
    SHChangeNotify(SHCNE_CREATE, SHCNF_PATHW, path.c_str(), nullptr);
    Log("created");
    link = nullptr;
    check_hresult(CoCreateInstance(CLSID_ShellLink, nullptr, CLSCTX_INPROC_SERVER,
                                   IID_PPV_ARGS(link.put())));
  }
  check_hresult(link.as<IPersistFile>()->Load(path.c_str(), STGM_READ));
  wchar_t target[MAX_PATH]{}, args[1024]{};
  check_hresult(link->GetPath(target, MAX_PATH, nullptr, SLGP_RAWPATH));
  check_hresult(link->GetArguments(args, 1024));
  Require(wcscmp(exe, target) == 0 && !args[0]);
  auto props = link.as<IPropertyStore>();
  PROPVARIANT value{};
  check_hresult(props->GetValue(PKEY_AppUserModel_ID, &value));
  bool ours = value.vt == VT_LPWSTR && value.pwszVal &&
              wcscmp(value.pwszVal, kApp) == 0;
  PropVariantClear(&value);
  check_hresult(props->GetValue(PKEY_AppUserModel_ToastActivatorCLSID, &value));
  ours = ours && value.vt == VT_CLSID && value.puuid && *value.puuid == kClass;
  PropVariantClear(&value);
  Require(ours);
  Log("verified");
  if (command == L"remove") {
    props = nullptr;
    link = nullptr;
    check_bool(DeleteFileW(path.c_str()));
    SHChangeNotify(SHCNE_DELETE, SHCNF_PATHW, path.c_str(), nullptr);
    Log("removed");
  }
}

// A single immutable binding per process. Callbacks never touch the slot
// or pass pointers through posted messages. Late callbacks find no window.
enum class Source { com, event, copy, dismiss };
struct Click {
  std::wstring session, token;
  Source source;
};
std::wstring session;
std::mutex lock;
std::queue<Click> pending;
HWND destination = nullptr;

bool Queue(Click click) noexcept {
  try {
    std::lock_guard guard(lock);
    if (!destination) return false;
    switch (click.source) {
      case Source::com:
        Log(click.session == session ? "com-local" : "com-peer");
        break;
      case Source::event: Log("event"); break;
      case Source::copy: Log("copy-16"); break;
      case Source::dismiss: Log("dismiss"); break;
    }
    pending.push(std::move(click));
    if (PostMessageW(destination, WM_APP, 0, 0)) return true;
  } catch (...) {
  }
  Log("FAIL-queue");
  return false;
}

struct Callback : winrt::implements<Callback, INotificationActivationCallback,
                                    winrt::non_agile> {
  HRESULT STDMETHODCALLTYPE Activate(
      LPCWSTR app, LPCWSTR args, const NOTIFICATION_USER_INPUT_DATA*,
      ULONG count) noexcept override {
    if (!app || wcscmp(app, kApp) || count || !args || wcslen(args) != 33 ||
        args[16] != L':' || wcsspn(args, kAlphabet) != 16 ||
        wcsspn(args + 17, kAlphabet) != 16) {
      Log("reject-com");
      return E_INVALIDARG;
    }
    try {
      return Queue({std::wstring(args, 16), args + 17, Source::com}) ? S_OK : E_FAIL;
    } catch (...) {
      return winrt::to_hresult();
    }
  }
};

struct Factory : winrt::implements<Factory, IClassFactory, winrt::non_agile> {
  HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown* outer, REFIID id,
                                           void** out) noexcept override {
    *out = nullptr;
    if (outer) return CLASS_E_NOAGGREGATION;
    try {
      return winrt::make_self<Callback>()->QueryInterface(id, out);
    } catch (...) {
      return winrt::to_hresult();
    }
  }
  HRESULT STDMETHODCALLTYPE LockServer(BOOL) noexcept override { return S_OK; }
};

LRESULT CALLBACK Receive(HWND window, UINT msg, WPARAM w, LPARAM l) {
  if (msg != WM_COPYDATA) return DefWindowProcW(window, msg, w, l);
  auto data = reinterpret_cast<const COPYDATASTRUCT*>(l);
  if (data && data->dwData == kTag && data->cbData == 16 && data->lpData) {
    std::string_view bytes(static_cast<const char*>(data->lpData), 16);
    try {
      std::wstring token(bytes.begin(), bytes.end());
      if (token.find_first_not_of(kAlphabet) == token.npos) {
        return Queue({session, std::move(token), Source::copy});
      }
    } catch (...) {
      Log("FAIL-copy");
    }
  }
  Log("reject-copy");
  return FALSE;
}

void Relay(Click click) {
  HWND target = nullptr, next = nullptr;
  while ((next = FindWindowExW(HWND_MESSAGE, next, kRelay,
                               click.session.c_str()))) {
    wchar_t name[18], type[64];
    if (!GetClassNameW(next, type, 64) || wcscmp(type, kRelay) ||
        !GetWindowTextW(next, name, 18) || name != click.session) continue;
    if (target) return Log("drop-ambiguous");
    target = next;
  }
  DWORD pid = 0;
  if (!target || !GetWindowThreadProcessId(target, &pid) ||
      pid == GetCurrentProcessId()) return Log("drop-missing");
  char bytes[16];
  for (int i = 0; i < 16; ++i) bytes[i] = static_cast<char>(click.token[i]);
  COPYDATASTRUCT data{kTag, sizeof(bytes), bytes};
  DWORD_PTR accepted = 0;
  Log("send-16", pid);
  if (AllowSetForegroundWindow(pid))
    Log("allowed", pid);
  else
    Log("FAIL-allow", GetLastError());
  bool sent = SendMessageTimeoutW(
      target, WM_COPYDATA, 0, reinterpret_cast<LPARAM>(&data),
      SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, 1000, &accepted);
  Log(sent && accepted ? "queued-16" : "drop-send", pid);
}

LRESULT CALLBACK Window(HWND window, UINT msg, WPARAM w, LPARAM l) {
  if (msg == WM_CLOSE) {
    PostQuitMessage(0);
    return 0;
  }
  return DefWindowProcW(window, msg, w, l);
}

HWND Open(const wchar_t* type, const wchar_t* title, WNDPROC proc, HWND parent) {
  WNDCLASSW wc{};
  wc.hInstance = GetModuleHandleW(nullptr);
  wc.lpszClassName = type;
  wc.lpfnWndProc = proc;
  wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
  wc.hbrBackground = GetSysColorBrush(COLOR_WINDOW);
  check_bool(RegisterClassW(&wc));
  auto window = CreateWindowW(type, title, parent ? 0 : WS_OVERLAPPEDWINDOW,
                              CW_USEDEFAULT, CW_USEDEFAULT, 600, 160, parent,
                              nullptr, wc.hInstance, nullptr);
  check_bool(window != nullptr);
  return window;
}

struct Trial {
  HWND window = nullptr, relay = nullptr;
  DWORD cookie = 0, number = 0;
  ToastNotifier notifier{nullptr};
  ToastNotification toast{nullptr};
  winrt::event_token activated{}, dismissed{}, failed{};
  std::wstring token;
  bool live = false;

  void Withdraw() {
    live = false;
    if (!toast) return;
    toast.Activated(activated);
    toast.Dismissed(dismissed);
    toast.Failed(failed);
    try {
      notifier.Hide(toast);
    } catch (...) {
      Log("FAIL-hide", winrt::to_hresult());
    }
    toast = nullptr;
    ToastNotificationManager::History().Remove(token, session, kApp);
    Log("withdraw", number);
  }

  ~Trial() {
    {
      std::lock_guard guard(lock);
      destination = nullptr;
    }
    try {
      Withdraw();
    } catch (...) {
      Log("FAIL-withdraw", winrt::to_hresult());
    }
    if (relay && !DestroyWindow(relay)) Log("FAIL-destroy");
    if (cookie) Log(CoRevokeClassObject(cookie) == S_OK ? "revoked" : "FAIL-revoke");
    if (window) DestroyWindow(window);
  }

  void CheckSetting() {
    NotificationSetting setting;
    try {
      setting = notifier.Setting();
    } catch (const winrt::hresult_error& error) {
      if (error.code() != HRESULT_FROM_WIN32(ERROR_NOT_FOUND)) {
        Log("FAIL-setting", error.code());
        throw;
      }
      Log("setting-unknown", error.code());
      return;
    }
    Log("setting", static_cast<DWORD>(setting));
    Require(setting == NotificationSetting::Enabled);
  }

  void Show(std::wstring_view owner, bool banner) {
    Withdraw();
    ++number;
    token = Random();
    winrt::Windows::Data::Xml::Dom::XmlDocument xml;
    xml.LoadXml(L"<toast><visual><binding template=\"ToastGeneric\">"
                L"<text>{title}</text><text>{body}</text></binding></visual>"
                L"<audio silent=\"true\"/></toast>");
    xml.DocumentElement().SetAttribute(L"launch", session + L":" + token);
    toast = ToastNotification(xml);
    toast.Group(session);
    toast.Tag(token);
    NotificationData data;
    data.Values().Insert(L"title", L"Probe " + std::wstring(owner) + L" #" +
                                      std::to_wstring(number));
    data.Values().Insert(L"body", banner ? L"Click the banner" :
                                           L"Click from history only");
    toast.Data(data);
    activated = toast.Activated([click = Click{session, token, Source::event}](
                                    auto&&, auto&&) { Queue(click); });
    dismissed = toast.Dismissed(
        [click = Click{session, token, Source::dismiss}](auto&&, auto&& args) {
          if (args.Reason() == ToastDismissalReason::TimedOut) Log("timeout");
          else Queue(click);
        });
    failed = toast.Failed([](auto&&, auto&& args) {
      Log("FAIL-toast", args.ErrorCode());
    });
    ShowWindow(window, SW_MINIMIZE);
    Require(IsIconic(window));
    live = true;
    try {
      notifier.Show(toast);
    } catch (...) {
      Log("FAIL-show", winrt::to_hresult());
      throw;
    }
    Log(banner ? "banner" : "history", number);
    CheckSetting();
  }

  bool Claim(const std::wstring& candidate) {
    if (!live || token != candidate) return false;
    live = false;
    return true;
  }

  void Dispatch() {
    Click click;
    {
      std::lock_guard guard(lock);
      if (pending.empty()) return;
      click = std::move(pending.front());
      pending.pop();
    }
    if (click.session != session) {
      Require(click.source == Source::com);
      std::thread(Relay, std::move(click)).detach();
      return;
    }
    if (!Claim(click.token)) return Log("drop-token", number);
    switch (click.source) {
      case Source::dismiss: return Log("retired", number);
      case Source::com: Log("accept-com", number); break;
      case Source::event: Log("accept-event", number); break;
      case Source::copy: Log("accept-copy", number); break;
    }
    Require(!Claim(click.token));
    Log("replay-rejected", number);
    if (!IsIconic(window)) Log("already-restored", number);
    else ShowWindow(window, SW_RESTORE);
    Log(SetForegroundWindow(window) ? "requested" : "refused", number);
    check_bool(PostMessageW(window, WM_APP + 1, 0, 0));
  }

  void Run(std::wstring_view owner) {
    session = Random();
    auto title = std::wstring(owner) +
        L"   |   B: banner    H: history    W: withdraw    Esc: exit";
    window = Open(L"Lalia.ToastProbe43", title.c_str(), Window, nullptr);
    relay = Open(kRelay, session.c_str(), Receive, HWND_MESSAGE);
    {
      std::lock_guard guard(lock);
      destination = window;
    }
    auto factory = winrt::make_self<Factory>();
    check_hresult(CoRegisterClassObject(kClass, factory.as<IClassFactory>().get(),
                                        CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE,
                                        &cookie));
    Log("registered");
    try {
      notifier = ToastNotificationManager::CreateToastNotifier(kApp);
    } catch (...) {
      Log("FAIL-create", winrt::to_hresult());
      throw;
    }
    Log("notifier");
    CheckSetting();
    ShowWindow(window, SW_SHOW);
    Log(owner == L"A" ? "ready-A" : "ready-B");
    MSG msg;
    while (true) {
      int result = GetMessageW(&msg, nullptr, 0, 0);
      if (result == -1) winrt::throw_last_error();
      if (!result) return;
      if (msg.hwnd == window && msg.message == WM_KEYDOWN) {
        if (msg.lParam & (1 << 30)) continue;
        if (msg.wParam == VK_ESCAPE) return;
        if (msg.wParam == 'W') Withdraw();
        if (msg.wParam == 'B' || msg.wParam == 'H') Show(owner, msg.wParam == 'B');
      } else if (msg.hwnd == window && msg.message == WM_APP) {
        Dispatch();
      } else if (msg.hwnd == window && msg.message == WM_APP + 1) {
        bool focused = !IsIconic(window) && GetForegroundWindow() == window &&
                       GetFocus() == window;
        Log(focused ? "focused" : "unfocused", number);
      } else {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
      }
    }
  }
};
}  // namespace

int wmain(int argc, wchar_t** argv) {
  if (argc != 2) return 2;
  std::wstring_view command = argv[1];
  bool run = command == L"A" || command == L"B";
  if (!run && command != L"setup" && command != L"remove") return 2;
  std::setvbuf(stdout, nullptr, _IONBF, 0);
  if (FAILED(OleInitialize(nullptr))) return 1;
  HRESULT apartment = RoInitialize(RO_INIT_SINGLETHREADED);
  int status = 0;
  try {
    check_hresult(apartment);
    check_hresult(SetCurrentProcessExplicitAppUserModelID(kApp));
    if (command != L"remove") NoServer();
    Shortcut(command);
    if (run) Trial().Run(command);
    NoServer();
  } catch (...) {
    Log("FAIL", winrt::to_hresult());
    status = 1;
  }
  if (SUCCEEDED(apartment)) RoUninitialize();
  OleUninitialize();
  return status;
}
