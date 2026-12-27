#pragma once

#include "wasapi_packets.h"

#include <windows.h>
#include <audiopolicy.h>
#include <mmdeviceapi.h>
#include <windows.devices.enumeration.h>
#include <wrl.h>

#include <atomic>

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

// Access can change while a packet is being read. Stop on an unreadable
// status too, but only report a refusal when Windows said so. A later
// allowed notification cannot resume this opening.
struct AccessChange {
  Event stopped{true};
  std::atomic<bool> denied{false};

  HRESULT changed(HRESULT result, devices::DeviceAccessStatus status) {
    if (FAILED(result)) {
      if (reason(result) == SoundStream::Why::kRefused) denied = true;
    } else if (refused(status)) {
      denied = true;
    } else {
      return S_OK;
    }
    return stopped.signal();
  }
};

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
