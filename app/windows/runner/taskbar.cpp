#include "taskbar.h"

#include <shobjidl.h>

#include <string>

namespace {
// Draw at twice the usual overlay size. GDI text has no alpha, so use its
// coverage on black to blend white lettering onto a red disc.
HICON MakeMark(int count) {
  constexpr int side = 32;
  BITMAPINFO info{};
  info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
  info.bmiHeader.biWidth = side;
  info.bmiHeader.biHeight = -side;
  info.bmiHeader.biPlanes = 1;
  info.bmiHeader.biBitCount = 32;
  void* bits = nullptr;
  HBITMAP image = CreateDIBSection(nullptr, &info, DIB_RGB_COLORS, &bits,
                                   nullptr, 0);
  if (!image) return nullptr;
  HDC dc = CreateCompatibleDC(nullptr);
  HFONT font = CreateFontW(count > 9 ? -19 : -25, 0, 0, 0, FW_BOLD, FALSE,
                           FALSE, FALSE, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                           CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY,
                           DEFAULT_PITCH, L"Segoe UI");
  HICON icon = nullptr;
  if (dc && font) {
    SelectObject(dc, image);
    SelectObject(dc, font);
    PatBlt(dc, 0, 0, side, side, BLACKNESS);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, RGB(255, 255, 255));
    const auto text = count > 9 ? L"9+" : std::to_wstring(count);
    RECT rect{0, 0, side, side};
    DrawTextW(dc, text.c_str(), -1, &rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    GdiFlush();
    DeleteDC(dc);
    dc = nullptr;
    auto* pixels = static_cast<DWORD*>(bits);
    for (int y = 0; y < side; ++y) {
      for (int x = 0; x < side; ++x) {
        auto& pixel = pixels[y * side + x];
        const int dx = 2 * x + 1 - side, dy = 2 * y + 1 - side;
        const DWORD ink = pixel & 255;
        pixel = dx * dx + dy * dy > side * side
                    ? 0
                    : 0xff000000 | ((205 + 50 * ink / 255) << 16) |
                          ((24 + 231 * ink / 255) << 8) | (53 + 202 * ink / 255);
      }
    }
    const BYTE empty[side * side / 8]{};
    if (auto mask = CreateBitmap(side, side, 1, 1, empty)) {
      ICONINFO mark{TRUE, 0, 0, mask, image};
      icon = CreateIconIndirect(&mark);
      DeleteObject(mask);
    }
  }
  if (dc) DeleteDC(dc);
  if (font) DeleteObject(font);
  DeleteObject(image);
  return icon;
}
}  // namespace

void Taskbar::Set(HWND window, int count) {
  count_ = count;
  if (!ready_) return;
  ITaskbarList3* bar = nullptr;
  if (FAILED(CoCreateInstance(CLSID_TaskbarList, nullptr, CLSCTX_INPROC_SERVER,
                              IID_PPV_ARGS(&bar))))
    return;
  if (SUCCEEDED(bar->HrInit())) {
    auto icon = count ? MakeMark(count) : nullptr;
    const auto label =
        count ? L"Unread mentions and replies: " + std::to_wstring(count)
              : std::wstring();
    bar->SetOverlayIcon(window, icon, label.c_str());
    if (icon) DestroyIcon(icon);
  }
  bar->Release();
}

bool Taskbar::Created(HWND window, UINT message) {
  if (!created_ || message != created_) return false;
  ready_ = true;
  Set(window, count_);
  return true;
}
