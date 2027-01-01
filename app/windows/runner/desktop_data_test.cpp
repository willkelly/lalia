// Puts files and pictures on the clipboard as other programs do and reads
// them back. Also says when the window closes and when it asks.
// Not part of the app; doc/design/files.md 7 says how it is run.
#include "desktop_data.h"

#include "close_question.h"

#include <ole2.h>
#include <shlobj.h>

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <map>
#include <random>
#include <string>
#include <string_view>
#include <thread>

namespace {

using Bytes = std::vector<uint8_t>;
int failures = 0;

void Check(bool ok, const char* what, unsigned draw) {
  if (ok) return;
  ++failures;
  printf("FAILED: %s, draw %u\n", what, draw);
}

HGLOBAL Global(const Bytes& bytes, const char** operation = nullptr) {
  if (operation) *operation = "GlobalAlloc";
  HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, bytes.size());
  if (!memory || bytes.empty()) return memory;
  if (operation) *operation = "GlobalLock";
  void* to = GlobalLock(memory);
  if (!to) {
    const DWORD error = GetLastError();
    GlobalFree(memory);
    SetLastError(error);
    return nullptr;
  }
  // A cut list must not find its missing zeros in allocator padding.
  memset(to, 0xff, GlobalSize(memory));
  memcpy(to, bytes.data(), bytes.size());
  GlobalUnlock(memory);
  return memory;
}

// A file that only exists in the other program.
struct Only {
  std::wstring name;
  Bytes bytes;
  enum { kStream, kMemory, kBroken } how;
  uint64_t claim;  // The size that it is said to have, or 0.
};

// Another program that lets things be dragged or copied.
class Source : public IDataObject {
 public:
  std::map<UINT, Bytes> memory;
  std::vector<Only> only;

  HRESULT STDMETHODCALLTYPE GetData(FORMATETC* format,
                                    STGMEDIUM* medium) override {
    *medium = {};
    if (QueryGetData(format) != S_OK) return DV_E_FORMATETC;
    if (format->cfFormat == Contents()) {
      const Only& file = only[format->lindex];
      if (file.how == Only::kMemory) {
        medium->tymed = TYMED_HGLOBAL;
        medium->hGlobal = Global(file.bytes);
        return medium->hGlobal ? S_OK : E_OUTOFMEMORY;
      }
      medium->tymed = TYMED_ISTREAM;
      HGLOBAL block = Global(file.bytes);
      if (!block) return E_OUTOFMEMORY;
      HRESULT made = CreateStreamOnHGlobal(block, TRUE, &medium->pstm);
      if (FAILED(made)) {
        GlobalFree(block);
        return made;
      }
      ULARGE_INTEGER size;
      size.QuadPart = file.bytes.size();
      medium->pstm->SetSize(size);
      // Left at its end, as some programs do.
      medium->pstm->Seek({}, STREAM_SEEK_END, nullptr);
      return made;
    }
    medium->tymed = TYMED_HGLOBAL;
    medium->hGlobal = Global(memory[format->cfFormat]);
    return medium->hGlobal ? S_OK : E_OUTOFMEMORY;
  }
  HRESULT STDMETHODCALLTYPE QueryGetData(FORMATETC* format) override {
    if (format->cfFormat == Contents()) {
      return format->lindex >= 0 &&
                     format->lindex < static_cast<LONG>(only.size()) &&
                     only[format->lindex].how != Only::kBroken
                 ? S_OK
                 : DV_E_FORMATETC;
    }
    return memory.count(format->cfFormat) && (format->tymed & TYMED_HGLOBAL)
               ? S_OK
               : DV_E_FORMATETC;
  }
  static UINT Contents() {
    return RegisterClipboardFormatW(CFSTR_FILECONTENTS);
  }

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

// Reads the streams on another thread, as the app does, while this one goes
// on with its messages: the streams live here.
LooseFiles ReadAll(IDataObject* data, uint64_t limit) {
  auto loose = TakeLoose(data, limit);
  std::thread reader([&loose] { ReadStreams(&loose); });
  HANDLE done = reader.native_handle();
  while (MsgWaitForMultipleObjects(1, &done, FALSE, INFINITE, QS_ALLINPUT) ==
         WAIT_OBJECT_0 + 1) {
    MSG message;
    while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
      DispatchMessageW(&message);
    }
  }
  reader.join();
  return loose;
}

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

