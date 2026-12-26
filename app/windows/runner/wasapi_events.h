#pragma once

#include "wasapi_packets.h"

#include <windows.h>
#include <audiopolicy.h>
#include <mmdeviceapi.h>
#include <windows.devices.enumeration.h>
#include <wrl.h>

#include <atomic>
#include <initializer_list>

namespace wasapi {
namespace devices = ABI::Windows::Devices::Enumeration;

inline bool refused(devices::DeviceAccessStatus status) {
  return status == devices::DeviceAccessStatus_DeniedByUser ||
         status == devices::DeviceAccessStatus_DeniedBySystem;
}

class Event {
 public:
  explicit Event(bool manual = false)
      : handle(CreateEventW(nullptr, manual, FALSE, nullptr)) {}
  Event(const Event&) = delete;
  Event& operator=(const Event&) = delete;
  ~Event() {
    if (handle) CloseHandle(handle);
  }
  HRESULT signal() const { return SetEvent(handle) ? S_OK : E_FAIL; }
  bool signaled() const {
    return WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
  }
  const HANDLE handle;
};

// Numbers in the profile log. Never pass a device name, ID or message.
enum class MicStage : uint32_t {
  factory = 1, information, handler, subscribe, status, changed,
  endpoint = 10, events, activate, initialize, capacity, event_handle,
  session, notifications, capture, wake, disconnect,
  discard = 21, stop, reset, reset_event, start, read, release
};
void mic_failure(MicStage stage, HRESULT result);

// Access can change while a packet is being read. Only a definite denial
// stops capture. A later allowed notification cannot resume this opening.
struct AccessChange {
  Event stopped{true};
  std::atomic<bool> denied{false};
  std::atomic<HRESULT> unreadable{S_OK};

  HRESULT changed(HRESULT result, devices::DeviceAccessStatus status) {
    if (FAILED(result)) {
      if (reason(result) == SoundStream::Why::kRefused) {
        denied = true;
      } else {
        HRESULT first = S_OK;
        if (!unreadable.compare_exchange_strong(first, result)) return S_OK;
      }
    } else if (refused(status)) {
      denied = true;
    } else {
      return S_OK;
    }
    return stopped.signal();
  }
};

// A watch is optional. Even if registration failed, ask for the current
// status whenever we have the interface. WASAPI still enforces access.
template <class Access, class Open>
HRESULT open_input(Access& access, Open open) {
  using Stage = MicStage;
  for (const auto stage : {Stage::factory, Stage::information, Stage::handler,
                           Stage::subscribe, Stage::status}) {
    const HRESULT result = access.step(stage);
    if (SUCCEEDED(result)) continue;
    mic_failure(stage, result);
    access.unwatch();
    if (reason(result) == SoundStream::Why::kRefused) return result;
    if (stage == Stage::handler || stage == Stage::subscribe) {
      const HRESULT status = access.step(Stage::status);
      if (reason(status) == SoundStream::Why::kRefused) {
        mic_failure(Stage::status, status);
        return status;
      }
    }
    break;
  }
  if (access.change->denied) {
    mic_failure(Stage::changed, E_ACCESSDENIED);
    return E_ACCESSDENIED;
  }
  return open();
}

template <class Access>
HRESULT access_update(Access& access) {
  auto& change = *access.change;
  if (!access.watching() || !change.stopped.signaled()) return S_OK;
  if (change.denied) {
    mic_failure(MicStage::changed, E_ACCESSDENIED);
    return E_ACCESSDENIED;
  }
  mic_failure(MicStage::changed, change.unreadable.load());
  access.unwatch();
  return S_OK;
}

// The callbacks own their events. No pointer back into the port, even if a
// notification is in flight as the worker closes and opens another device.
template <class Interface>
using Callback = Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, Interface>;

class Changes : public Callback<IMMNotificationClient> {
 public:
  Event dirty{true};

  HRESULT STDMETHODCALLTYPE OnDefaultDeviceChanged(EDataFlow, ERole role,
                                                  LPCWSTR) override {
    return role == kOrdinary ? dirty.signal() : S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnDeviceAdded(LPCWSTR) override {
    return dirty.signal();
  }
  HRESULT STDMETHODCALLTYPE OnDeviceRemoved(LPCWSTR) override {
    return dirty.signal();
  }
  HRESULT STDMETHODCALLTYPE OnDeviceStateChanged(LPCWSTR, DWORD) override {
    return dirty.signal();
  }
  HRESULT STDMETHODCALLTYPE OnPropertyValueChanged(LPCWSTR,
                                                   const PROPERTYKEY) override {
    return dirty.signal();
  }
};

class SessionEvents : public Callback<IAudioSessionEvents> {
 public:
  Event disconnected{true};
  std::atomic<bool> shutdown{false};

  HRESULT STDMETHODCALLTYPE OnSessionDisconnected(
      AudioSessionDisconnectReason why) override {
    if (why == DisconnectReasonServerShutdown) shutdown = true;
    return disconnected.signal();
  }
  HRESULT STDMETHODCALLTYPE OnStateChanged(AudioSessionState) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnDisplayNameChanged(LPCWSTR, LPCGUID) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnIconPathChanged(LPCWSTR, LPCGUID) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnSimpleVolumeChanged(float, BOOL, LPCGUID) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnChannelVolumeChanged(DWORD, float*, DWORD,
                                                   LPCGUID) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnGroupingParamChanged(LPCGUID, LPCGUID) override {
    return S_OK;
  }
};
}  // namespace wasapi
