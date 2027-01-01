#include "desktop_files.h"

#include <flutter_windows.h>

#include <functional>
#include <thread>

#include "desktop_data.h"

namespace {

using flutter::EncodableList;
using flutter::EncodableValue;

// Empty if |text| holds half a character; the app then refuses the name.
EncodableValue Text(const std::wstring& text) {
  const int from = static_cast<int>(text.size());
  const int size =
      WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text.data(), from,
                          nullptr, 0, nullptr, nullptr);
  std::string bytes(size, '\0');
  WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text.data(), from,
                      bytes.data(), size, nullptr, nullptr);
  return EncodableValue(bytes);
}

EncodableValue Paths(const std::vector<std::wstring>& files) {
  EncodableList paths;
  for (const auto& path : files) {
    paths.push_back(Text(path));
  }
  return EncodableValue(paths);
}

// A list for each: its name, and its bytes or why there are none.
EncodableValue Loose(LooseFiles loose) {
  EncodableList files;
  for (auto& file : loose.files) {
    files.push_back(EncodableValue(EncodableList{
        Text(file.name), file.problem
                             ? EncodableValue(file.problem)
                             : EncodableValue(std::move(file.bytes))}));
  }
  return EncodableValue(files);
}

using Done = std::function<void(EncodableValue)>;

// What a thread has read, on its way back to the thread of the window.
struct Read {
  LooseFiles loose;
  Done done;
};

constexpr UINT kRead = WM_APP;

LRESULT CALLBACK Receive(HWND window, UINT message, WPARAM w, LPARAM l) {
  if (message != kRead) return DefWindowProcW(window, message, w, l);
  std::unique_ptr<Read> read(reinterpret_cast<Read*>(l));
  read->done(Loose(std::move(read->loose)));
  return 0;
}

// Gives what |data| has that is no file to |done|, on this thread. Only the
// taking happens now, so a slow program does not hold up the window for long.
void ReadLoose(IDataObject* data, HWND receiver, Done done) {
  auto read = std::make_unique<Read>(Read{TakeLoose(data), std::move(done)});
  bool wait = false;
  for (const auto& file : read->loose.files) wait = wait || file.stream;
  if (!wait) {
    read->done(Loose(std::move(read->loose)));
    return;
  }
  std::thread([receiver, read = std::move(read)]() mutable {
    ReadStreams(&read->loose);
    // Without the window nobody is waiting any more.
    if (PostMessageW(receiver, kRead, 0,
                     reinterpret_cast<LPARAM>(read.get()))) {
      read.release();
    }
  }).detach();
}

}  // namespace

DesktopFiles::DesktopFiles(flutter::BinaryMessenger* messenger, HWND view)
    : channel_(DesktopPath(messenger)), view_(view) {
  WNDCLASSW receiver = {};
  receiver.lpfnWndProc = Receive;
  receiver.hInstance = GetModuleHandleW(nullptr);
  receiver.lpszClassName = L"LALIA_FILES";
  RegisterClassW(&receiver);
  receiver_ = CreateWindowW(receiver.lpszClassName, L"", 0, 0, 0, 0, 0,
                            HWND_MESSAGE, nullptr, receiver.hInstance, nullptr);
  channel_.SetMethodCallHandler([this](const auto& call, auto result) {
    const bool files = call.method_name() == "clipboardFiles";
    if (!files && call.method_name() != "clipboardPicture") {
      result->NotImplemented();
      return;
    }
    IDataObject* data = nullptr;
    const HRESULT opened = OleGetClipboard(&data);
    if (opened != S_OK) {
      result->Error(opened == CLIPBRD_E_CANT_OPEN ? "clipboard_busy"
                                                  : "clipboard");
      return;
    }
    if (files) {
      FileReadStatus status;
      const auto paths = ReadClipboardFiles(data, status);
      if (status.busy()) {
        result->Error("clipboard_busy");
      } else if (paths) {
        result->Success(Paths(*paths));
      } else {
        result->Success();
      }
    } else if (!HasPicture(data)) {
      result->Success();
    } else {
      // A function that can be copied cannot own it alone.
      std::shared_ptr<flutter::MethodResult<>> answer = std::move(result);
      ReadLoose(data, receiver_,
                [answer](EncodableValue value) { answer->Success(value); });
    }
    data->Release();
  });
  RegisterDragDrop(view_, this);
}

DesktopFiles::~DesktopFiles() {
  RevokeDragDrop(view_);
  channel_.SetMethodCallHandler(nullptr);
  DestroyWindow(receiver_);
}

HRESULT DesktopFiles::QueryInterface(REFIID id, void** object) {
  if (id != IID_IUnknown && id != IID_IDropTarget) {
    *object = nullptr;
    return E_NOINTERFACE;
  }
  *object = static_cast<IDropTarget*>(this);
  return S_OK;
}

HRESULT DesktopFiles::DragEnter(IDataObject* data, DWORD keys, POINTL at,
                                DWORD* effect) {
  wanted_ = HasFiles(data) || HasPicture(data);
  return DragOver(keys, at, effect);
}

HRESULT DesktopFiles::DragOver(DWORD, POINTL, DWORD* effect) {
  // Copy only: nothing of the other program is moved away.
  *effect = wanted_ ? *effect & DROPEFFECT_COPY : DROPEFFECT_NONE;
  return S_OK;
}

HRESULT DesktopFiles::Drop(IDataObject* data, DWORD keys, POINTL at,
                           DWORD* effect) {
  DragEnter(data, keys, at, effect);
  if (*effect == DROPEFFECT_NONE) return S_OK;
  POINT point = {at.x, at.y};
  ScreenToClient(view_, &point);
  // Flutter counts in points of 96 to the inch.
  const double scale = FlutterDesktopGetDpiForHWND(view_) / 96.0;
  const auto drop = [this, x = point.x / scale,
                     y = point.y / scale](EncodableValue what) {
    channel_.InvokeMethod(
        "drop", std::make_unique<EncodableValue>(
                    EncodableList{EncodableValue(x), EncodableValue(y), what}));
  };
  if (HasFiles(data)) {
    drop(Paths(ReadFiles(data)));
  } else {
    ReadLoose(data, receiver_, drop);
  }
  return S_OK;
}
