// Real Flutter codecs, invented messages on both sides. No DLL or devices.
#include "player_channel.h"

#include <flutter/standard_method_codec.h>

#include <cstdio>
#include <cstdlib>
#include <thread>
#include <utility>
#include <variant>

namespace {
using Map = flutter::EncodableMap;
using V = flutter::EncodableValue;
using Bytes = std::vector<uint8_t>;
const auto& methods = flutter::StandardMethodCodec::GetInstance();
const auto& messages = flutter::StandardMessageCodec::GetInstance();
constexpr char kEvents[] = "lalia/player/events";

void Check(bool good, const char* why) {
  if (good) return;
  std::fprintf(stderr, "FAILED: %s\n", why);
  std::exit(1);
}

struct Messenger : flutter::BinaryMessenger {
  std::map<std::string, flutter::BinaryMessageHandler> handlers;
  mutable std::vector<Bytes> events;

  void SetMessageHandler(const std::string& channel,
                         flutter::BinaryMessageHandler handler) override {
    if (handler)
      handlers[channel] = std::move(handler);
    else
      handlers.erase(channel);
  }
  void Send(const std::string& channel, const uint8_t* bytes, size_t size,
            flutter::BinaryReply) const override {
    Check(channel == kEvents, "event channel");
    events.emplace_back(bytes, bytes + size);
  }
  std::shared_ptr<Bytes> Ask(const std::string& method, Map args = {}) {
    const auto request = methods.EncodeMethodCall(flutter::MethodCall<>(
        method, args.empty() ? nullptr : std::make_unique<V>(std::move(args))));
    auto reply = std::make_shared<Bytes>();
    const bool stream = method == "listen" || method == "cancel";
    handlers.at(stream ? kEvents : "lalia/player")(
        request->data(), request->size(),
        [reply, answered = false](const uint8_t* bytes, size_t size) mutable {
          Check(!answered, "one reply");
          answered = true;
          if (size)
            reply->assign(bytes, bytes + size);
          else
            reply->push_back(255);  // MissingPluginException.
        });
    return reply;
  }
};

struct Feed {
  LaliaFeed feed{nullptr, nullptr, nullptr, [](const LaliaFeed* value) {
                   ++reinterpret_cast<const Feed*>(value)->released;
                 }};
  mutable int released = 0;
  Map Opened(int64_t number) const {
    return {{V("call"), V(number)},
            {V("texture"), V(reinterpret_cast<int64_t>(&feed))},
            {V("duration_ms"), V(1024)},
            {V("width"), V(320)},
            {V("height"), V(180)},
            {V("audio"), V("none")}};
  }
};

Map Film(int id) {
  return {{V("player"), V(id)},
          {V("revision"), V(0)},
          {V("session"), V(1LL << 38)},
          {V("film"), V(41)},
          {V("size"), V(1LL << 33)}};
}
}  // namespace

