#include "voice_channel.h"

#include <flutter/standard_method_codec.h>

#include <array>
#include <utility>
#include <variant>

#ifdef LALIA_VOICE
#include "core_library.h"
#include "strong.h"
#include "voice_settings.h"
#include "voice_worker.h"
#include "wasapi_sound.h"
#include "wasapi_events.h"

// TakeVoice pinned this instance before starting the worker.
void wasapi::mic_failure(MicStage stage, HRESULT result) {
  using Log = void (*)(uint32_t, uint32_t);
  static const auto log = reinterpret_cast<Log>(
      GetProcAddress(PinnedCore(), "lalia_log_microphone"));
  if (log) log(static_cast<uint32_t>(stage), static_cast<uint32_t>(result));
}

VoiceLog voice_log() {
  static const auto write = reinterpret_cast<VoiceLog::Write>(
      GetProcAddress(PinnedCore(), "lalia_log_voice"));
  return {write, lalia_noise_heard};
}
#endif

namespace {
using List = flutter::EncodableList;
using Value = flutter::EncodableValue;

#ifdef LALIA_VOICE
bool TakeVoice(uint64_t session, uint64_t join, VoiceLines& lines) {
  using TakeSound = bool (*)(uint64_t, uint64_t, LaliaLine*);
  const auto core = PinnedCore();
  if (!core) return false;
  static const auto take =
      reinterpret_cast<TakeSound>(GetProcAddress(core, "lalia_take_voice"));
  return take && take(session, join, lines.data());
}
#endif

// The standard codec uses signed 32 or 64 bit integers. In particular the
// two reserved device indices must reach Dart as positive numbers.
Value Number(uint64_t value) { return Value(static_cast<int64_t>(value)); }

List Devices(const VoiceDevices& devices) {
  List rows;
  for (const auto& [index, device] : devices) {
    if (!device.monitor)
      rows.emplace_back(
          List{Number(index), Value(device.label), Value(device.port_label)});
  }
  return rows;
}

List Menu(const VoiceMenu& menu) {
  if (!menu.generation) return {Number(menu.revision)};
  const auto& effects = menu.effects;
  const auto speaker = menu.outputs.find(menu.plays);
  const bool waits = menu.plays == kNoDevice && !menu.read_failed;
  const bool mono = speaker != menu.outputs.end() && !speaker->second.stereo;
  return {Number(menu.revision),
          Number(menu.generation),
          Number(menu.output),
          Number(menu.input),
          Value(List{Value(effects.echo), Value(effects.noise),
                     Value(effects.level), Value(effects.positional),
                     Value(effects.strong)}),
          Value(waits  ? 0
                : mono ? 1
                       : 2),
          Value(Devices(menu.outputs)),
          Value(Devices(menu.inputs)),
          Value(menu.gone_output),
          Value(menu.gone_input),
          Value(menu.missing),
          Value(menu.read_failed),
          Value(menu.fallback)};
}

template <size_t N>
bool Numbers(const List* args, std::array<uint64_t, N>& fields) {
  if (!args || args->size() != N) return false;
  for (size_t i = 0; i < N; ++i) {
    const auto value = (*args)[i].TryGetLongValue();
    if (!value || *value < 0) return false;
    fields[i] = static_cast<uint64_t>(*value);
  }
  return true;
}

List Speaking(const VoiceSigns& signs) {
  List ids;
  for (const auto& id : signs.speaking) {
    std::string hex;
    for (const unsigned char byte : id) {
      constexpr char digits[] = "0123456789abcdef";
      hex += digits[byte >> 4];
      hex += digits[byte & 15];
    }
    ids.emplace_back(hex);
  }
  return {Number(signs.generation), Value(ids)};
}
}  // namespace

#ifdef LALIA_VOICE
VoiceChannel::VoiceChannel(flutter::BinaryMessenger* messenger, HWND window,
                           std::shared_ptr<MediaBus> bus,
                           std::shared_ptr<VoicePanel> panel)
    : VoiceChannel(
          messenger, panel,
          [window] { return PostMessageW(window, kChanged, 0, 0) != 0; },
          TakeVoice,
          [bus, panel, ini = VoiceIni{VoiceIniPath()}](
              const VoiceLines& lines) mutable {
            const auto read = ini.recall(*panel);
            voice_run(lines, bus, panel, *wasapi_sound());
            if (read) panel->write_down(read);
          }) {}
#endif

