// Real Flutter method calls and worker ownership, with invented lines and
// panel snapshots. No engine, profiles, devices or sound.
#include "voice_channel.h"

#include <flutter/standard_method_codec.h>

#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <mutex>
#include <thread>
#include <variant>

namespace {
using List = flutter::EncodableList;
using Value = flutter::EncodableValue;
using Bytes = std::vector<uint8_t>;

void Check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "voice channel: %s\n", what);
  std::exit(1);
}

class App : public flutter::BinaryMessenger {
 public:
  void SetMessageHandler(const std::string& channel,
                         flutter::BinaryMessageHandler next) override {
    Check(channel == "lalia/voice" && std::this_thread::get_id() == window,
          "register on window");
    handler = std::move(next);
  }

  void Send(const std::string& channel, const uint8_t* bytes, size_t size,
            flutter::BinaryReply) const override {
    Check(channel == "lalia/voice" && std::this_thread::get_id() == window,
          "tell on window");
    sent.emplace_back(bytes, bytes + size);
  }

  Bytes Message(const char* name, const Value& args) const {
    return *codec.EncodeMethodCall(
        flutter::MethodCall<>(name, std::make_unique<Value>(args)));
  }

  void Expect(const char* name, const Value& args, const Bytes& expected) {
    const auto message = Message(name, args);
    int replies = 0;
    handler(message.data(), message.size(), [&](const uint8_t* data, size_t n) {
      ++replies;
      Check(n == expected.size() && (!n || Bytes(data, data + n) == expected),
            name);
    });
    Check(replies == 1, "one reply");
  }

  void Call(const char* name, const Value& args = Value(),
            const Value& answer = Value()) {
    Expect(name, args, *codec.EncodeSuccessEnvelope(&answer));
  }

  void Invalid(const char* name, const Value& args) {
    Expect(name, args, *codec.EncodeErrorEnvelope("invalid"));
  }

  const std::thread::id window = std::this_thread::get_id();
  const flutter::StandardMethodCodec& codec =
      flutter::StandardMethodCodec::GetInstance();
  flutter::BinaryMessageHandler handler;
  mutable std::vector<Bytes> sent;
};

constexpr int64_t kJoin = 0x100000003;
constexpr int64_t kDefault = 0xffffffff;
constexpr int64_t kAbsent = 0xfffffffe;

