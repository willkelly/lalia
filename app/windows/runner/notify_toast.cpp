#include "notify_toast.h"

#include <windows.h>
#include <roapi.h>
#include <winrt/Windows.Data.Xml.Dom.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.Foundation.Metadata.h>
#include <winrt/Windows.UI.Notifications.h>

#include <cstdint>
#include <optional>
#include <utility>

#include "notify_setup.h"

namespace notify {
namespace {

using namespace winrt::Windows::UI::Notifications;
using winrt::Windows::Data::Xml::Dom::XmlDocument;
using winrt::Windows::Foundation::Metadata::ApiInformation;
using winrt::to_hstring;

Permission Setting(const ToastNotifier& notifier) {
  NotificationSetting setting;
  try {
    setting = notifier.Setting();
  } catch (const winrt::hresult_error& error) {
    // Windows can have no setting for this app until its first toast.
    if (error.code() == HRESULT_FROM_WIN32(ERROR_NOT_FOUND)) {
      return Permission::ready;
    }
    return Permission::unavailable;
  }
  switch (setting) {
    case NotificationSetting::Enabled:
      return Permission::ready;
    case NotificationSetting::DisabledForApplication:
    case NotificationSetting::DisabledForUser:
      return Permission::disabled;
    case NotificationSetting::DisabledByGroupPolicy:
      return Permission::policy;
    default:
      return Permission::unavailable;
  }
}

NotificationData Text(const std::string& title, const std::string& body,
                      std::uint32_t sequence) {
  NotificationData data;
  data.SequenceNumber(sequence);
  (void)data.Values().Insert(L"title", to_hstring(title));
  (void)data.Values().Insert(L"body", to_hstring(body));
  return data;
}

struct Notice {
  Notice(const std::string& owner, const std::string& token)
      : session(owner), group(to_hstring(owner)), tag(to_hstring(token)) {}
  Notice(const Notice&) = delete;
  Notice& operator=(const Notice&) = delete;

  const std::string session;
  const winrt::hstring group, tag;
  ToastNotifier notifier = ToastNotificationManager::CreateToastNotifier(kApp);
  ToastNotification toast{nullptr};
  std::uint32_t sequence = 0;
  std::shared_ptr<Event> callback;
  std::optional<winrt::event_token> activated, dismissed, failed;
  bool submitted = false;

  Delivery Send(const Event& event, const std::string& token,
                const std::string& title, const std::string& body, bool ring) {
    XmlDocument xml;
    xml.LoadXml(L"<toast><visual><binding template=\"ToastGeneric\">"
                L"<text>{title}</text><text>{body}</text>"
                L"</binding></visual></toast>");
    xml.DocumentElement().SetAttribute(L"launch",
                                       to_hstring(session + ":" + token));
    if (!ring) {
      auto audio = xml.CreateElement(L"audio");
      audio.SetAttribute(L"silent", L"true");
      (void)xml.DocumentElement().AppendChild(audio);
    }

    // ToastNotification.Data and ToastNotifier.Update arrived together
    // in Windows 10 1703. Older builds get static text until the first edit.
    if (ApiInformation::IsApiContractPresent(
            L"Windows.Foundation.UniversalApiContract", 4)) {
      sequence = 1;
    } else {
      xml.SelectSingleNode(L"//text[1]").InnerText(to_hstring(title));
      xml.SelectSingleNode(L"//text[2]").InnerText(to_hstring(body));
    }
    toast = ToastNotification(xml);
    toast.Group(group);
    toast.Tag(tag);
    if (sequence) toast.Data(Text(title, body, sequence));

    // Revocation cannot recall a delegate Windows has already queued.
    // Keep only the immutable pair and a weak reference to its callback.
    callback = std::make_shared<Event>(event);
    auto signal = Signal(callback, session, token);
    activated = toast.Activated(
        [signal](auto&&, auto&&) { signal(ToastEvent::opened); });
    dismissed = toast.Dismissed([signal](auto&&, auto&& args) {
      if (args.Reason() != ToastDismissalReason::TimedOut) {
        signal(ToastEvent::dismissed);
      }
    });
    failed = toast.Failed(
        [signal](auto&&, auto&&) { signal(ToastEvent::failed); });
    submitted = true;
    notifier.Show(toast);
    // Show can make a previously unknown setting observable.
    if (Setting(notifier) != Permission::ready) return Delivery::failed;
    return Delivery::shown;
  }

  Delivery Update(const std::string& title, const std::string& body) {
    if (!sequence) return Delivery::missing;
    if (sequence == UINT32_MAX) return Delivery::failed;
    switch (notifier.Update(Text(title, body, ++sequence), tag, group)) {
      case NotificationUpdateResult::Succeeded:
        return Delivery::shown;
      case NotificationUpdateResult::NotificationNotFound:
        return Delivery::missing;
      default:
        return Delivery::failed;
    }
  }

  ~Notice() {
    callback.reset();
    if (activated) toast.Activated(*activated);
    if (dismissed) toast.Dismissed(*dismissed);
    if (failed) toast.Failed(*failed);
    if (!submitted) return;
    try {
      notifier.Hide(toast);
    } catch (...) {
      // The banner may already be gone. Still remove its history entry.
    }
    try {
      ToastNotificationManager::History().Remove(tag, group, kApp);
    } catch (...) {
      // No broader removal is safe: another process shares this app ID.
    }
  }
};

class WindowsToasts final : public Notices<Notice> {
 public:
  using Notices<Notice>::Notices;

  ~WindowsToasts() override {
    notices_.clear();
    if (SUCCEEDED(apartment_)) RoUninitialize();
  }

  Permission Check() noexcept override {
    if (FAILED(apartment_)) return Permission::unavailable;
    try {
      return Setting(ToastNotificationManager::CreateToastNotifier(kApp));
    } catch (...) {
      return Permission::unavailable;
    }
  }

 private:
  const HRESULT apartment_ = RoInitialize(RO_INIT_SINGLETHREADED);
};

}  // namespace

std::unique_ptr<Toasts> MakeToasts(Event event) {
  return std::make_unique<WindowsToasts>(std::move(event));
}

}  // namespace notify
