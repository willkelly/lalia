#pragma once

#include <functional>
#include <map>
#include <memory>
#include <string>
#include <utility>

#include "notify_click.h"

namespace notify {

enum class Permission { ready, disabled, policy, unavailable };
enum class Delivery { shown, missing, failed };
enum class ToastEvent { opened, dismissed, failed };

// May run on a Windows callback thread. Queue the pair for the owner to
// validate. A failure after Show returns also calls for a status check.
using Event = std::function<void(std::string session, std::string token,
                                 ToastEvent kind)>;

// Create, use and destroy on the window STA. Close each retired pair, even
// after an event. Only a fresh submission can create a toast or request sound.
class Toasts {
 public:
  virtual ~Toasts() = default;
  virtual Permission Check() = 0;
  virtual Delivery Show(const std::string& session, const std::string& token,
                        const std::string& title, const std::string& body,
                        bool fresh, bool ring) = 0;
  virtual void Close(const std::string& session, const std::string& token) = 0;
};

std::unique_ptr<Toasts> MakeToasts(Event event);

// A queued Windows delegate may run after its subscription was revoked.
inline auto Signal(const std::shared_ptr<Event>& callback, std::string session,
                   std::string token) {
  return [weak = std::weak_ptr<Event>(callback), session = std::move(session),
          token = std::move(token)](ToastEvent kind) noexcept {
    try {
      if (auto send = weak.lock()) (*send)(session, token, kind);
    } catch (...) {
      // Never propagate a queueing failure through a Windows delegate.
    }
  };
}

// A notice owns both the subscriptions and the obligation to withdraw.
// Keep it even across a banner timeout, but never after a failed submission.
template <class Notice>
class Notices : public Toasts {
 public:
  explicit Notices(Event event) : event_(std::move(event)) {}

  Delivery Show(const std::string& session, const std::string& token,
                const std::string& title, const std::string& body,
                bool fresh, bool ring) noexcept override {
    if (!Opaque(session) || !Opaque(token)) return Delivery::failed;
    Delivery result = Delivery::failed;
    try {
      if (fresh) {
        auto [it, inserted] = notices_.try_emplace(token, session, token);
        if (!inserted) return Delivery::failed;
        result = it->second.Send(event_, token, title, body, ring);
      } else {
        auto it = notices_.find(token);
        if (it == notices_.end() || it->second.session != session) {
          return Delivery::missing;
        }
        result = it->second.Update(title, body);
      }
      if (result == Delivery::shown) return result;
    } catch (...) {
      // Show can throw after Windows has taken the toast.
    }
    Close(session, token);
    return result;
  }

  void Close(const std::string& session,
             const std::string& token) noexcept override {
    auto it = notices_.find(token);
    if (it != notices_.end() && it->second.session == session) {
      notices_.erase(it);
    }
  }

 protected:
  std::map<std::string, Notice> notices_;

 private:
  Event event_;
};

}  // namespace notify
