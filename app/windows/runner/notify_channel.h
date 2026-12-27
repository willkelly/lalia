#ifndef RUNNER_NOTIFY_CHANNEL_H_
#define RUNNER_NOTIFY_CHANNEL_H_

#include <flutter/method_channel.h>
#include <windows.h>

#include <map>
#include <memory>

#include "notify_activation.h"
#include "notify_setup.h"
#include "notify_toast.h"

namespace notify {

struct Desktop {
  std::function<Link(Action)> setup;
  std::function<std::unique_ptr<Activation>(Queue)> listen;
  std::function<std::unique_ptr<Toasts>(Event)> toasts;
  std::function<bool()> wake;
  std::function<void()> raise;
  std::function<void()> foreign;
};

// One attachment of a chat shell at a time. Only the window thread calls
// the channel, including when a WinRT event comes from a different thread.
class Channel {
 public:
  static constexpr UINT kChanged = WM_APP + 3;
  Channel(flutter::BinaryMessenger* messenger, Desktop desktop);
  ~Channel();
  void Receive();
  void Detach();

 private:
  struct Inbox;
  using Result = std::unique_ptr<flutter::MethodResult<>>;
  void Handle(const flutter::MethodCall<>& call, Result result);
  void Check(Action action, Result result);
  void Stop();
  bool Retire(const std::string& token);

  flutter::MethodChannel<> methods_;
  Desktop desktop_;
  std::string session_;
  std::shared_ptr<Inbox> inbox_;
  std::unique_ptr<Activation> activation_;
  std::unique_ptr<Toasts> toasts_;
  std::map<std::string, std::string> slots_;  // chat -> current token
};

}  // namespace notify

#endif  // RUNNER_NOTIFY_CHANNEL_H_