VoiceChannel::VoiceChannel(flutter::BinaryMessenger* messenger,
                           std::shared_ptr<VoicePanel> panel,
                           std::function<bool()> post, Take take,
                           VoiceRunner::Run run)
    : methods_(messenger, "lalia/voice",
               &flutter::StandardMethodCodec::GetInstance()),
      panel_(panel),
      runner_([panel, run = std::move(run)](const VoiceLines& lines) {
        run(lines);
        panel->sign({});
      }) {
  panel_->tells([this, post = std::move(post)] {
    // A burst needs only one message. Never put an object pointer in it:
    // the window can close while it is in the queue.
    if (!posted_.exchange(true) && !post()) posted_ = false;
  });
  methods_.SetMethodCallHandler([this, take = std::move(take)](const auto& call,
                                                               auto result) {
    const auto& method = call.method_name();
    const auto* arg = call.arguments();
    const auto* args = std::get_if<List>(arg);
    if (method == "joined") {
      std::array<uint64_t, 2> ids;
      VoiceLines lines;
      const bool taken = !draining_ && Numbers(args, ids) && ids[0] && ids[1] &&
                         take(ids[0], ids[1], lines);
      if (taken) {
        panel_->await_effects();
        runner_.start(lines);
      }
      return result->Success(Value(taken));
    }
    if (method == "devices")
      return result->Success(Value(Menu(panel_->read())));
    if (method == "applyAudio") {
      std::array<uint64_t, 4> fields;
      return result->Success(Value(
          Numbers(args, fields) && fields[2] <= UINT32_MAX &&
          fields[3] <= UINT32_MAX &&
          panel_->apply(fields[0], fields[1], static_cast<uint32_t>(fields[2]),
                        static_cast<uint32_t>(fields[3]))));
    }
    if (method == "signs") {
      told_ = {};
      Signs();
    } else if (method == "effects") {
      if (!args || args->size() != 5) return result->Error("invalid");
      for (const auto& item : *args)
        if (!std::holds_alternative<bool>(item))
          return result->Error("invalid");
      panel_->choose({std::get<bool>((*args)[0]), std::get<bool>((*args)[1]),
                      std::get<bool>((*args)[2]), std::get<bool>((*args)[3]),
                      std::get<bool>((*args)[4])});
    } else if (method == "tryStrong") {
      if (arg && !arg->IsNull()) return result->Error("invalid");
      panel_->retry_strong();
    } else if (method == "threshold") {
      const auto sure = !arg || arg->IsNull()
                            ? VoiceEar{}.sure
                            : arg->TryGetLongValue().value_or(-1);
      if (sure < 0 || sure > 100) return result->Error("invalid");
      ear_.sure = static_cast<int>(sure);
      panel_->listen(ear_);
    } else if (method == "levels") {
      const auto* on = std::get_if<bool>(arg);
      ear_.levels = on && *on;
      panel_->listen(ear_);
    } else {
      return result->NotImplemented();
    }
    result->Success();
  });
}

VoiceChannel::~VoiceChannel() {
  methods_.SetMethodCallHandler(nullptr);
  panel_->tells(nullptr);
  // VoiceRunner is destroyed first: it stops and joins before Flutter goes.
}

void VoiceChannel::Drain() {
  draining_ = true;
  runner_.stop();
}

void VoiceChannel::Changed() {
  // A change after this point will post another message.
  if (!posted_.exchange(false)) return;
  const auto menu = panel_->read();
  if (revision_ != menu.revision || !(effects_ == menu.effects)) {
    revision_ = menu.revision;
    effects_ = menu.effects;
    Tell("devices", Menu(menu));
  }
  Signs();
}

void VoiceChannel::Signs() {
  const auto now = panel_->signs();
  const auto before = std::exchange(told_, now);
  const bool joined = now.generation != before.generation;
  if (joined || now.speaking != before.speaking)
    Tell("speaking", Speaking(now));
  if (now.request != before.request || now.sending != before.sending)
    Tell("sending", {Number(now.request), Value(now.sending)});
  if (joined || now.noise != before.noise) Tell("noise", {Value(now.noise)});
  if (!now.microphone.empty() &&
      (joined || now.microphone != before.microphone))
    Tell("microphone", {Value(now.microphone)});
  if (now.level >= 0)
    Tell("level", {Number(now.request), Value(now.level), Value(now.sure)});
}

void VoiceChannel::Tell(const char* name, List args) {
  methods_.InvokeMethod(name, std::make_unique<Value>(std::move(args)));
}