void Panel() {
  App app;
  auto panel = std::make_shared<VoicePanel>();
  int posts = 0;
  {
    VoiceChannel channel(
        &app, panel, [&] { return ++posts != 1; },
        [](uint64_t, uint64_t, VoiceLines&) { return false; },
        [](const VoiceLines&) { Check(false, "no offer"); });
    app.Expect("unknown", Value(), {});
    app.Call("devices", Value(), Value(List{Value(int64_t{0})}));
    app.Call("joined", Value(List{Value(1), Value(kJoin)}), Value(false));
    app.Call("levels", Value(true));
    app.Call("threshold", Value(int64_t{0}));
    app.Invalid("threshold", Value(101));
    app.Invalid("threshold", Value(-1));
    app.Invalid("threshold", Value(false));
    Check(panel->ear().levels && panel->ear().sure == 0, "keep threshold");
    app.Call("threshold");
    Check(panel->ear().sure == VoiceEar{}.sure, "automatic threshold");
    app.Call("levels", Value(false));
    Check(!panel->ear().levels, "levels off");

    const List legacy{Value(true), Value(true), Value(false), Value(true)};
    List switches = legacy;
    switches.emplace_back(false);
    app.Call("effects", Value(switches));
    Check(panel->chosen() == VoiceEffects{true, true, false, true, false},
          "light noise suppression");
    app.Invalid("effects", Value(legacy));
    app.Invalid("tryStrong", Value(false));
    app.Invalid("tryStrong", Value(List{}));
    app.Call("tryStrong");
    app.Invalid("effects", Value());
    app.Invalid("effects", Value(List{Value(true)}));
    app.Invalid("effects",
                Value(List{Value(false), Value(true), Value(true), Value(0)}));
    app.Invalid("effects", Value(List{Value(false), Value(true), Value(true),
                                      Value(false), Value(1)}));
    app.Invalid("effects", Value(List(6, Value(true))));
    Check(panel->chosen() == VoiceEffects{true, true, false, true, false},
          "keep effects");

    VoiceMenu menu;
    menu.generation = kJoin;
    menu.outputs[6] = {"sink", "jack", "Écoute", false, false, "USB"};
    menu.inputs[7] = {"source", "", "声", false, false};
    menu.inputs[8] = {"monitor", "", "Loop", false, true};
    menu.input = kNotConnected;
    menu.gone_input = "Gone";
    menu.missing = true;
    menu.plays = 6;
    panel->publish(menu);  // Posting failed. The next change must post again.
    panel->show(panel->chosen());
    VoiceSigns signs;
    signs.generation = kJoin;
    signs.request = 17;
    signs.sending = true;
    signs.microphone = "声";
    signs.speaking = {std::string(31, '\0') + '\xaf'};
    signs.noise = 3;
    signs.level = 87;
    signs.sure = 80;
    panel->sign(signs);
    Check(posts == 2 && app.sent.empty(), "coalesce changes");
    const Value devices(List{
        Value(int64_t{1}), Value(kJoin), Value(kDefault), Value(kAbsent),
        Value(switches), Value(1),
        Value(List{
            Value(List{Value(int64_t{6}), Value("Écoute"), Value("USB")})}),
        Value(List{Value(List{Value(int64_t{7}), Value("声"), Value("")})}),
        Value(""), Value("Gone"), Value(true), Value(false), Value(false)});
    app.Call("devices", Value(), devices);
    channel.Changed();
    const std::vector<Bytes> expected{
        app.Message("devices", devices),
        app.Message(
            "speaking",
            Value(List{Value(kJoin),
                       Value(List{Value(std::string(62, '0') + "af")})})),
        app.Message("sending", Value(List{Value(int64_t{17}), Value(true)})),
        app.Message("noise", Value(List{Value(3)})),
        app.Message("microphone", Value(List{Value("声")})),
        app.Message("level",
                    Value(List{Value(int64_t{17}), Value(87), Value(80)}))};
    Check(app.sent == expected, "device and sign notifications");
    app.sent.clear();
    channel.Changed();
    Check(app.sent.empty(), "no duplicate notification");
    app.Call("signs");
    Check(app.sent == std::vector<Bytes>(expected.begin() + 1, expected.end()),
          "new listener");
    app.sent.clear();
    signs.level = -1;
    signs.noise = 4;
    panel->sign(signs);
    channel.Changed();
    Check(app.sent == std::vector<Bytes>{
                          app.Message("noise", Value(List{Value(4)}))},
          "idle noise state");

    app.sent.clear();
    switches.back() = Value(true);
    app.Call("effects", Value(switches));
    panel->show(panel->chosen());
    channel.Changed();
    auto changed = std::get<List>(devices);
    changed[4] = Value(switches);
    Check(app.sent ==
              std::vector<Bytes>{app.Message("devices", Value(changed))},
          "strong alone updates devices at the same revision");

    const auto apply = [&](int64_t generation, int revision, int64_t input,
                           bool accepted) {
      app.Call("applyAudio",
               Value(List{Value(generation), Value(revision), Value(kDefault),
                          Value(input)}),
               Value(accepted));
    };
    apply(kJoin - 1, 1, 7, false);
    apply(kJoin, 0, 7, false);
    apply(kJoin, 1, 8, false);
    apply(kJoin, 1, -1, false);
    apply(kJoin, 1, 0x100000007, false);
    apply(kJoin, 1, 7, true);
    apply(kJoin, 1, 7, false);
    VoiceChoice choice;
    Check(panel->take(choice) && !choice.output && choice.input &&
              choice.input->name == "source",
          "worker receives choice");
    channel.Changed();
  }
  const auto before = posts;
  panel->sign({});
  Check(!app.handler && posts == before, "unregister both callbacks");
}

