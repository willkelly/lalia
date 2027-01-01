#include "desktop_data.h"

#include <ole2.h>
#include <shlobj.h>

#include <algorithm>
#include <climits>
#include <cstring>
#include <string_view>
#include <type_traits>

namespace {

FORMATETC Format(UINT format, DWORD medium, LONG index = -1) {
  return {static_cast<CLIPFORMAT>(format), nullptr, DVASPECT_CONTENT, index,
          medium};
}

FORMATETC Files() { return Format(CF_HDROP, TYMED_HGLOBAL); }
FORMATETC Descriptor() {
  return Format(RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW), TYMED_HGLOBAL);
}
FORMATETC Contents(LONG index) {
  return Format(RegisterClipboardFormatW(CFSTR_FILECONTENTS),
                TYMED_HGLOBAL | TYMED_ISTREAM, index);
}
FORMATETC Png() {
  return Format(RegisterClipboardFormatW(L"PNG"), TYMED_HGLOBAL);
}
FORMATETC Bitmap() { return Format(CF_DIB, TYMED_HGLOBAL); }

bool Has(IDataObject* data, FORMATETC format) {
  return data->QueryGetData(&format) == S_OK;
}

// Walk the one block we were given. A complete first name is no evidence
// that the rest fit. The list needs a second zero, within the block.
template <typename Char>
FileReadStatus Names(std::basic_string_view<Char> names,
                     std::vector<std::wstring>* paths) {
  while (!names.empty() && names.front()) {
    const size_t end = names.find(Char{});
    if (end == names.npos || end > INT_MAX)
      return {"missing or overlong DROPFILES name"};
    if constexpr (std::is_same_v<Char, wchar_t>) {
      paths->emplace_back(names.data(), end);
    } else {
      // An ANSI name takes at most one UTF-16 unit per byte.
      std::wstring path(end, L'\0');
      const int length = static_cast<int>(end);
      const int written = MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS,
                                              names.data(), length,
                                              path.data(), length);
      if (!written) return {"MultiByteToWideChar", GetLastError()};
      path.resize(written);
      paths->push_back(std::move(path));
    }
    names.remove_prefix(end + 1);
  }
  if (paths->empty() || names.empty())
    return {"empty or unterminated DROPFILES list"};
  return {};
}

FileReadStatus DropFiles(const char* bytes, size_t room,
                         std::vector<std::wstring>* paths) {
  DROPFILES header;
  if (room < sizeof(header)) return {"short DROPFILES header"};
  memcpy(&header, bytes, sizeof(header));
  if (header.pFiles < sizeof(header) || header.pFiles >= room ||
      (header.fWide && header.pFiles % sizeof(wchar_t)))
    return {"invalid DROPFILES offset"};
  bytes += header.pFiles;
  room -= header.pFiles;
  if (!header.fWide) return Names(std::string_view(bytes, room), paths);
  return Names(std::wstring_view(reinterpret_cast<const wchar_t*>(bytes),
                                 room / sizeof(wchar_t)),
               paths);
}

// The memory that |data| holds in |format|, at most |limit| bytes of it.
// False if there is none. |size| is its length also when it is too long.
bool Memory(const STGMEDIUM& medium, uint64_t limit, uint64_t* size,
            std::vector<uint8_t>* bytes) {
  const void* from = GlobalLock(medium.hGlobal);
  if (!from) return false;
  // Memory comes in whole blocks, so a size that is known is better.
  const uint64_t room = GlobalSize(medium.hGlobal);
  *size = *size ? std::min(*size, room) : room;
  if (*size <= limit) {
    const auto* first = static_cast<const uint8_t*>(from);
    bytes->assign(first, first + *size);
  }
  GlobalUnlock(medium.hGlobal);
  return true;
}

// The same for a format that is always memory.
std::vector<uint8_t> Bytes(IDataObject* data, FORMATETC format, uint64_t limit,
                           uint64_t* size) {
  std::vector<uint8_t> bytes;
  STGMEDIUM medium = {};
  *size = 0;
  if (data->GetData(&format, &medium) != S_OK) return bytes;
  if (medium.tymed == TYMED_HGLOBAL) Memory(medium, limit, size, &bytes);
  ReleaseStgMedium(&medium);
  return bytes;
}

// Takes the contents of |file|, or hold of the stream that has them.
void TakeContents(IDataObject* data, LONG index, uint64_t* left,
                  LooseFile* file) {
  if (file->size > *left) {
    file->problem = "size";
    return;
  }
  file->problem = "read";
  auto format = Contents(index);
  STGMEDIUM medium = {};
  if (data->GetData(&format, &medium) != S_OK) return;
  if (medium.tymed == TYMED_HGLOBAL) {
    if (Memory(medium, *left, &file->size, &file->bytes)) {
      file->problem = file->size > *left ? "size" : nullptr;
    }
  } else if (medium.tymed == TYMED_ISTREAM) {
    STATSTG about = {};
    if (!file->size && medium.pstm->Stat(&about, STATFLAG_NONAME) == S_OK) {
      file->size = about.cbSize.QuadPart;
    }
    if (file->size > *left) {
      file->problem = "size";
    } else if (CoMarshalInterThreadInterfaceInStream(IID_IStream, medium.pstm,
                                                     &file->stream) == S_OK) {
      file->problem = nullptr;
    }
  }
  if (!file->problem) *left -= file->size;
  ReleaseStgMedium(&medium);
}

