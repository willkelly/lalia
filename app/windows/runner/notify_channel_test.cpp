// Use real method envelopes and a recording desktop. No Windows services.
#include "notify_channel.h"

#include <flutter/standard_method_codec.h>

#include <cstdio>
#include <cstdlib>
#include <set>
#include <utility>
#include <vector>

namespace {
using namespace notify;
using Map = flutter::EncodableMap;
using V = flutter::EncodableValue;
using Bytes = std::vector<uint8_t>;
const auto& codec = flutter::StandardMethodCodec::GetInstance();
const std::string a(16, 'a'), b(16, 'b'), first(16, '1'), second(16, '2');

void Check(bool ok, const char* why) {
  if (ok) return;
  std::fprintf(stderr, "Notification channel: %s\n", why);
  std::exit(1);
}

Bytes Message(const char* name, const Map& args) {
  return *codec.EncodeMethodCall(
      flutter::MethodCall<>(name, std::make_unique<V>(args)));
}

Map Pair(const std::string& session, const std::string& token) {
  return {{V("session"), V(session)}, {V("token"), V(token)}};
}

Map Show(const std::string& session, const std::string& token, bool fresh) {
  auto args = Pair(session, token);
  args.emplace(V("chat"), V("one"));
  args.emplace(V("title"), V("A"));
  args.emplace(V("body"), V("A <&> (spoiler)"));
  args.emplace(V("fresh"), V(fresh));
  args.emplace(V("ring"), V(true));
  return args;
}

struct Dart final : flutter::BinaryMessenger {
  flutter::BinaryMessageHandler handler;
  mutable std::vector<Bytes> events;
  mutable flutter::BinaryReply answer;

  void SetMessageHandler(const std::string& channel,
                         flutter::BinaryMessageHandler next) override {
    Check(channel == "lalia/notify", "registration");
    handler = std::move(next);
  }
  void Send(const std::string& channel, const uint8_t* data, size_t size,
            flutter::BinaryReply reply) const override {
    Check(channel == "lalia/notify", "event channel");
    events.emplace_back(data, data + size);
    answer = std::move(reply);
  }
  void Call(const char* name, const Map& args, const V& expected = V()) {
    const auto request = Message(name, args);
    int replies = 0;
    handler(request.data(), request.size(), [&](const uint8_t* data, size_t n) {
      ++replies;
      Check(n && Bytes(data, data + n) == *codec.EncodeSuccessEnvelope(&expected),
            name);
    });
    Check(replies == 1, "one reply");
  }
  void Status(const std::string& session, const char* state, bool installed,
              bool moved = false) {
    Call("status", {{V("session"), V(session)}},
         V(Map{{V("state"), V(state)}, {V("installed"), V(installed)},
               {V("moved"), V(moved)}}));
  }
  void Refused(const std::string& session, const char* code) {
    const auto request = Message("status", {{V("session"), V(session)}});
    const auto expected = codec.EncodeErrorEnvelope(code);
    int replies = 0;
    handler(request.data(), request.size(), [&](const uint8_t* data, size_t n) {
      ++replies;
      Check(n && Bytes(data, data + n) == *expected, code);
    });
    Check(replies == 1, "one refusal");
  }
  void Accept(bool accepted) {
    const V value(accepted);
    auto bytes = codec.EncodeSuccessEnvelope(&value);
    auto reply = std::move(answer);
    Check(bool(reply), "Dart must decide before a raise");
    reply(bytes->data(), bytes->size());
  }
};

struct Registration final : Activation {
  explicit Registration(int& count) : revoked(count) {}
  ~Registration() override { ++revoked; }
  int& revoked;
};

struct Screen final : Toasts {
  explicit Screen(Permission& setting) : permission(setting) {}
  Permission& permission;
  std::set<std::string> visible;
  Permission Check() override { return permission; }
  Delivery Show(const std::string&, const std::string& id,
                const std::string&, const std::string&, bool fresh,
                bool ring) override {
    if (fresh) {
      if (!visible.empty()) return Delivery::failed;
      visible.insert(id);
    } else if (ring || !visible.count(id)) {
      return Delivery::failed;
    }
    return Delivery::shown;
  }
  void Close(const std::string&, const std::string& id) override {
    visible.erase(id);
  }
};
}  // namespace