void CheckBrokenLists() {
  struct Refused : Source {
    bool busy_at_query = false;
    HRESULT result = CLIPBRD_E_CANT_OPEN;
    HRESULT STDMETHODCALLTYPE QueryGetData(FORMATETC* format) override {
      return busy_at_query ? CLIPBRD_E_CANT_OPEN : Source::QueryGetData(format);
    }
    HRESULT STDMETHODCALLTYPE GetData(FORMATETC*, STGMEDIUM* medium) override {
      *medium = {};
      return result;
    }
  } refused;
  refused.memory[CF_HDROP] = DropFiles({L"C:\\a"});
  FileReadStatus status;
  const auto paths = ReadClipboardFiles(&refused, status);
  Check(paths && paths->empty() && status.busy(),
        "clipboard busy after offering files", 0);
  refused.busy_at_query = true;
  Check(!ReadClipboardFiles(&refused, status) && status.busy(),
        "clipboard busy when asked about files", 0);
  refused.busy_at_query = false;
  refused.result = E_FAIL;
  const auto failed = ReadClipboardFiles(&refused, status);
  Check(failed && failed->empty() && !status.busy() && status.result == E_FAIL,
        "other read errors are not a busy clipboard", 0);
  refused.result = S_OK;
  Check(ReadFiles(&refused, &status).empty() && status.problem,
        "success without a file medium", 0);

  Source source;
  auto& block = source.memory[CF_HDROP];
  block = DropFiles({L"C:\\a", L"C:\\b"});
  block.resize(block.size() - sizeof(wchar_t));
  Check(ReadFiles(&source).empty(), "no end of list after two names", 0);
  block.resize(block.size() - sizeof(wchar_t));
  Check(ReadFiles(&source).empty(), "no end of second name", 0);
  block = DropFiles({L"C:\\a"});
  const DWORD offset = MAXDWORD;
  memcpy(block.data(), &offset, sizeof(offset));
  Check(ReadFiles(&source).empty(), "list starts beyond the block", 0);

  DROPFILES header = {};
  header.pFiles = sizeof(header);
  block.clear();
  Add(&block, &header, 1);
  const char names[] = "C:\\a\0C:\\b\0";
  Add(&block, names, sizeof(names));
  Check(ReadFiles(&source) == std::vector<std::wstring>{L"C:\\a", L"C:\\b"},
        "ANSI files come back whole too", 0);
}

constexpr wchar_t kLetters[] = L"a\u00e9\u5199";

struct Trial {
  unsigned draw;
  const std::vector<std::wstring>& paths;
  DWORD sequence = GetClipboardSequenceNumber();

  // Only describe our input. Even a successful read could be somebody
  // else's clipboard by the time we compare it.
  void Failure(const char* what, DWORD now) const {
    Check(false, what, draw);
    printf("  sequence=%lu->%lu synthetic paths=%zu\n", sequence, now,
           paths.size());
    for (const auto& path : paths) {
      const auto count = [&](wchar_t c) {
        return std::count(path.begin(), path.end(), c);
      };
      printf("  UTF-16 length=%zu components=%td", path.size(), count(L'\\'));
      for (wchar_t c : std::wstring_view(kLetters)) {
        printf(" U+%04X=%td", static_cast<unsigned>(c), count(c));
      }
      printf("\n");
    }
  }

  bool Win32(BOOL ok, const char* operation, UINT format = 0) const {
    if (ok) return true;
    const DWORD error = GetLastError();
    Failure(operation, GetClipboardSequenceNumber());
    printf("  format=%u GetLastError=%lu\n", format, error);
    return false;
  }

