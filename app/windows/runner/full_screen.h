#ifndef RUNNER_FULL_SCREEN_H_
#define RUNNER_FULL_SCREEN_H_

#include <windows.h>

#include <optional>

// The window for the large view. Stay on the monitor the person used.
// WINDOWPLACEMENT remembers the normal rectangle even when maximized.
class FullScreen {
 public:
  // Return whether we were already in full screen. On failure Flutter
  // can still show the large view inside the ordinary window.
  std::optional<bool> Set(HWND window, bool wanted) {
    if (wanted == active_) return active_;
    if (!wanted) {
      if (!Restore(window)) return std::nullopt;
      return true;
    }

    before_.length = sizeof(before_);
    if (!IsWindowVisible(window) || IsIconic(window) ||
        !GetWindowPlacement(window, &before_)) {
      return std::nullopt;
    }
    const LONG_PTR style = GetWindowLongPtr(window, GWL_STYLE);
    frame_ = style & WS_OVERLAPPEDWINDOW;
    if (!frame_ || !Style(window, style & ~frame_)) {
      return std::nullopt;
    }
    active_ = true;
    if (Fit(window, MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST))) {
      return false;
    }
    Restore(window);
    return std::nullopt;
  }

  // A monitor may change size or go away. For a DPI change Windows
  // supplies the new location, but its suggested size includes a frame.
  bool Resized(HWND window, UINT message, LPARAM data) const {
    if (!active_ || IsIconic(window)) return false;
    if (message == WM_DPICHANGED) {
      return Fit(window, MonitorFromRect(reinterpret_cast<const RECT*>(data),
                                         MONITOR_DEFAULTTONEAREST));
    }
    if (message == WM_DISPLAYCHANGE) {
      Fit(window, MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST));
    }
    return false;
  }

 private:
  static constexpr UINT kFlags =
      SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE;

  static bool Style(HWND window, LONG_PTR style) {
    // A hidden borderless window can have zero as the previous style.
    SetLastError(ERROR_SUCCESS);
    return SetWindowLongPtr(window, GWL_STYLE, style) != 0 ||
           GetLastError() == ERROR_SUCCESS;
  }

  static bool Fit(HWND window, HMONITOR monitor) {
    MONITORINFO info{};
    info.cbSize = sizeof(info);
    if (!GetMonitorInfo(monitor, &info)) return false;
    const RECT& r = info.rcMonitor;
    return SetWindowPos(window, nullptr, r.left, r.top, r.right - r.left,
                        r.bottom - r.top, kFlags) != 0;
  }

  bool Restore(HWND window) {
    const LONG_PTR style = GetWindowLongPtr(window, GWL_STYLE);
    if (!Style(window, style | frame_)) return false;
    // SetWindowPlacement itself may cause another DPI change.
    active_ = false;
    WINDOWPLACEMENT placement = before_;
    // The stream may end during shutdown or while the app is minimized.
    if (!IsWindowVisible(window)) {
      placement.showCmd = SW_HIDE;
    } else if (IsIconic(window)) {
      if (placement.showCmd == SW_SHOWMAXIMIZED) {
        placement.flags |= WPF_RESTORETOMAXIMIZED;
      }
      placement.showCmd = SW_SHOWMINNOACTIVE;
    }
    const bool placed = SetWindowPlacement(window, &placement) != 0;
    return SetWindowPos(window, nullptr, 0, 0, 0, 0,
                        kFlags | SWP_NOMOVE | SWP_NOSIZE) && placed;
  }

  WINDOWPLACEMENT before_{};
  LONG_PTR frame_ = 0;
  bool active_ = false;
};

#endif  // RUNNER_FULL_SCREEN_H_
