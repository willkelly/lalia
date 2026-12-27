// In an isolated desktop: picker-probe control, then picker-probe > picker.log.
// Click each button once. Cancel by hand or choose "Lalia sample" as labelled.
// Only control captures pixels. It creates its own window in this process.
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <roapi.h>
#include <shobjidl.h>
#include <windows.graphics.capture.h>
#include <wrl.h>
#include <wrl/wrappers/corewrappers.h>

#include <cstdio>
#include <cwchar>
#include <memory>
#include <string>

void CaptureControl();

namespace {
using namespace ABI::Windows::Graphics::Capture;
using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Wrappers::Event;
using Microsoft::WRL::Wrappers::HStringReference;
using Operation = ABI::Windows::Foundation::IAsyncOperation<GraphicsCaptureItem*>;
using Completed = ABI::Windows::Foundation::IAsyncOperationCompletedHandler<GraphicsCaptureItem*>;

void check(HRESULT hr, const char* stage) {
  if (FAILED(hr)) {
    std::printf("%s HRESULT=0x%08lx\n", stage, hr);
    throw hr;
  }
}

void control() {
  DISPLAY_DEVICEW display{sizeof(display)};
  for (DWORD i = 0; EnumDisplayDevicesW(nullptr, i, &display, 0); ++i)
    if (display.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP)
      std::printf("display: %ls\n", display.DeviceString);
  ComPtr<IGraphicsCaptureSessionStatics> session;
  HRESULT hr = RoGetActivationFactory(
      HStringReference(L"Windows.Graphics.Capture.GraphicsCaptureSession").Get(),
      IID_PPV_ARGS(&session));
  boolean supported = false;
  if (SUCCEEDED(hr)) hr = session->IsSupported(&supported);
  std::printf("IsSupported HRESULT=0x%08lx value=%d\n", hr, supported);
  CaptureControl();
}

// Keep both the parent and the helper responsive while the dialog is up.
void pump(HANDLE handle) {
  for (;;) {
    const DWORD result = MsgWaitForMultipleObjectsEx(1, &handle, INFINITE,
                                                      QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    if (result == WAIT_OBJECT_0) return;
    if (result == WAIT_FAILED) throw HRESULT_FROM_WIN32(GetLastError());
    MSG msg{};
    if (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
      if (msg.message == WM_QUIT) throw E_ABORT;
      TranslateMessage(&msg);
      DispatchMessageW(&msg);
    }
  }
}

void pick(HWND owner) {
  ComPtr<IInspectable> object;
  check(RoActivateInstance(
            HStringReference(L"Windows.Graphics.Capture.GraphicsCapturePicker").Get(),
            &object), "activate");
  ComPtr<IInitializeWithWindow> init;
  check(object.As(&init), "IInitializeWithWindow");
  check(init->Initialize(owner), "Initialize");
  ComPtr<IGraphicsCapturePicker> picker;
  check(object.As(&picker), "IGraphicsCapturePicker");
  ComPtr<Operation> op;
  const auto start = GetTickCount64();
  HRESULT hr = picker->PickSingleItemAsync(&op);
  std::printf("PickSingleItemAsync HRESULT=0x%08lx ms=%llu\n", hr, GetTickCount64() - start);
  check(hr, "start");

  auto ready = std::make_shared<Event>(CreateEventW(nullptr, TRUE, FALSE, nullptr));
  if (!ready->Get()) throw HRESULT_FROM_WIN32(GetLastError());
  auto done = Callback<Completed>([ready](Operation*, auto) -> HRESULT {
    return SetEvent(ready->Get()) ? S_OK : HRESULT_FROM_WIN32(GetLastError());
  });
  check(op->put_Completed(done.Get()), "put_Completed");
  pump(ready->Get());
  ComPtr<IGraphicsCaptureItem> item;
  hr = op->GetResults(&item);
  std::printf("GetResults HRESULT=0x%08lx %s ms=%llu\n", hr,
              item ? "item" : "null", GetTickCount64() - start);
  // No use of the chosen item, even to read its name.
}

void child(wchar_t which, const wchar_t* number) {
  HWND owner;
  if (which == L'C') {
    owner = reinterpret_cast<HWND>(std::wcstoull(number, nullptr, 10));
    if (!IsWindow(owner) || !IsWindowVisible(owner) || GetAncestor(owner, GA_ROOT) != owner)
      throw E_INVALIDARG;
  } else {
    const bool visible = which == L'D';
    owner = CreateWindowExW(0, L"STATIC", L"Lalia",
                            visible ? WS_OVERLAPPEDWINDOW | WS_VISIBLE : WS_OVERLAPPED,
                            CW_USEDEFAULT, CW_USEDEFAULT, visible ? 280 : CW_USEDEFAULT,
                            visible ? 120 : CW_USEDEFAULT, nullptr, nullptr, nullptr, nullptr);
    if (!owner) throw HRESULT_FROM_WIN32(GetLastError());
  }
  std::printf("owner visible=%d foreground=%d\n", IsWindowVisible(owner),
              GetForegroundWindow() == owner);
  pick(owner);
  if (which != L'C') DestroyWindow(owner);
}

bool busy = false;
LRESULT CALLBACK window(HWND hwnd, UINT message, WPARAM key, LPARAM data) {
  if (message == WM_COMMAND && !busy && HIWORD(key) == BN_CLICKED &&
      LOWORD(key) >= 1 && LOWORD(key) <= 8) {
    busy = true;
    PostMessageW(hwnd, WM_APP, LOWORD(key) - 1, 0);
    return 0;
  }
  if (message == WM_CLOSE && busy) return 0;
  if (message == WM_DESTROY) PostQuitMessage(0);
  return DefWindowProcW(hwnd, message, key, data);
}

void launch(HWND hwnd, int button) {
  const wchar_t which = L'A' + button / 2;
  std::printf("%lc %s parent foreground=%d\n", which, button % 2 ? "choose" : "cancel",
              GetForegroundWindow() == hwnd);
  wchar_t exe[MAX_PATH];
  const DWORD n = GetModuleFileNameW(nullptr, exe, MAX_PATH);
  if (!n || n >= MAX_PATH) throw E_FAIL;
  std::wstring line = std::wstring(L"\"") + exe + L"\" child " + which + L" " +
                      std::to_wstring(which == L'C' ? reinterpret_cast<UINT_PTR>(hwnd) : 0);
  STARTUPINFOW startup{sizeof(startup)};
  startup.dwFlags = STARTF_USESTDHANDLES;
  startup.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
  startup.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
  startup.hStdError = GetStdHandle(STD_ERROR_HANDLE);
  PROCESS_INFORMATION process{};
  // Only this child can receive the grant, and it cannot race the grant.
  if (!CreateProcessW(exe, line.data(), nullptr, nullptr, TRUE, CREATE_SUSPENDED,
                      nullptr, nullptr, &startup, &process))
    throw HRESULT_FROM_WIN32(GetLastError());
  if (which != L'A') {
    const BOOL ok = AllowSetForegroundWindow(process.dwProcessId);
    std::printf("AllowSetForegroundWindow=%d error=%lu\n", ok, ok ? 0UL : GetLastError());
  }
  if (ResumeThread(process.hThread) == DWORD(-1)) {
    const HRESULT hr = HRESULT_FROM_WIN32(GetLastError());
    TerminateProcess(process.hProcess, 1);
    throw hr;
  }
  CloseHandle(process.hThread);
  pump(process.hProcess);
  DWORD code;
  if (!GetExitCodeProcess(process.hProcess, &code)) throw HRESULT_FROM_WIN32(GetLastError());
  CloseHandle(process.hProcess);
  std::printf("child exit=%lu\n", code);
}

void parent() {
  WNDCLASSW wc{};
  wc.lpszClassName = L"LaliaPickerProbe";
  wc.hInstance = GetModuleHandleW(nullptr);
  wc.lpfnWndProc = window;
  wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
  wc.hbrBackground = GetSysColorBrush(COLOR_WINDOW);
  if (!RegisterClassW(&wc)) throw HRESULT_FROM_WIN32(GetLastError());
  HWND sample = CreateWindowW(L"STATIC", L"Lalia sample", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                              450, 80, 320, 200, nullptr, nullptr, wc.hInstance, nullptr);
  if (!sample) throw HRESULT_FROM_WIN32(GetLastError());
  HWND hwnd = CreateWindowW(wc.lpszClassName, L"Lalia picker", WS_OVERLAPPEDWINDOW,
                            50, 80, 365, 265, nullptr, nullptr, wc.hInstance, nullptr);
  if (!hwnd) throw HRESULT_FROM_WIN32(GetLastError());
  for (int i = 0; i < 8; ++i) {
    std::wstring label(1, L'A' + i / 2);
    label += i % 2 ? L" Choose sample" : L" Cancel";
    if (!CreateWindowW(L"BUTTON", label.c_str(), WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON,
                       10 + i % 2 * 165, 10 + i / 2 * 50, 155, 40, hwnd,
                       reinterpret_cast<HMENU>(INT_PTR(i + 1)), wc.hInstance, nullptr))
      throw HRESULT_FROM_WIN32(GetLastError());
  }
  ShowWindow(hwnd, SW_SHOW);
  MSG msg{};
  while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
    if (msg.hwnd == hwnd && msg.message == WM_APP && busy) {
      launch(hwnd, static_cast<int>(msg.wParam));
      busy = false;
    } else {
      TranslateMessage(&msg);
      DispatchMessageW(&msg);
    }
  }
}
}  // namespace

int wmain(int argc, wchar_t** argv) {
  std::setvbuf(stdout, nullptr, _IONBF, 0);
  SetProcessDPIAware();
  const bool capture = argc == 2 && !std::wcscmp(argv[1], L"control");
  try {
    check(RoInitialize(capture ? RO_INIT_MULTITHREADED : RO_INIT_SINGLETHREADED), "RoInitialize");
    if (capture)
      control();
    else if (argc == 1)
      parent();
    else if (argc == 4 && !std::wcscmp(argv[1], L"child") && std::wcslen(argv[2]) == 1 &&
             std::wcschr(L"ABCD", argv[2][0]))
      child(argv[2][0], argv[3]);
    else
      throw E_INVALIDARG;
    RoUninitialize();
  } catch (HRESULT hr) {
    std::printf("exit HRESULT=0x%08lx\n", hr);
    return 1;
  }
}