struct Signal {
  std::mutex mutex;
  std::condition_variable changed;
  bool ready = false;
  void Set() {
    std::lock_guard<std::mutex> lock(mutex);
    ready = true;
    changed.notify_one();
  }
  void Wait() {
    std::unique_lock<std::mutex> lock(mutex);
    changed.wait(lock, [&] { return ready; });
  }
};

struct End {
  Signal closed;
  int stopped = 0;
  int dropped = 0;
  LaliaLine Line() {
    LaliaLine line{};
    line.end = this;
    line.stop = [](void* data) {
      auto& end = *static_cast<End*>(data);
      ++end.stopped;
      end.closed.Set();
    };
    line.drop = [](void* data) { ++static_cast<End*>(data)->dropped; };
    return line;
  }
};

void Joins() {
  App app;
  auto panel = std::make_shared<VoicePanel>();
  End control, packets, next_control, next_packets;
  int attempts = 0;
  uint64_t offers = 0;
  int runs = 0;
  Signal began, resume;
  std::atomic<int> posts{0};
  {
    VoiceChannel channel(
        &app, panel,
        [&] {
          ++posts;
          return true;
        },
        [&](uint64_t session, uint64_t join, VoiceLines& lines) {
          ++attempts;
          if (session != 5 || join != kJoin + offers) return false;
          lines = offers++ == 0
                      ? VoiceLines{control.Line(), packets.Line()}
                      : VoiceLines{next_control.Line(), next_packets.Line()};
          return true;
        },
        [&](const VoiceLines& lines) {
          Check(std::this_thread::get_id() != app.window, "worker thread");
          if (++runs == 1) {
            Check(lines[0].end == &control && lines[1].end == &packets,
                  "both lines in order");
            VoiceSigns signs;
            signs.generation = kJoin;
            panel->sign(signs);
            began.Set();
            resume.Wait();
          } else {
            Check(
                lines[0].end == &next_control && lines[1].end == &next_packets,
                "new lines after show");
            next_control.closed.Wait();
            next_packets.closed.Wait();
          }
        });
    const Value first(List{Value(5), Value(kJoin)});
    const Value second(List{Value(5), Value(kJoin + 1)});
    app.Call("joined", Value(), Value(false));
    app.Call("joined", Value(List{Value(5)}), Value(false));
    app.Call("joined", Value(List{Value(false), Value(kJoin)}), Value(false));
    app.Call("joined", Value(List{Value(5), Value(-1)}), Value(false));
    Check(attempts == 0, "malformed join never takes");
    app.Call("joined", first, Value(true));
    began.Wait();
    app.Call("joined", first, Value(false));
    Check(posts == 1 && app.sent.empty(), "worker only posts");
    channel.Changed();
    Check(!app.sent.empty(), "window delivers");
    channel.Drain();
    Check(control.stopped == 1 && packets.stopped == 1 && !control.dropped &&
              !packets.dropped,
          "drain stops without waiting");
    app.Call("joined", second, Value(false));
    Check(attempts == 2, "drain refuses before taking");
    channel.Show();
    app.Call("joined", second, Value(true));
    resume.Set();
  }
  Check(offers == 2 && runs == 2 && panel->signs().generation == 0,
        "finish joins and clears signs");
  for (const auto* end : {&control, &packets, &next_control, &next_packets})
    Check(end->dropped == 1, "drop once");
}
}  // namespace

#ifdef _WIN32
void VoiceSettingsTest();
#endif

int main() {
  Panel();
  Joins();
#ifdef _WIN32
  VoiceSettingsTest();
#endif
  std::puts("Windows voice channel: methods, notices and joins passed");
}
