// Puts files and pictures on the clipboard as other programs do and sees what
// comes back. Also says when the window closes and when it asks. Not part of the app; doc/design/files.md 7 says how it is run.
#include "desktop_data.h"

#include "close_question.h"

#include <ole2.h>
#include <shlobj.h>

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <map>
#include <random>

namespace {

using Bytes = std::vector<uint8_t>;
int failures = 0;

void Check(bool ok, const char* what, unsigned draw) {
  if (ok) return;
  ++failures;
  printf("FAILED: %s, draw %u\n", what, draw);
}

HGLOBAL Global(const Bytes& bytes) {
  HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, bytes.size());
  memcpy(GlobalLock(memory), bytes.data(), bytes.size());
  GlobalUnlock(memory);
  return memory;
}

// Another program that lets things be dragged or copied.
class Source : public IDataObject {
 public:
  std::map<UINT, Bytes> memory;
  bool only_here = false;  // It offers a file that exists nowhere else.
  unsigned asked = 0;      // How often it had to hand over a content.

  HRESULT STDMETHODCALLTYPE GetData(FORMATETC* format,
                                    STGMEDIUM* medium) override {
    *medium = {};
    if (QueryGetData(format) != S_OK) return DV_E_FORMATETC;
    if (format->cfFormat != CF_HDROP) ++asked;
    if (format->cfFormat == Contents()) return E_FAIL;
    medium->tymed = TYMED_HGLOBAL;
    medium->hGlobal = Global(memory[format->cfFormat]);
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE QueryGetData(FORMATETC* format) override {
    if (format->cfFormat == Contents()) {
      return only_here && (format->tymed & TYMED_ISTREAM)
                 ? S_OK
                 : DV_E_FORMATETC;
    }
    return memory.count(format->cfFormat) && (format->tymed & TYMED_HGLOBAL)
               ? S_OK
               : DV_E_FORMATETC;
  }
  static UINT Contents() { return RegisterClipboardFormatW(CFSTR_FILECONTENTS); }

  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void**) override {
    return E_NOINTERFACE;
  }
  ULONG STDMETHODCALLTYPE AddRef() override { return 1; }
  ULONG STDMETHODCALLTYPE Release() override { return 1; }
  HRESULT STDMETHODCALLTYPE GetDataHere(FORMATETC*, STGMEDIUM*) override {
    return E_NOTIMPL;
  }
  HRESULT STDMETHODCALLTYPE GetCanonicalFormatEtc(FORMATETC*,
                                                  FORMATETC*) override {
    return E_NOTIMPL;
  }
  HRESULT STDMETHODCALLTYPE SetData(FORMATETC*, STGMEDIUM*, BOOL) override {
    return E_NOTIMPL;
  }
  HRESULT STDMETHODCALLTYPE EnumFormatEtc(DWORD, IEnumFORMATETC**) override {
    return E_NOTIMPL;
  }
  HRESULT STDMETHODCALLTYPE DAdvise(FORMATETC*, DWORD, IAdviseSink*,
                                    DWORD*) override {
    return E_NOTIMPL;
  }
  HRESULT STDMETHODCALLTYPE DUnadvise(DWORD) override { return E_NOTIMPL; }
  HRESULT STDMETHODCALLTYPE EnumDAdvise(IEnumSTATDATA**) override {
    return E_NOTIMPL;
  }
};

template <typename T>
void Add(Bytes* to, const T* from, size_t count) {
  const auto* first = reinterpret_cast<const uint8_t*>(from);
  to->insert(to->end(), first, first + count * sizeof(T));
}

Bytes DropFiles(const std::vector<std::wstring>& paths) {
  DROPFILES header = {};
  header.pFiles = sizeof(header);
  header.fWide = TRUE;
  Bytes bytes;
  Add(&bytes, &header, 1);
  for (const auto& path : paths) Add(&bytes, path.c_str(), path.size() + 1);
  Add(&bytes, L"", 1);
  return bytes;
}

void Set(UINT format, const Bytes& bytes) {
  SetClipboardData(format, Global(bytes));
}

}  // namespace

int main() {
  if (OleInitialize(nullptr) != S_OK) return 2;
  for (const std::string_view answer :
       {kCloseAnswer, std::string_view(R"([{"response":"cancel"}])"),
        std::string_view(R"(["error","\"exit\" failed",null,null])"),
        std::string_view()}) {
    CloseRule rule;
    Check(rule.may_close(), "the window closes while nobody can answer", 0);
    rule.Started();
    Check(!rule.may_close(), "Lalia is asked first", 0);
    rule.Answered(reinterpret_cast<const uint8_t*>(answer.data()),
                  answer.size());
    Check(rule.may_close() == (answer == kCloseAnswer),
          "only a yes closes the window", 0);
  }

  std::mt19937 random(20261223);
  auto pick = [&](unsigned from, unsigned to) {
    return from + random() % (to - from + 1);
  };
  const UINT png = RegisterClipboardFormatW(L"PNG");
  const bool wine =
      GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version");
  const unsigned draws = 300;
  for (unsigned draw = 0; draw < draws; ++draw) {
    Source source;
    // Paths of all lengths up to what Windows can name.
    std::vector<std::wstring> paths;
    for (unsigned i = pick(0, 4); i > 0; --i) {
      std::wstring path = L"C:";
      for (unsigned long left = pick(1, 100) == 1 ? 32000 : pick(1, 700);
           left > 0;) {
        const unsigned part = std::min<unsigned long>(left, pick(1, 200));
        path += L'\\' + std::wstring(part, L"aé写"[pick(0, 2)]);
        left -= part;
      }
      paths.push_back(path);
    }
    if (!paths.empty()) source.memory[CF_HDROP] = DropFiles(paths);

    // Kinds of what is no file.
    const bool dib = pick(0, 2) == 0;
    if (dib) {
      BITMAPINFOHEADER header = {sizeof(header), 1, 1, 1, 32, BI_RGB};
      Bytes bitmap;
      Add(&bitmap, &header, 1);
      bitmap.resize(bitmap.size() + 4);
      source.memory[CF_DIB] = bitmap;
    }
    const bool has_png = pick(0, 2) == 0;
    if (has_png) source.memory[png] = Bytes(pick(1, 5000), 'p');
    source.only_here = pick(0, 2) == 0;
    const bool picture = dib || has_png || source.only_here;

    Check(HasFiles(&source) == !paths.empty(), "files are seen", draw);
    Check(ReadFiles(&source) == paths, "paths come back whole", draw);
    Check(HasPicture(&source) == picture, "a picture is seen", draw);
    Check(source.asked == 0, "no content is asked for", draw);

    // The same through the clipboard, where Windows stands in between.
    if (draw % 10 == 0 && OpenClipboard(nullptr)) {
      EmptyClipboard();
      for (const auto& [format, bytes] : source.memory) Set(format, bytes);
      CloseClipboard();
      IDataObject* data = nullptr;
      Check(OleGetClipboard(&data) == S_OK, "the clipboard opens", draw);
      if (data) {
        Check(ReadFiles(data) == paths, "paths from the clipboard", draw);
        // Wine never hands over a bitmap this way.
        if (!wine || has_png || !dib) {
          Check(HasPicture(data) == (dib || has_png),
                "a picture on the clipboard", draw);
        }
        data->Release();
      }
    }
  }
  OleUninitialize();
  printf("%s: %u draws, %d failures%s\n", failures ? "RED" : "GREEN", draws,
         failures, wine ? ", bitmaps from the clipboard NOT CHECKED (Wine)" : "");
  return failures ? 1 : 0;
}