  bool Put(HWND owner, const Source& source, UINT descriptor) {
    if (!Win32(OpenClipboard(owner), "OpenClipboard")) return false;
    bool ok = Win32(EmptyClipboard(), "EmptyClipboard");
    for (const auto& [format, bytes] : source.memory) {
      if (!ok) break;
      if (format == descriptor) continue;
      const char* operation;
      HGLOBAL memory = Global(bytes, &operation);
      ok = Win32(memory != nullptr, operation, format);
      if (ok && !Win32(SetClipboardData(format, memory) != nullptr,
                       "SetClipboardData", format)) {
        GlobalFree(memory);  // Only success transfers ownership.
        ok = false;
      }
    }
    sequence = GetClipboardSequenceNumber();
    return Win32(CloseClipboard(), "CloseClipboard") && ok;
  }

  void Busy(const char* operation) const {
    DWORD holder = 0;
    GetWindowThreadProcessId(GetOpenClipboardWindow(), &holder);
    printf("REFUSED: %s, clipboard busy, draw %u, "
           "seen in process %lu (0 = unknown)\n",
           operation, draw, holder);
  }

  void CheckPaths(IDataObject* data, const char* what,
                  unsigned* busy = nullptr) const {
    FileReadStatus status;
    const auto got = ReadClipboardFiles(data, status);
    if (busy && status.busy() && (!got || got->empty())) {
      Busy(status.problem);
      ++*busy;
      return;
    }
    if (!status.busy() && (got ? *got == paths : paths.empty())) return;
    Failure(what, GetClipboardSequenceNumber());
    printf("  %s: CF_HDROP HRESULT=0x%08lx\n",
           status.problem ? status.problem : "different paths",
           static_cast<DWORD>(status.result));
    if (status.error) printf("  GetLastError=%lu\n", status.error);
  }
};

}  // namespace

int CheckPictureBuffers();

