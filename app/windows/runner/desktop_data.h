#ifndef RUNNER_DESKTOP_DATA_H_
#define RUNNER_DESKTOP_DATA_H_

#include <windows.h>
#include <objidl.h>

#include <string>
#include <vector>

// Whether |data| offers files, or a picture or something else that is no
// file. Asks for the kind only, never for the content.
bool HasFiles(IDataObject* data);
bool HasPicture(IDataObject* data);

// The full paths of all files, or nothing.
std::vector<std::wstring> ReadFiles(IDataObject* data);

#endif  // RUNNER_DESKTOP_DATA_H_
