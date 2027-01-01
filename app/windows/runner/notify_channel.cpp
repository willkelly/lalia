#include "notify_channel.h"

#include <flutter/method_result_functions.h>
#include <flutter/standard_method_codec.h>

#include <algorithm>
#include <deque>
#include <mutex>
#include <utility>
#include <variant>

namespace notify {
namespace {
using Map = flutter::EncodableMap;
using V = flutter::EncodableValue;

template <typename T = std::string>
const T* Field(const Map& map, const char* key) {
  const auto it = map.find(V(key));
  return it == map.end() ? nullptr : std::get_if<T>(&it->second);
}

const char* State(Link link, Permission permission) {
  if (link == Link::absent) return "absent";
  if (link == Link::damaged) return "damaged";
  if (permission == Permission::ready) return "ready";
  if (permission == Permission::disabled) return "disabled";
  if (permission == Permission::policy) return "policy";
  return "unavailable";
}
}  // namespace

// A callback can outlive revocation. The window message is just a wake;
// neither it nor the COM object holds a pointer to the channel.
struct Channel::Inbox {
  std::mutex mutex;
  std::deque<Click> pending;
  std::function<bool()> wake;

  bool Live() {
    std::lock_guard lock(mutex);
    return bool(wake);
  }

  bool Put(Click click) {
    std::lock_guard lock(mutex);
    if (!wake || pending.size() >= 256) return false;
    pending.push_back(std::move(click));
    if (wake()) return true;
    pending.pop_back();
    return false;
  }
};

Channel::Channel(flutter::BinaryMessenger* messenger, Desktop desktop)
    : methods_(messenger, "lalia/notify",
               &flutter::StandardMethodCodec::GetInstance()),
      desktop_(std::move(desktop)) {
  methods_.SetMethodCallHandler([this](const auto& call, auto result) {
    Handle(call, std::move(result));
  });
}

Channel::~Channel() {
  methods_.SetMethodCallHandler(nullptr);
  Detach();
}

void Channel::Detach() {
  session_.clear();
  reported_.reset();
  Stop();
}

void Channel::Stop() {
  if (auto inbox = std::move(inbox_)) {
    std::lock_guard lock(inbox->mutex);
    inbox->wake = nullptr;
    inbox->pending.clear();
  }
  slots_.clear();
  // Destroying Toasts unsubscribes and withdraws its exact tags.
  toasts_.reset();
  activation_.reset();
}

void Channel::Report(Problem problem) {
  if (reported_ && reported_->step == problem.step &&
      reported_->code == problem.code) return;
  if (desktop_.log(problem)) reported_ = problem;
}

void Channel::Check(Action action, Result result) {
  if (action == Action::remove) Stop();
  // Wait until the status request to report a failed identity. Never
  // inspect or change the shortcut in that case.
  Problem problem{Step::shortcut, 0};
  Link link = Link::unavailable;
  if (FAILED(desktop_.identity)) {
    problem = {Step::identity, static_cast<std::uint32_t>(desktop_.identity)};
  } else {
    link = desktop_.setup(action, problem);
  }
  if (link == Link::unavailable) {
    Report(problem);
  } else {
    reported_.reset();
  }
  auto permission = Permission::unavailable;
  const bool installed = link == Link::installed || link == Link::moved;
  if (installed && action != Action::remove) {
    if (!inbox_) {
      inbox_ = std::make_shared<Inbox>();
      inbox_->wake = desktop_.wake;
      const auto queue = [weak = std::weak_ptr<Inbox>(inbox_), owner = session_,
                          foreign = desktop_.foreign](Click click) {
        const auto inbox = weak.lock();
        // The non-agile COM callback runs here on the window thread. Windows
        // must get S_OK even if our own queue cannot take another message.
        if (click.from == From::activator && owner != click.session) {
          if (inbox && inbox->Live()) foreign();
          return true;
        }
        return inbox && inbox->Put(std::move(click));
      };
      activation_ = desktop_.listen(queue);
      if (activation_) {
        toasts_ = desktop_.toasts(
            [queue](std::string session, std::string token, ToastEvent event) {
              const auto from = event == ToastEvent::opened ? From::toast
                              : event == ToastEvent::failed ? From::failure
                                                            : From::dismissal;
              queue({std::move(session), std::move(token), from});
            });
      }
    }
    if (toasts_) permission = toasts_->Check();
  }
  if (permission != Permission::ready) Stop();
  result->Success(V(Map{{V("state"), V(State(link, permission))},
                        {V("installed"), V(installed)},
                        {V("moved"), V(link == Link::moved)}}));
}

bool Channel::Retire(const std::string& token) {
  const auto slot = std::find_if(slots_.begin(), slots_.end(),
                                 [&](const auto& p) { return p.second == token; });
  if (slot == slots_.end()) return false;
  slots_.erase(slot);
  toasts_->Close(session_, token);
  return true;
}

void Channel::Handle(const flutter::MethodCall<>& call, Result result) {
  const auto& name = call.method_name();
  const auto map = std::get_if<Map>(call.arguments());
  const auto session = map ? Field(*map, "session") : nullptr;
  if (!session || !Opaque(*session)) {
    if (name == "status") Report({Step::session, ERROR_INVALID_PARAMETER});
    return result->Error("session");
  }
  if (session_.empty() && name == "status") session_ = *session;
  if (*session != session_) {
    if (name == "status") Report({Step::detached, ERROR_INVALID_HANDLE});
    return result->Error("detached");
  }
  if (name == "status") return Check(Action::status, std::move(result));
  if (name == "enable") return Check(Action::enable, std::move(result));
  if (name == "repair") return Check(Action::repair, std::move(result));
  if (name == "remove") return Check(Action::remove, std::move(result));
  if (name == "detach") {
    Detach();
    return result->Success();
  }
  if (name != "show" && name != "close") return result->NotImplemented();
  const auto token = Field(*map, "token");
  if (!token || !Opaque(*token)) return result->Error("token");
  if (name == "close") {
    Retire(*token);
    return result->Success();
  }
  const auto chat = Field(*map, "chat");
  const auto title = Field(*map, "title");
  const auto body = Field(*map, "body");
  const auto fresh = Field<bool>(*map, "fresh");
  const auto ring = Field<bool>(*map, "ring");
  if (!chat || !title || !body || !fresh || !ring || chat->empty())
    return result->Error("notification");
  if (!toasts_) return result->Error("unavailable");
  const auto old = slots_.find(*chat);
  if (*fresh) {
    for (const auto& slot : slots_) {
      if (slot.second == *token) return result->Error("duplicate");
    }
    if (old != slots_.end()) {
      const std::string previous = old->second;
      Retire(previous);
    }
    slots_.emplace(*chat, *token);
  } else if (old == slots_.end() || old->second != *token) {
    return result->Success(V(false));
  }
  const auto sent = toasts_->Show(session_, *token, *title, *body, *fresh,
                                  *fresh && *ring);
  if (sent != Delivery::shown) Retire(*token);
  if (sent == Delivery::failed) return result->Error("delivery");
  if (*fresh && sent == Delivery::shown) desktop_.flash();
  result->Success(V(sent == Delivery::shown));
}

void Channel::Receive() {
  if (!inbox_) return;
  Click click;
  {
    std::lock_guard lock(inbox_->mutex);
    if (inbox_->pending.empty()) return;
    click = std::move(inbox_->pending.front());
    inbox_->pending.pop_front();
  }
  if (!Opaque(click.session) || !Opaque(click.token)) return;
  if (click.session != session_) return;
  // Claim before asking Dart. A COM call and a toast event can both arrive.
  if (!Retire(click.token)) return;
  auto args = std::make_unique<V>(
      Map{{V("session"), V(session_)}, {V("token"), V(click.token)}});
  if (click.from == From::dismissal || click.from == From::failure) {
    const auto name = click.from == From::failure ? "failed" : "dismissed";
    return methods_.InvokeMethod(name, std::move(args));
  }
  auto reply = std::make_unique<flutter::MethodResultFunctions<V>>(
      [weak = std::weak_ptr<Inbox>(inbox_), raise = desktop_.raise](const V* answer) {
        const auto accepted = std::get_if<bool>(answer);
        const auto inbox = weak.lock();
        if (accepted && *accepted && inbox && inbox->Live()) raise();
      },
      nullptr, nullptr);
  methods_.InvokeMethod("opened", std::move(args), std::move(reply));
}

}  // namespace notify
