#ifndef RUNNER_DESKTOP_FILES_H_
#define RUNNER_DESKTOP_FILES_H_

#include <flutter/binary_messenger.h>
#include <flutter/encodable_value.h>
#include <flutter/method_channel.h>
#include <flutter/standard_method_codec.h>
#include <windows.h>
#include <ole2.h>
#include <time.h>

#include <memory>

inline flutter::MethodChannel<> DesktopPath(
    flutter::BinaryMessenger* messenger) {
  return flutter::MethodChannel<>(messenger, "lalia/path",
                                  &flutter::StandardMethodCodec::GetInstance());
}

// Broadcast to top-level windows only. Never defer a send past teardown.
inline void ObserveTimeChange(UINT message, flutter::MethodChannel<>* path,
                              void (*reload)() = _tzset) {
  if (message != WM_TIMECHANGE || !path) return;
  reload();
  path->InvokeMethod("timeZoneChanged", nullptr);
}

// Files and pictures from the clipboard and dropped on the window, behind the
// channel that the Linux runner has too (lib/ui/desktop_files.dart).
class DesktopFiles : public IDropTarget {
 public:
  // |view| shows Flutter. OLE must be initialized.
  DesktopFiles(flutter::BinaryMessenger* messenger, HWND view);
  virtual ~DesktopFiles();

  DesktopFiles(const DesktopFiles&) = delete;
  DesktopFiles& operator=(const DesktopFiles&) = delete;

  flutter::MethodChannel<>* path() { return &channel_; }

  // IDropTarget. The window owns this object, so nothing is counted: OLE
  // lets go of it when the destructor revokes it.
  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** object) override;
  ULONG STDMETHODCALLTYPE AddRef() override { return 1; }
  ULONG STDMETHODCALLTYPE Release() override { return 1; }
  HRESULT STDMETHODCALLTYPE DragEnter(IDataObject* data, DWORD keys, POINTL at,
                                      DWORD* effect) override;
  HRESULT STDMETHODCALLTYPE DragOver(DWORD keys, POINTL at,
                                     DWORD* effect) override;
  HRESULT STDMETHODCALLTYPE DragLeave() override { return S_OK; }
  HRESULT STDMETHODCALLTYPE Drop(IDataObject* data, DWORD keys, POINTL at,
                                 DWORD* effect) override;

 private:
  flutter::MethodChannel<> channel_;
  HWND view_;
  // Gets what other threads have read. Nobody sees it.
  HWND receiver_ = nullptr;
  bool wanted_ = false;
};

#endif  // RUNNER_DESKTOP_FILES_H_
