#include "desktop_data.h"

#include <ole2.h>
#include <shellapi.h>
#include <shlobj.h>

namespace {

FORMATETC Format(UINT format, DWORD medium, LONG index = -1) {
  return {static_cast<CLIPFORMAT>(format), nullptr, DVASPECT_CONTENT, index,
          medium};
}

FORMATETC Files() { return Format(CF_HDROP, TYMED_HGLOBAL); }
FORMATETC Contents() {
  return Format(RegisterClipboardFormatW(CFSTR_FILECONTENTS),
                TYMED_HGLOBAL | TYMED_ISTREAM, 0);
}
FORMATETC Png() {
  return Format(RegisterClipboardFormatW(L"PNG"), TYMED_HGLOBAL);
}
FORMATETC Bitmap() { return Format(CF_DIB, TYMED_HGLOBAL); }

bool Has(IDataObject* data, FORMATETC format) {
  return data->QueryGetData(&format) == S_OK;
}

}  // namespace

bool HasFiles(IDataObject* data) { return Has(data, Files()); }

bool HasPicture(IDataObject* data) {
  return Has(data, Contents()) || Has(data, Png()) || Has(data, Bitmap());
}

std::vector<std::wstring> ReadFiles(IDataObject* data) {
  std::vector<std::wstring> paths;
  auto format = Files();
  STGMEDIUM medium = {};
  if (data->GetData(&format, &medium) != S_OK) return paths;
  auto drop = static_cast<HDROP>(medium.hGlobal);
  const UINT count = DragQueryFileW(drop, 0xFFFFFFFF, nullptr, 0);
  for (UINT i = 0; i < count; ++i) {
    // Without the end sign, which needs room of its own.
    const UINT length = DragQueryFileW(drop, i, nullptr, 0);
    std::wstring path(length + 1, L'\0');
    path.resize(DragQueryFileW(drop, i, path.data(), length + 1));
    paths.push_back(std::move(path));
  }
  ReleaseStgMedium(&medium);
  return paths;
}
