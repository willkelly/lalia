// A program that offers one thing by copying and by dragging, as Explorer or a
// browser does. For tool/desktop-files.py; see gtk-source.c for Linux.
// files-source COPY|DRAG KIND=FILE...
// KIND is file for the file itself, or png, dib or text for what is in it.
// "screen=" copies a picture of the screen, as the key for it does.
#include <windows.h>

#include <ole2.h>
#include <shlobj.h>

#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>

namespace {

void Check(bool good, const char* what) {
  if (good) return;
  std::printf("FAILED: %s, error %lu\n", what, GetLastError());
  std::exit(1);
}

void Offer(UINT format, const void* bytes, size_t size) {
  HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, size);
  Check(memory, "memory");
  std::memcpy(GlobalLock(memory), bytes, size);
  GlobalUnlock(memory);
  Check(SetClipboardData(format, memory), "offer");
}

void OfferFile(const std::wstring& path) {
  DROPFILES head = {};
  head.pFiles = sizeof(head);
  head.fWide = TRUE;
  std::string bytes(reinterpret_cast<const char*>(&head), sizeof(head));
  // One end sign for the path and one for the list.
  bytes.append(reinterpret_cast<const char*>(path.c_str()),
               (path.size() + 1) * sizeof(wchar_t));
  bytes.append(sizeof(wchar_t), '\0');
  Offer(CF_HDROP, bytes.data(), bytes.size());
}

void OfferScreen() {
  const int width = GetSystemMetrics(SM_CXSCREEN);
  const int height = GetSystemMetrics(SM_CYSCREEN);
  HDC screen = GetDC(nullptr);
  HDC memory = CreateCompatibleDC(screen);
  HBITMAP bitmap = CreateCompatibleBitmap(screen, width, height);
  HGDIOBJ before = SelectObject(memory, bitmap);
  Check(BitBlt(memory, 0, 0, width, height, screen, 0, 0, SRCCOPY), "screen");
  SelectObject(memory, before);
  DeleteDC(memory);
  ReleaseDC(nullptr, screen);
  Check(SetClipboardData(CF_BITMAP, bitmap), "offer");
}

LRESULT CALLBACK Handle(HWND window, UINT message, WPARAM w, LPARAM l) {
  if (message != WM_LBUTTONDOWN) return DefWindowProcW(window, message, w, l);
  // What is dragged is what was copied.
  IDataObject* data = nullptr;
  Check(OleGetClipboard(&data) == S_OK, "object");
  DWORD effect = 0;
  const HRESULT result =
      SHDoDragDrop(window, data, nullptr, DROPEFFECT_COPY, &effect);
  std::printf("dragged %lx, taken %lu\n", result, effect);
  PostQuitMessage(0);
  return 0;
}

}  // namespace

int wmain(int count, wchar_t** words) {
  Check(count > 2 && OleInitialize(nullptr) == S_OK, "start");
  WNDCLASSW kind = {};
  kind.lpfnWndProc = Handle;
  kind.hInstance = GetModuleHandleW(nullptr);
  kind.lpszClassName = L"SOURCE";
  RegisterClassW(&kind);
  HWND window =
      CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                      kind.lpszClassName, L"", WS_POPUP, 0, 0, 100, 100,
                      nullptr, nullptr, kind.hInstance, nullptr);
  Check(window, "window");
  Check(OpenClipboard(window) && EmptyClipboard(), "clipboard");
  for (int i = 2; i < count; ++i) {
    const std::wstring word = words[i];
    const auto end = word.find(L'=');
    const std::wstring name = word.substr(0, end), path = word.substr(end + 1);
    if (name == L"screen") {
      OfferScreen();
      continue;
    }
    if (name == L"file") {
      OfferFile(path);
      continue;
    }
    std::ifstream file(path.c_str(), std::ios::binary);
    Check(file.good(), "file");
    const std::string bytes((std::istreambuf_iterator<char>(file)), {});
    if (name == L"text") {
      const std::wstring text(bytes.begin(), bytes.end());
      Offer(CF_UNICODETEXT, text.c_str(), (text.size() + 1) * sizeof(wchar_t));
    } else {
      Offer(name == L"dib" ? CF_DIB : RegisterClipboardFormatW(L"PNG"),
            bytes.data(), bytes.size());
    }
  }
  Check(CloseClipboard(), "clipboard");
  std::puts("offered");
  std::fflush(stdout);
  if (std::wstring(words[1]) == L"COPY") return 0;
  ShowWindow(window, SW_SHOWNOACTIVATE);
  MSG message;
  while (GetMessageW(&message, nullptr, 0, 0) > 0) DispatchMessageW(&message);
  return 0;
}