void CheckNotifyChannel() {
  Dart dart;
  Queue com;
  Event event;
  Link link = Link::absent;
  Permission setting = Permission::ready;
  bool available = false, awake = false;
  int revoked = 0, raised = 0, foreign = 0;
  std::vector<Problem> reports;
  int checks = 0, flashes = 0;
  Desktop desktop{
      [&](Action action, Problem& problem) {
        ++checks;
        Check(action == Action::status, "observing never changes the shortcut");
        if (link == Link::unavailable) problem = {Step::programs, 5};
        return link;
      },
      [&](Queue queue) -> std::unique_ptr<Activation> {
        if (!available) return nullptr;
        com = std::move(queue);
        return std::make_unique<Registration>(revoked);
      },
      [&](Event send) {
        event = std::move(send);
        return std::make_unique<Screen>(setting);
      },
      [&] { return awake; }, [&] { ++raised; }, [&] { ++foreign; }, S_OK,
      [&](Problem problem) {
        reports.push_back(problem);
        return true;
      },
      [&] { ++flashes; }};
  {
    auto failed = desktop;
    failed.identity = E_ACCESSDENIED;
    Channel channel(&dart, std::move(failed));
    dart.Status(a, "unavailable", false);
    dart.Call("enable", {{V("session"), V(a)}},
              V(Map{{V("state"), V("unavailable")}, {V("installed"), V(false)},
                    {V("moved"), V(false)}}));
    Check(!checks && reports.size() == 1 &&
              reports.back().step == Step::identity &&
              reports.back().code == static_cast<std::uint32_t>(E_ACCESSDENIED),
          "identity failure must block setup and report the HRESULT once");
  }
  {
    Channel channel(&dart, std::move(desktop));
    dart.Status(a, "absent", false);
    Check(reports.size() == 1, "absence is normal");
    dart.Refused("invalid", "session");
    dart.Refused(b, "detached");
    Check(reports.size() == 3 && reports[1].step == Step::session &&
              reports[2].step == Step::detached && checks == 1,
          "session refusal must precede setup");
    link = Link::unavailable;
    dart.Status(a, "unavailable", false);
    dart.Status(a, "unavailable", false);
    Check(reports.size() == 4 && reports.back().step == Step::programs &&
              reports.back().code == 5,
          "report a failed lookup once across automatic checks");
    link = Link::absent;
    dart.Status(a, "absent", false);
    link = Link::unavailable;
    dart.Status(a, "unavailable", false);
    Check(reports.size() == 5, "new failure after recovery");
    link = Link::damaged;
    dart.Status(a, "damaged", false);
    link = Link::installed;
    dart.Status(a, "unavailable", true);
    available = true;
    link = Link::moved;
    dart.Status(a, "ready", true, true);
    dart.Call("show", Show(a, first, true), V(true));
    dart.Call("show", Show(a, first, false), V(true));
    Check(flashes == 1, "only the fresh notification asks for a flash");
    // The queue cannot wake. Only a click for this session can fail COM.
    Check(com({b, first, From::activator}) && foreign == 1 &&
              !com({a, first, From::activator}),
          "foreign COM returns success and logs once");
    channel.Receive();
    Check(dart.events.empty(), "no foreign activation or pending failed wake");
    awake = true;
    dart.Call("show", Show(a, second, true), V(true));
    dart.Call("close", Pair(a, first));
    event(a, first, ToastEvent::opened);
    channel.Receive();
    Check(dart.events.empty(), "old callback after replacement");
    Check(com({a, second, From::activator}), "local COM queued");
    event(a, second, ToastEvent::opened);
    channel.Receive();
    channel.Receive();
    Check(dart.events.size() == 1 &&
              dart.events.back() == Message("opened", Pair(a, second)) &&
              !raised, "claim once before asking Dart");
    dart.Accept(false);
    Check(!raised, "no raise on refusal");
    dart.Call("show", Show(a, second, false), V(false));
    dart.Call("show", Show(a, first, true), V(true));
    event(a, first, ToastEvent::opened);
    Check(com({a, first, From::activator}), "event before COM");
    channel.Receive();
    channel.Receive();
    dart.Accept(true);
    Check(raised == 1 && dart.events.size() == 2, "one raise");
    dart.Call("show", Show(a, second, true), V(true));
    event(a, second, ToastEvent::dismissed);
    channel.Receive();
    Check(dart.events.back() == Message("dismissed", Pair(a, second)),
          "dismiss only");
    dart.Call("show", Show(a, first, true), V(true));
    event(a, first, ToastEvent::failed);
    channel.Receive();
    Check(dart.events.back() == Message("failed", Pair(a, first)),
          "ask Dart to recheck after an asynchronous failure");
    dart.Call("show", Show(a, second, true), V(true));
    event(a, second, ToastEvent::opened);
    channel.Receive();
    auto late = com;
    dart.Call("detach", {{V("session"), V(a)}});
    dart.Status(b, "ready", true, true);
    dart.Accept(true);
    Check(!late({a, second, From::activator}) && raised == 1 && revoked == 1,
          "late callback or answer after switch");
    setting = Permission::policy;
    dart.Status(b, "policy", true, true);
    Check(revoked == 2 && !com({b, first, From::activator}),
          "revoke after permission loss");
    setting = Permission::ready;
    dart.Status(b, "ready", true, true);
  }
  Check(!dart.handler && revoked == 3 && !com({b, first, From::activator}),
        "revoke exactly once on exit");
}
