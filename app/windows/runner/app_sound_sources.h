#pragma once

#include <windows.h>

#include <audiopolicy.h>
#include <mmdeviceapi.h>
#include <wrl.h>

#include <functional>
#include <memory>
#include <utility>

#include "app_sound_tree.h"

namespace app_sound {

using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Make;

class Handle {
 public:
  explicit Handle(HANDLE handle) : value(handle) {}
  Handle(const Handle&) = delete;
  Handle& operator=(const Handle&) = delete;
  ~Handle() {
    if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value);
  }
  const HANDLE value;
};

class Event : public Handle {
 public:
  Event() : Handle(CreateEventW(nullptr, TRUE, FALSE, nullptr)) {}
  void signal() const { SetEvent(value); }
  bool signaled() const {
    return WaitForSingleObject(value, 0) != WAIT_TIMEOUT;
  }
};

// A process handle belongs to the original object, even after exit.
class Owner : public Handle {
 public:
  explicit Owner(uint32_t pid);
  Identity id;
  bool gone = false;
  bool live(Identity expected) const;
  std::wstring description() const;
};

// Callbacks only invalidate their own snapshot. Keep the event alive even
// if Windows is finishing a callback after unregistration.
class Changes final
    : public Microsoft::WRL::RuntimeClass<
          Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,
          IMMNotificationClient, IAudioSessionNotification,
          IAudioSessionEvents> {
 public:
  Event dirty;

  HRESULT changed() {
    dirty.signal();
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnDeviceStateChanged(LPCWSTR, DWORD) override {
    return changed();
  }
  HRESULT STDMETHODCALLTYPE OnDeviceAdded(LPCWSTR) override {
    return changed();
  }
  HRESULT STDMETHODCALLTYPE OnDeviceRemoved(LPCWSTR) override {
    return changed();
  }
  HRESULT STDMETHODCALLTYPE OnDefaultDeviceChanged(EDataFlow, ERole,
                                                   LPCWSTR) override {
    return changed();
  }
  HRESULT STDMETHODCALLTYPE OnPropertyValueChanged(LPCWSTR,
                                                   const PROPERTYKEY) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnSessionCreated(IAudioSessionControl*) override {
    return changed();
  }
  HRESULT STDMETHODCALLTYPE OnStateChanged(AudioSessionState) override {
    return changed();
  }
  HRESULT STDMETHODCALLTYPE
  OnSessionDisconnected(AudioSessionDisconnectReason) override {
    return changed();
  }
  HRESULT STDMETHODCALLTYPE OnDisplayNameChanged(LPCWSTR, LPCGUID) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnIconPathChanged(LPCWSTR, LPCGUID) override {
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE OnSimpleVolumeChanged(float, BOOL,
                                                  LPCGUID) override {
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

class Sources {
 public:
  Sources() = default;
  Sources(const Sources&) = delete;
  Sources& operator=(const Sources&) = delete;
  ~Sources();
  bool read(const std::function<bool()>& cancelled);
  Tree tree;
  ComPtr<Changes> changes = Make<Changes>();

 private:
  bool sessions(IMMDevice* speaker);
  ComPtr<IMMDeviceEnumerator> devices_;
  std::vector<ComPtr<IAudioSessionManager2>> managers_;
  std::vector<ComPtr<IAudioSessionControl2>> sessions_;
};

}  // namespace app_sound