// A bitmap in memory lacks only the first 14 bytes of a file: its kind, its
// size, and where the pixels begin.
std::vector<uint8_t> BitmapFile(const std::vector<uint8_t>& bitmap) {
  BITMAPINFOHEADER header;
  if (bitmap.size() < sizeof(header)) return {};
  memcpy(&header, bitmap.data(), sizeof(header));
  uint64_t start = header.biSize;
  if (header.biSize == sizeof(header) && header.biCompression == BI_BITFIELDS) {
    start += 3 * sizeof(DWORD);
  }
  uint64_t colors = header.biClrUsed;
  if (colors == 0 && header.biBitCount <= 8) {
    colors = uint64_t{1} << header.biBitCount;
  }
  start += colors * sizeof(RGBQUAD);
  if (start > bitmap.size() || bitmap.size() > MAXDWORD - 14) return {};
  const DWORD numbers[] = {static_cast<DWORD>(bitmap.size() + 14), 0,
                           static_cast<DWORD>(start + 14)};
  std::vector<uint8_t> file = {'B', 'M'};
  const auto* first = reinterpret_cast<const uint8_t*>(numbers);
  file.insert(file.end(), first, first + sizeof(numbers));
  file.insert(file.end(), bitmap.begin(), bitmap.end());
  return file;
}

}  // namespace

bool HasFiles(IDataObject* data) { return Has(data, Files()); }

bool HasPicture(IDataObject* data) {
  return Has(data, Descriptor()) || Has(data, Png()) || Has(data, Bitmap());
}

std::vector<std::wstring> ReadFiles(IDataObject* data, FileReadStatus* status) {
  std::vector<std::wstring> paths;
  auto format = Files();
  STGMEDIUM medium = {};
  const HRESULT result = data->GetData(&format, &medium);
  FileReadStatus read;
  if (result != S_OK) {
    read = {"IDataObject::GetData", ERROR_SUCCESS, result};
  } else if (medium.tymed != TYMED_HGLOBAL || !medium.hGlobal) {
    read = {"invalid CF_HDROP medium"};
  } else if (const auto* bytes =
                 static_cast<const char*>(GlobalLock(medium.hGlobal))) {
    const size_t room = GlobalSize(medium.hGlobal);
    read = room ? DropFiles(bytes, room, &paths)
                : FileReadStatus{"GlobalSize", GetLastError()};
    GlobalUnlock(medium.hGlobal);
  } else {
    read = {"GlobalLock", GetLastError()};
  }
  if (status) *status = read;
  if (result == S_OK) ReleaseStgMedium(&medium);
  if (read.problem) return {};
  return paths;
}

std::optional<std::vector<std::wstring>> ReadClipboardFiles(
    IDataObject* data, FileReadStatus& status) {
  auto format = Files();
  const HRESULT offered = data->QueryGetData(&format);
  if (offered != S_OK) {
    status = {"IDataObject::QueryGetData", ERROR_SUCCESS, offered};
    return std::nullopt;
  }
  return ReadFiles(data, &status);
}

LooseFiles TakeLoose(IDataObject* data, uint64_t limit) {
  LooseFiles loose;
  loose.left = limit;
  uint64_t size = 0;
  const auto group = Bytes(data, Descriptor(), UINT64_MAX, &size);
  const size_t start = offsetof(FILEGROUPDESCRIPTORW, fgd);
  UINT count = 0;
  if (group.size() >= start) memcpy(&count, group.data(), sizeof(count));
  bool any = false;
  // The app refuses more than 32 and needs only one more to see that.
  for (UINT i = 0; i < std::min(count, 33u); ++i) {
    FILEDESCRIPTORW about;
    if (group.size() < start + (i + 1) * sizeof(about)) break;
    memcpy(&about, group.data() + start + i * sizeof(about), sizeof(about));
    LooseFile file;
    const wchar_t* name = about.cFileName;
    file.name.assign(name, std::find(name, name + MAX_PATH, L'\0'));
    if (about.dwFlags & FD_FILESIZE) {
      file.size = uint64_t{about.nFileSizeHigh} << 32 | about.nFileSizeLow;
    }
    file.problem = "read";
    if (count <= 32) TakeContents(data, i, &loose.left, &file);
    any = any || !file.problem || strcmp(file.problem, "size") == 0;
    loose.files.push_back(std::move(file));
  }
  if (any || loose.files.size() > 32) return loose;
  // A browser may describe a file and only hand over the picture.
  LooseFile picture;
  picture.bytes = Bytes(data, Png(), limit, &size);
  if (size == 0)
    picture.bytes = BitmapFile(Bytes(data, Bitmap(), limit, &size));
  if (size > limit) picture.problem = "size";
  if (!picture.bytes.empty() || picture.problem) {
    loose.files.clear();
    loose.files.push_back(std::move(picture));
  }
  return loose;
}

void ReadStreams(LooseFiles* loose) {
  const HRESULT com = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  for (auto& file : loose->files) {
    if (!file.stream) continue;
    IStream* stream = nullptr;
    HRESULT result =
        CoGetInterfaceAndReleaseStream(file.stream, IID_PPV_ARGS(&stream));
    file.stream = nullptr;
    if (FAILED(result)) {
      file.problem = "read";
      continue;
    }
    // Its size was only a claim.
    loose->left += file.size;
    uint8_t part[64 * 1024];
    ULONG read = 0;
    // The owner may leave the stream at its end.
    stream->Seek({}, STREAM_SEEK_SET, nullptr);
    while (SUCCEEDED(result = stream->Read(part, sizeof(part), &read)) &&
           read > 0 && file.bytes.size() + read <= loose->left) {
      file.bytes.insert(file.bytes.end(), part, part + read);
    }
    if (FAILED(result) || read > 0) {
      file.bytes = {};
      file.problem = FAILED(result) ? "read" : "size";
    }
    loose->left -= file.bytes.size();
    stream->Release();
  }
  if (SUCCEEDED(com)) CoUninitialize();
}
