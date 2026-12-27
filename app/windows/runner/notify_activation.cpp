#include "notify_activation.h"

#include <windows.h>
#include <notificationactivationcallback.h>
#include <winrt/base.h>

#include <utility>

#include "notify_setup.h"

namespace notify {
namespace {

struct Callback : winrt::implements<Callback, INotificationActivationCallback,
                                    winrt::non_agile> {
  explicit Callback(Queue queue) : queue_(std::move(queue)) {}
  HRESULT STDMETHODCALLTYPE Activate(
      LPCWSTR app, LPCWSTR args, const NOTIFICATION_USER_INPUT_DATA*,
      ULONG count) noexcept override {
    try {
      if (!app || !args) return E_INVALIDARG;
      auto click = Parse(app, args, count);
      if (!click) return E_INVALIDARG;
      return queue_(std::move(*click)) ? S_OK : E_FAIL;
    } catch (...) {
      return winrt::to_hresult();
    }
  }
  Queue queue_;
};

struct Factory : winrt::implements<Factory, IClassFactory, winrt::non_agile> {
  explicit Factory(Queue queue) : queue_(std::move(queue)) {}
  HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown* outer, REFIID id,
                                           void** out) noexcept override {
    if (!out) return E_POINTER;
    *out = nullptr;
    if (outer) return CLASS_E_NOAGGREGATION;
    try {
      return winrt::make_self<Callback>(queue_)->QueryInterface(id, out);
    } catch (...) {
      return winrt::to_hresult();
    }
  }
  HRESULT STDMETHODCALLTYPE LockServer(BOOL) noexcept override { return S_OK; }
  Queue queue_;
};

struct Registration final : Activation {
  DWORD cookie = 0;
  ~Registration() override {
    if (cookie) CoRevokeClassObject(cookie);
  }
};

}  // namespace

std::unique_ptr<Activation> Listen(Queue queue) {
  try {
    auto registration = std::make_unique<Registration>();
    auto factory = winrt::make_self<Factory>(std::move(queue));
    winrt::check_hresult(CoRegisterClassObject(
        kActivator, factory.as<IClassFactory>().get(), CLSCTX_LOCAL_SERVER,
        REGCLS_MULTIPLEUSE, &registration->cookie));
    return registration;
  } catch (...) {
    return nullptr;
  }
}

}  // namespace notify