int main() {
  Messenger dart;
  PlayerInbox inbox;
  std::vector<Map> sent;
  std::map<int64_t, const LaliaFeed*> textures;
  int64_t next = 1LL << 35;
  int wakes = 0;
  bool present = false, refuse_texture = false;
  const auto post = [&](Map map) {
    const auto bytes = messages.EncodeMessage(V(std::move(map)));
    return inbox.Post(bytes->data(), bytes->size());
  };
  const auto number = [&] { return sent.back().at(V("call")).LongValue(); };
  const auto ok = *methods.EncodeSuccessEnvelope();
  const auto closed = *methods.EncodeErrorEnvelope("closed");
  Feed a, b, refused, late, reopened, invalid, queued, gone;
  std::shared_ptr<Bytes> pending;
  {
    PlayerChannel channel(
        &dart, inbox, [&] { return ++wakes > 0; },
        [&](const uint8_t* bytes, size_t size) {
          if (!present) return false;
          sent.push_back(std::get<Map>(*messages.DecodeMessage(bytes, size)));
          return true;
        },
        [&](const LaliaFeed* feed) -> int64_t {
          if (refuse_texture) {
            feed->release(feed);
            return -1;
          }
          textures[++next] = feed;
          return next;
        },
        [&](int64_t texture) {
          const auto* feed = textures.at(texture);
          feed->release(feed);
          textures.erase(texture);
        });

    Check(*dart.Ask("open", Film(1)) == closed, "listener required");
    Check(*dart.Ask("listen") == ok, "listen");
    Check(*dart.Ask("open", Film(1)) == Bytes{255}, "absent DLL");
    present = true;
    Check(*dart.Ask("sleep", Film(1)) == Bytes{255}, "no private Dart method");
    auto args = Film(1);
    args[V("method")] = V("close");
    args[V("call")] = V(0);
    args[V("extra")] = V(flutter::EncodableList{});
    auto one = dart.Ask("open", args);
    const auto first = number();
    Check(first > 0 && sent.back().at(V("method")) == V("open") &&
              sent.back().at(V("size")).LongValue() == (1LL << 33) &&
              sent.back().at(V("extra")).IsNull(),
          "library call and flat arguments");
    auto two = dart.Ask("open", Film(2));
    const auto second = number();
    Check(*dart.Ask("open", Film(3)) == *methods.EncodeErrorEnvelope("busy"),
          "two players including pending opens");
    std::thread native([&] {
      Check(post(b.Opened(second)) && post(a.Opened(first)), "post opens");
    });
    native.join();
    Check(wakes == 1 && one->empty() && two->empty() && textures.empty(),
          "coalesced wake, no Flutter on the control thread");
    channel.Receive();
    auto expected = a.Opened(first);
    expected.erase(V("call"));
    expected[V("texture")] = V(next);
    const V surface(expected);
    Check(*one == *methods.EncodeSuccessEnvelope(&surface) && !two->empty() &&
              textures.at(next) == &a.feed && textures.at(next - 1) == &b.feed,
          "reply to the right open; expose only Flutter ids");

    for (int revision : {1, 2, 3, 2, 3}) {
      Map target{{V("player"), V(1)},
                 {V("revision"), V(revision)},
                 {V("position_ms"), V(240)},
                 {V("rate_milli"), V(1000)},
                 {V("playing"), V(false)}};
      auto reply = dart.Ask("target", target);
      target[V("method")] = V("target");
      target[V("call")] = V(number());
      Check(sent.back() == target, "leave replacement seeks to shared player");
      post({{V("call"), V(number())}});
      channel.Receive();
      Check(*reply == ok, "void target reply");
    }
    Map aligned{{V("event"), V("aligned")},
                {V("player"), V(1)},
                {V("revision"), V(3)},
                {V("at_us"), V(1LL << 39)}};
    post(aligned);
    channel.Receive();
    const V event(aligned);
    Check(dart.events.size() == 1 &&
              dart.events.back() == *methods.EncodeSuccessEnvelope(&event),
          "exact event envelope");
    auto volume = dart.Ask(
        "volume",
        {{V("player"), V(1)}, {V("level"), V(42)}, {V("muted"), V(true)}});
    Check(sent.back().at(V("muted")) == V(true), "volume mute");
    post({{V("call"), V(number())}});
    post({{V("event"), V("error")},
          {V("player"), V(1)},
          {V("revision"), V(3)},
          {V("kind"), V("playback")}});
    post(aligned);
    channel.Receive();
    Check(*volume == ok && a.released == 1 && !b.released &&
              dart.events.size() == 2,
          "failure ends only its own texture and events");

    auto unsupported = dart.Ask("open", Film(3));
    V format("AV1");
    post({{V("call"), V(number())},
          {V("refused"), V("unsupported")},
          {V("format"), format}});
    channel.Receive();
    Check(*unsupported ==
              *methods.EncodeErrorEnvelope("unsupported", "", &format),
          "preserve refusal details");
    auto choice = Film(3);
    choice[V("sound")] = V(2);
    choice[V("skip_1")] = V(true);
    auto sound = dart.Ask("open", choice);
    Check(sent.back().at(V("sound")).LongValue() == 2 &&
              sent.back().at(V("skip_1")) == V(true),
          "pass the sound choice and failed tracks");
    V track(int64_t{2});
    post({{V("call"), V(number())},
          {V("refused"), V("sound")},
          {V("sound"), track}});
    channel.Receive();
    Check(*sound == *methods.EncodeErrorEnvelope("sound", "", &track),
          "preserve the failed track number");
    refuse_texture = true;
    auto failure = dart.Ask("open", Film(4));
    post(refused.Opened(number()));
    channel.Receive();
    Check(*failure == *methods.EncodeErrorEnvelope("texture") &&
              refused.released == 1 &&
              sent.back().at(V("method")) == V("close") &&
              sent.back().at(V("player")).LongValue() == 4,
          "registration failure returns the feed and closes the player");
    refuse_texture = false;
    auto opening = dart.Ask("open", Film(5));
    const auto before = number();
    auto close = dart.Ask("close", {{V("player"), V(5)}});
    post(late.Opened(before));
    post({{V("call"), V(number())}});
    channel.Receive();
    Check(*opening == closed && *close == ok && late.released == 1 &&
              textures.size() == 1,
          "late open cannot resurrect closed player");
    post({{V("event"), V("error")}, {V("player"), V(2)}});
    Check(*dart.Ask("cancel") == ok && b.released == 1 && textures.empty(),
          "cancel closes remaining player");
    dart.Ask("listen");
    auto again = dart.Ask("open", Film(2));
    post(reopened.Opened(number()));
    channel.Receive();
    Check(!again->empty() && textures.count(next) &&
              textures.at(next) == &reopened.feed && dart.events.size() == 2,
          "a queued error cannot close a new player with the same id");
    auto asleep = dart.Ask("open", Film(3));
    const auto sleeping = number();
    channel.Sleep();
    Check(sent.back().at(V("method")) == V("sleep") && number() == 0,
          "sleep on control loop without a Dart request");
    post({{V("call"), V(sleeping)}, {V("refused"), V("asleep")}});
    post({{V("event"), V("error")},
          {V("player"), V(2)},
          {V("kind"), V("asleep")}});
    channel.Receive();
    Check(*asleep == *methods.EncodeErrorEnvelope("asleep") &&
              reopened.released == 1 && textures.empty() &&
              dart.events.size() == 3,
          "sleep ends both opening and visible players");
    auto bad = dart.Ask("open", Film(6));
    auto broken = invalid.Opened(number());
    broken.erase(V("height"));
    post(std::move(broken));
    channel.Receive();
    Check(*bad == *methods.EncodeErrorEnvelope("playback") &&
              invalid.released == 1 && textures.empty() &&
              sent.back().at(V("method")) == V("close"),
          "incomplete metadata cannot strand a native player");
    pending = dart.Ask("open", Film(7));
    post(queued.Opened(number()));
    Check(pending->empty(), "reply queued at teardown");
  }
  Check(*pending == closed && queued.released == 1 && dart.handlers.empty(),
        "window teardown");
  Check(!post(gone.Opened(99)) && gone.released == 1, "post after teardown");
  std::puts("Windows player channel: passed");
}