int main() {
  failures += CheckPictureBuffers();
  if (OleInitialize(nullptr) != S_OK) return 2;
  CheckBrokenLists();
  // EmptyClipboard gives ownership to the window passed to OpenClipboard.
  HWND owner = CreateWindowW(L"STATIC", L"", 0, 0, 0, 0, 0, HWND_MESSAGE,
                             nullptr, GetModuleHandleW(nullptr), nullptr);
  if (!owner) {
    const DWORD error = GetLastError();
    printf("FAILED: CreateWindowW GetLastError=%lu sequence=%lu\n", error,
           GetClipboardSequenceNumber());
    OleUninitialize();
    return 2;
  }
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
  const UINT descriptor = RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW);
  const bool wine =
      GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version");
  // Each change wakes the programs that watch the clipboard. While one of
  // them has it open, Windows refuses everybody else, and Lalia says so.
  unsigned busy = 0;
  const unsigned draws = 1000;
  for (unsigned draw = 0; draw < draws; ++draw) {
    Source source;
    // Paths of all lengths up to what Windows can name.
    std::vector<std::wstring> paths;
    for (unsigned i = pick(0, 4); i > 0; --i) {
      std::wstring path = L"C:";
      for (unsigned long left = pick(1, 100) == 1 ? 32000 : pick(1, 700);
           left > 0;) {
        const unsigned part = std::min<unsigned long>(left, pick(1, 200));
        path += L'\\' + std::wstring(part, kLetters[pick(0, 2)]);
        left -= part;
      }
      paths.push_back(path);
    }
    if (!paths.empty()) source.memory[CF_HDROP] = DropFiles(paths);

    // A bitmap: its kind of header, colors, and pixels that can be found.
    BITMAPINFOHEADER header = {};
    const bool newer = pick(0, 1);
    header.biSize = newer ? sizeof(BITMAPV5HEADER) : sizeof(header);
    const WORD depths[] = {1, 4, 8, 16, 24, 32};
    header.biBitCount = depths[pick(0, 5)];
    const bool masks = header.biBitCount == 16 || header.biBitCount == 32;
    header.biCompression = masks && pick(0, 1) ? BI_BITFIELDS : BI_RGB;
    header.biWidth = 2;
    header.biHeight = 1;
    header.biPlanes = 1;
    unsigned colors = header.biBitCount <= 8 ? 1u << header.biBitCount : 0;
    if (colors > 2 && pick(0, 1)) colors = header.biClrUsed = pick(2, colors);
    Bytes bitmap;
    Add(&bitmap, &header, 1);
    bitmap.resize(header.biSize +
                  (!newer && header.biCompression == BI_BITFIELDS ? 12 : 0) +
                  colors * 4);
    const uint8_t pixels[] = {'p', 'i', 'x', 'e', 'l', 's', '!', '!'};
    const size_t start = bitmap.size();
    Add(&bitmap, pixels, sizeof(pixels));
    const bool cut = pick(0, 9) == 0;  // A broken one, with its end missing.
    if (cut) bitmap.resize(pick(0, static_cast<unsigned>(start) - 1));
    const bool dib = pick(0, 1) && !bitmap.empty();
    if (dib) source.memory[CF_DIB] = bitmap;
    const Bytes encoded(pick(1, 5000), static_cast<uint8_t>(pick(0, 255)));
    const bool has_png = pick(0, 2) == 0;
    if (has_png) source.memory[png] = encoded;
    for (unsigned i = pick(0, 2)          ? 0
                      : pick(1, 100) == 1 ? 40
                                          : pick(1, 4);
         i > 0; --i) {
      Only file;
      file.name = std::wstring(pick(0, MAX_PATH - 1), L'n');
      file.how = pick(0, 4) == 0   ? Only::kBroken
                 : pick(0, 1) == 0 ? Only::kMemory
                                   : Only::kStream;
      // Memory only comes in blocks of 16.
      file.bytes =
          Bytes(16 * pick(1, 12000), static_cast<uint8_t>(pick(0, 255)));
      if (file.how == Only::kStream)
        file.bytes.resize(file.bytes.size() - pick(0, 16));
      const uint64_t claims[] = {0, file.bytes.size(), pick(1, 1000),
                                 pick(1, 400000)};
      file.claim = claims[pick(0, 3)];
      source.only.push_back(file);
    }
    const auto& only = source.only;
    if (!only.empty()) {
      FILEGROUPDESCRIPTORW first = {};
      first.cItems = static_cast<UINT>(only.size());
      Bytes bytes;
      Add(&bytes, &first.cItems, 1);
      for (const auto& file : only) {
        FILEDESCRIPTORW about = {};
        memcpy(about.cFileName, file.name.data(), file.name.size() * 2);
        if (file.claim) about.dwFlags = FD_FILESIZE;
        about.nFileSizeLow = static_cast<DWORD>(file.claim);
        Add(&bytes, &about, 1);
      }
      source.memory[descriptor] = bytes;
    }

    // What must come of them, by the table in the design.
    const uint64_t limit = pick(0, 1) ? 1u << 26 : pick(1, 200000);
    uint64_t left = limit;
    struct Expected {
      std::string problem;
      Bytes bytes;
      uint64_t counted = 0;
    };
    std::vector<Expected> expected(only.size());
    bool any = only.size() > 32;
    for (size_t i = 0; i < only.size() && only.size() <= 32; ++i) {
      const auto& file = only[i];
      auto& out = expected[i];
      uint64_t size = file.claim;
      if (size <= left && file.how != Only::kBroken) {
        if (!size || (file.how == Only::kMemory && size > file.bytes.size())) {
          size = file.bytes.size();
        }
      }
      if (size > left) {
        out.problem = "size";
      } else if (file.how == Only::kBroken) {
        out.problem = "read";
      } else {
        left -= out.counted = size;
        out.bytes = file.bytes;
        if (file.how == Only::kMemory) out.bytes.resize(size);
      }
      any = any || out.problem != "read";
    }
    for (size_t i = 0; i < only.size() && only.size() <= 32; ++i) {
      auto& out = expected[i];
      if (!out.problem.empty() || only[i].how != Only::kStream) continue;
      left += out.counted;
      if (out.bytes.size() > left) {
        out = {"size", {}, 0};
      } else {
        left -= out.bytes.size();
      }
    }

    Check(HasFiles(&source) == !paths.empty(), "files are seen", draw);
    Trial trial{draw, paths};
    trial.CheckPaths(&source, "paths come back whole");
    Check(HasPicture(&source) == (dib || has_png || !only.empty()),
          "a picture is seen", draw);
    const auto loose = ReadAll(&source, limit).files;
    uint64_t total = 0;
    for (const auto& file : loose) total += file.bytes.size();
    Check(total <= limit + 14, "no more than there is room for", draw);
    if (any) {
      bool same = loose.size() == std::min<size_t>(only.size(), 33);
      for (size_t i = 0; same && i < loose.size(); ++i) {
        const std::string problem = loose[i].problem ? loose[i].problem : "";
        same = loose[i].name == only[i].name &&
               (only.size() > 32 || (problem == expected[i].problem &&
                                     loose[i].bytes == expected[i].bytes));
      }
      Check(same, "files that only exist there", draw);
    } else if (has_png || dib) {
      const uint64_t size = has_png ? encoded.size() : bitmap.size();
      const bool picture = loose.size() == 1 && loose[0].name.empty();
      const Bytes got = picture ? loose[0].bytes : Bytes();
      if (size > limit) {
        Check(picture && loose[0].problem && got.empty(), "too large", draw);
      } else if (has_png) {
        // Memory may be a little longer than asked for.
        Check(size + 16 > limit ||
                  (got.size() >= size &&
                   std::equal(encoded.begin(), encoded.end(), got.begin())),
              "a PNG", draw);
      } else if (!cut) {
        DWORD at = 0;
        if (got.size() > 14) memcpy(&at, &got[10], 4);
        Check(size + 16 > limit ||
                  (got.size() > 14 && got[0] == 'B' && got[1] == 'M' &&
                   at + sizeof(pixels) <= got.size() &&
                   memcmp(&got[at], pixels, sizeof(pixels)) == 0),
              "the pixels of a bitmap", draw);
      } else {
        Check(got.empty(), "a broken bitmap is not made up", draw);
      }
    } else {
      Check(loose.size() == only.size() &&
                std::all_of(loose.begin(), loose.end(),
                            [](const auto& f) { return f.problem; }),
            "nothing is made up", draw);
    }

    // The same through the clipboard, where Windows stands in between.
    if (draw % 10 == 0 && trial.Put(owner, source, descriptor)) {
      IDataObject* data = nullptr;
      const HRESULT opened = OleGetClipboard(&data);
      if (opened == CLIPBRD_E_CANT_OPEN) {
        trial.Busy("OleGetClipboard");
        ++busy;
      } else if (opened != S_OK || !data) {
        trial.Failure("OleGetClipboard", GetClipboardSequenceNumber());
        printf("  HRESULT=0x%08lx\n", static_cast<DWORD>(opened));
      } else {
        trial.CheckPaths(data, "paths from the clipboard", &busy);
        // Wine never hands over a bitmap this way.
        if (!wine || has_png || !dib) {
          const auto files = ReadAll(data, 1u << 26).files;
          Check((!files.empty() && !files[0].bytes.empty()) ==
                    (has_png || (dib && !cut)),
                "a picture from the clipboard", draw);
        }
        data->Release();
      }
    }
  }
  Check(busy <= 5, "the clipboard is free in 95 of its 100 draws", draws);
  DestroyWindow(owner);
  OleUninitialize();
  printf("%s: %u draws, %d failures%s\n", failures ? "RED" : "GREEN", draws,
         failures,
         wine ? ", bitmaps from the clipboard NOT CHECKED (Wine)" : "");
  return failures ? 1 : 0;
}
