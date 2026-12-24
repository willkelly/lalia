#include "desktop_files.h"

#include <flutter/standard_method_codec.h>
#include <flutter_windows.h>

#include "desktop_data.h"

namespace {

using flutter::EncodableList;
using flutter::EncodableValue;

// Empty if |text| holds half a character; the app then refuses the name.
EncodableValue Text(const std::wstring& text) {
  const int from = static_cast<int>(text.size());
  const int size = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS,
                                       text.data(), from, nullptr, 0, nullptr,
                                       nullptr);
  std::string bytes(size, '\0');
  WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text.data(), from,
                      bytes.data(), size, nullptr, nullptr);
  return EncodableValue(bytes);
}

EncodableValue Paths(IDataObject* data) {
  EncodableList paths;
  for (const auto& path : ReadFiles(data)) {
    paths.push_back(Text(path));
  }
  return EncodableValue(paths);
}

}  // namespace

DesktopFiles::DesktopFiles(flutter::BinaryMessenger* messenger, HWND view)
    : channel_(messenger, "lalia/path",
               &flutter::StandardMethodCodec::GetInstance()),
      view_(view) {
  channel_.SetMethodCallHandler([](const auto& call, auto result) {
    const bool files = call.method_name() == "clipboardFiles";
    if (!files && call.method_name() != "clipboardPicture") {
      result->NotImplemented();
      return;
    }
    IDataObject* data = nullptr;
    if (OleGetClipboard(&data) != S_OK) {
      result->Error("clipboard");
      return;
    }
    if (files ? HasFiles(data) : HasPicture(data)) {
      result->Success(files ? Paths(data) : EncodableValue(true));
    } else {
      result->Success();
    }
    data->Release();
  });
  RegisterDragDrop(view_, this);
}

DesktopFiles::~DesktopFiles() {
  RevokeDragDrop(view_);
  channel_.SetMethodCallHandler(nullptr);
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
  channel_.InvokeMethod(
      "drop", std::make_unique<EncodableValue>(EncodableList{
                  EncodableValue(point.x / scale),
                  EncodableValue(point.y / scale),
                  HasFiles(data) ? Paths(data) : EncodableValue(true)}));
  return S_OK;
}
