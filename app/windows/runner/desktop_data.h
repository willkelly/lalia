#ifndef RUNNER_DESKTOP_DATA_H_
#define RUNNER_DESKTOP_DATA_H_

#include <objidl.h>
#include <windows.h>

#include <cstdint>
#include <optional>
#include <string>
#include <vector>

// Something from the clipboard or another window that is no file.
struct LooseFile {
  std::wstring name;  // Empty if it has none.
  std::vector<uint8_t> bytes;
  // Why there are no bytes, in the words of the channel: "size" or "read".
  const char* problem = nullptr;
  // What is still to be read, ready to be used by another thread.
  IStream* stream = nullptr;
  uint64_t size = 0;  // As far as it is known before that.
};

// All that was taken at once, and how many more bytes there is room for.
struct LooseFiles {
  std::vector<LooseFile> files;
  uint64_t left = 0;
};

// Whether |data| offers files or a picture, without asking for them.
bool HasFiles(IDataObject* data);
bool HasPicture(IDataObject* data);

// Never includes names or other clipboard contents.
struct FileReadStatus {
  const char* problem = nullptr;
  DWORD error = ERROR_SUCCESS;
  HRESULT result = S_OK;

  bool busy() const { return result == CLIPBRD_E_CANT_OPEN; }
};

// The full paths of all files, or nothing. An empty list for an offered
// CF_HDROP refuses the selection in the app, for both paste and drop.
std::vector<std::wstring> ReadFiles(IDataObject* data,
                                    FileReadStatus* status = nullptr);

// Only try text or pictures if there is no file offer and the clipboard
// was not busy. Windows can lock it again between the question and the read.
std::optional<std::vector<std::wstring>> ReadClipboardFiles(
    IDataObject* data, FileReadStatus& status);

// Takes hold of what |data| has that is no file: files that only exist there,
// a PNG, or a bitmap. What the bytes are is found out by the core. A drop is
// over when this returns, but streams are still to be read with ReadStreams.
// All together get |limit| bytes.
LooseFiles TakeLoose(IDataObject* data, uint64_t limit = 64 * 1024 * 1024);

// Reads what is left, on any thread. It may wait for the other program.
void ReadStreams(LooseFiles* loose);

#endif  // RUNNER_DESKTOP_DATA_H_
