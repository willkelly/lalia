#include "app_sound_sources.h"

#include <shobjidl.h>
#include <tlhelp32.h>

#include <initguid.h>
#include <propkey.h>

#include <climits>

namespace app_sound {
Owner::Owner(uint32_t pid)
    : Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE,
                         pid)) {
  if (!value) {
    gone = GetLastError() == ERROR_INVALID_PARAMETER;
    return;
  }
  FILETIME start, exit, kernel, user;
  if (GetProcessTimes(value, &start, &exit, &kernel, &user))
    id = {pid, (uint64_t{start.dwHighDateTime} << 32) | start.dwLowDateTime};
  gone = WaitForSingleObject(value, 0) == WAIT_OBJECT_0;
}

bool Owner::live(Identity expected) const {
  return expected && id == expected &&
         WaitForSingleObject(value, 0) == WAIT_TIMEOUT;
}

std::wstring Owner::description() const {
  // A Windows Unicode string stores its length in bytes in a USHORT.
  std::wstring path(USHRT_MAX / sizeof(wchar_t) + 1, L'\0');
  DWORD size = static_cast<DWORD>(path.size());
  if (!QueryFullProcessImageNameW(value, 0, path.data(), &size)) return {};
  ComPtr<IPropertyStore> properties;
  if (FAILED(SHGetPropertyStoreFromParsingName(
          path.c_str(), nullptr, GPS_HANDLERPROPERTIESONLY,
          IID_PPV_ARGS(&properties))))
    return {};
  PROPVARIANT value_text{};
  std::wstring description;
  if (SUCCEEDED(properties->GetValue(PKEY_FileDescription, &value_text)) &&
      value_text.vt == VT_LPWSTR && value_text.pwszVal)
    description = value_text.pwszVal;
  PropVariantClear(&value_text);
  return description;
}

namespace {
struct Window {
  const Tree& tree;
  Process& owner;
};

BOOL CALLBACK same_owner(HWND child, LPARAM data) {
  auto& window = *reinterpret_cast<Window*>(data);
  DWORD pid = 0;
  if (!IsWindowVisible(child)) return TRUE;
  if (!GetWindowThreadProcessId(child, &pid)) return TRUE;
  const auto* process = window.tree.find(pid);
  if (process && process->id && !window.tree.owns(window.owner, pid))
    window.owner.host = true;
  return !window.owner.host;
}

BOOL CALLBACK visible(HWND window, LPARAM data) {
  if (!IsWindowVisible(window)) return TRUE;
  DWORD pid = 0;
  if (!GetWindowThreadProcessId(window, &pid)) return TRUE;
  auto& tree = *reinterpret_cast<Tree*>(data);
  auto& processes = tree.processes;
  const auto found = processes.find(pid);
  if (found != processes.end()) {
    found->second.window = true;
    Window info{tree, found->second};
    EnumChildWindows(window, same_owner, reinterpret_cast<LPARAM>(&info));
  }
  return TRUE;
}

bool processes(Snapshot& scan) {
  DWORD session;
  if (!ProcessIdToSessionId(GetCurrentProcessId(), &session)) return false;
  scan.own = GetCurrentProcessId();
  scan.session = session;
  FILETIME before;
  GetSystemTimePreciseAsFileTime(&before);
  scan.latest = (uint64_t{before.dwHighDateTime} << 32) | before.dwLowDateTime;
  Handle snapshot(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
  if (snapshot.value == INVALID_HANDLE_VALUE) return false;
  PROCESSENTRY32W item{};
  item.dwSize = sizeof(item);
  if (!Process32FirstW(snapshot.value, &item)) return false;
  do {
    const DWORD pid = item.th32ProcessID;
    DWORD other;
    if (!pid) continue;
    std::optional<uint32_t> session_id;
    if (ProcessIdToSessionId(pid, &other)) {
      if (other != session) continue;
      session_id = other;
    }
    const Owner owner(pid);
    scan.add({pid, owner.id.created}, item.th32ParentProcessID, item.szExeFile,
             session_id, owner.gone);
    if (scan.changed) return true;
  } while (Process32NextW(snapshot.value, &item));
  if (GetLastError() != ERROR_NO_MORE_FILES ||
      !EnumWindows(visible, reinterpret_cast<LPARAM>(&scan.tree)))
    return false;
  DWORD shell = 0;
  GetWindowThreadProcessId(GetShellWindow(), &shell);
  const auto desktop = scan.tree.processes.find(shell);
  if (desktop != scan.tree.processes.end()) {
    desktop->second.window = false;
    desktop->second.host = true;
  }
  return true;
}
}  // namespace

Sources::~Sources() {
  for (const auto& session : sessions_)
    session->UnregisterAudioSessionNotification(changes.Get());
  for (const auto& manager : managers_)
    manager->UnregisterSessionNotification(changes.Get());
  if (devices_) devices_->UnregisterEndpointNotificationCallback(changes.Get());
}

bool Sources::read(const std::function<bool()>& cancelled) {
  if (!changes || !changes->dirty.value ||
      FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr,
                              CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&devices_))) ||
      FAILED(devices_->RegisterEndpointNotificationCallback(changes.Get())))
    return false;
  ComPtr<IMMDeviceCollection> speakers;
  UINT count;
  if (FAILED(devices_->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE,
                                          &speakers)) ||
      FAILED(speakers->GetCount(&count)))
    return false;
  for (UINT i = 0; i < count; ++i) {
    ComPtr<IMMDevice> speaker;
    if (FAILED(speakers->Item(i, &speaker)) || !sessions(speaker.Get()))
      return false;
  }
  if (!read_tree(tree, processes, cancelled)) return false;
  for (const auto& session : sessions_) {
    DWORD pid = 0;
    AudioSessionState state;
    if (FAILED(session->GetState(&state))) return false;
    // AUDCLNT_S_NO_SINGLE_PROCESS is also ambiguous.
    if (state == AudioSessionStateExpired ||
        session->IsSystemSoundsSession() != S_FALSE ||
        session->GetProcessId(&pid) != S_OK || !pid)
      continue;
    const auto found = tree.processes.find(pid);
    if (found == tree.processes.end()) continue;
    auto& p = found->second;
    p.stream = true;
    p.plays |= state == AudioSessionStateActive;
  }
  return true;
}

bool Sources::sessions(IMMDevice* speaker) {
  ComPtr<IAudioSessionManager2> manager;
  if (FAILED(speaker->Activate(__uuidof(IAudioSessionManager2), CLSCTX_ALL,
                               nullptr, &manager)) ||
      FAILED(manager->RegisterSessionNotification(changes.Get())))
    return false;
  managers_.push_back(manager);
  ComPtr<IAudioSessionEnumerator> list;
  int count;
  if (FAILED(manager->GetSessionEnumerator(&list)) ||
      FAILED(list->GetCount(&count)))
    return false;
  for (int i = 0; i < count; ++i) {
    ComPtr<IAudioSessionControl> item;
    ComPtr<IAudioSessionControl2> session;
    if (FAILED(list->GetSession(i, &item)) || FAILED(item.As(&session)) ||
        FAILED(session->RegisterAudioSessionNotification(changes.Get())))
      return false;
    sessions_.push_back(session);
  }
  return true;
}
}  // namespace app_sound
