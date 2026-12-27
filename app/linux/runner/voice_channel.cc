#include "voice_channel.h"

#include <glib-unix.h>

#include "bell.h"
#include "core_library.h"
#include "pulse_sound.h"
#include "voice_devices.h"
#include "voice_runner.h"
#include "voice_worker.h"

namespace {
FlValue* devices(const VoiceDevices& items) {
  auto* result = fl_value_new_list();
  for (const auto& item : items) {
    const auto& device = item.second;
    if (device.monitor) continue;
    auto* row = fl_value_new_list();
    fl_value_append_take(row, fl_value_new_int(item.first));
    fl_value_append_take(row, fl_value_new_string(device.label.c_str()));
    fl_value_append_take(row, fl_value_new_string(device.port_label.c_str()));
    fl_value_append_take(result, row);
  }
  return result;
}

FlValue* menu(const VoiceMenu& current) {
  auto* result = fl_value_new_list();
  fl_value_append_take(result, fl_value_new_int(current.revision));
  if (!current.generation) return result;
  fl_value_append_take(result, fl_value_new_int(current.generation));
  fl_value_append_take(result, fl_value_new_int(current.output));
  fl_value_append_take(result, fl_value_new_int(current.input));
  const auto& effects = current.effects;
  auto* switches = fl_value_new_list();
  for (bool on : {effects.echo, effects.noise, effects.level, effects.positional,
                  effects.strong})
    fl_value_append_take(switches, fl_value_new_bool(on));
  fl_value_append_take(result, switches);
  const auto speaker = current.outputs.find(current.plays);
  const bool waits = current.plays == kNoDevice && !current.read_failed;
  const bool one = speaker != current.outputs.end() && !speaker->second.stereo;
  fl_value_append_take(result, fl_value_new_int(waits ? 0 : one ? 1 : 2));
  fl_value_append_take(result, devices(current.outputs));
  fl_value_append_take(result, devices(current.inputs));
  fl_value_append_take(result,
                       fl_value_new_string(current.gone_output.c_str()));
  fl_value_append_take(result, fl_value_new_string(current.gone_input.c_str()));
  fl_value_append_take(result, fl_value_new_bool(current.missing));
  fl_value_append_take(result, fl_value_new_bool(current.read_failed));
  fl_value_append_take(result, fl_value_new_bool(current.fallback));
  return result;
}

FlValue* list(std::initializer_list<FlValue*> items) {
  auto* result = fl_value_new_list();
  for (auto* item : items) fl_value_append_take(result, item);
  return result;
}

FlValue* speaking(const VoiceSigns& signs) {
  auto* ids = fl_value_new_list();
  for (const auto& id : signs.speaking) {
    std::string hex;
    for (const unsigned char byte : id) {
      constexpr char digits[] = "0123456789abcdef";
      hex += digits[byte >> 4];
      hex += digits[byte & 15];
    }
    fl_value_append_take(ids, fl_value_new_string(hex.c_str()));
  }
  return list({fl_value_new_int(signs.generation), ids});
}

bool apply(VoicePanel& panel, FlValue* args) {
  if (fl_value_get_type(args) != FL_VALUE_TYPE_LIST ||
      fl_value_get_length(args) != 4)
    return false;
  int64_t fields[4];
  for (size_t i = 0; i < 4; ++i) {
    auto* field = fl_value_get_list_value(args, i);
    if (fl_value_get_type(field) != FL_VALUE_TYPE_INT) return false;
    fields[i] = fl_value_get_int(field);
    if (fields[i] < 0 || (i >= 2 && fields[i] > UINT32_MAX)) return false;
  }
  return panel.apply(fields[0], fields[1], fields[2], fields[3]);
}

bool switches(FlValue* args, VoiceEffects& effects) {
  bool* const fields[] = {&effects.echo, &effects.noise, &effects.level,
                          &effects.positional, &effects.strong};
  if (fl_value_get_type(args) != FL_VALUE_TYPE_LIST ||
      fl_value_get_length(args) != 5)
    return false;
  for (size_t i = 0; i < 5; ++i) {
    auto* field = fl_value_get_list_value(args, i);
    if (fl_value_get_type(field) != FL_VALUE_TYPE_BOOL) return false;
    *fields[i] = fl_value_get_bool(field);
  }
  return true;
}

// Of [session, join].
bool take(FlValue* args, VoiceLines& lines) {
  if (fl_value_get_type(args) != FL_VALUE_TYPE_LIST ||
      fl_value_get_length(args) != 2)
    return false;
  int64_t numbers[2];
  for (size_t i = 0; i < 2; ++i) {
    auto* field = fl_value_get_list_value(args, i);
    if (fl_value_get_type(field) != FL_VALUE_TYPE_INT) return false;
    numbers[i] = fl_value_get_int(field);
  }
  return take_voice(numbers[0], numbers[1], lines);
}

struct Channel {
  const std::shared_ptr<VoicePanel> panel;
  Bell news;
  VoiceRunner runner;
  VoiceEar ear;
  FlMethodChannel* methods;
  guint watch = 0;
  // What the app knows.
  uint64_t revision = 0;
  VoiceEffects effects;
  VoiceSigns told;

  Channel(FlView* view, std::shared_ptr<MediaBus> bus,
          std::shared_ptr<VoicePanel> shown)
      : panel(std::move(shown)), runner([this, bus](const VoiceLines& lines) {
          panel->recall(gains());
          voice_run(lines, bus, panel, *pulse_sound());
          panel->write_down(gains());
          // Nothing of this join is true in the next one.
          panel->sign({});
        }) {
    panel->remember(gains());
    g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
    methods = fl_method_channel_new(
        fl_engine_get_binary_messenger(fl_view_get_engine(view)), "lalia/voice",
        FL_METHOD_CODEC(codec));
    fl_method_channel_set_method_call_handler(methods, action, this, nullptr);
    if (news.file() < 0) return;
    watch = g_unix_fd_add(news.file(), G_IO_IN, changed, this);
    panel->tells([this] { news.ring(); });
  }

  static std::string gains() {
    g_autofree char* file = g_build_filename(
        g_get_user_state_dir(), "lalia", "microphones", nullptr);
    return file;
  }

  ~Channel() {
    panel->tells(nullptr);
    if (watch) g_source_remove(watch);
    fl_method_channel_set_method_call_handler(methods, nullptr, nullptr,
                                              nullptr);
    g_object_unref(methods);
  }

  static gboolean changed(int, GIOCondition, gpointer data) {
    auto& self = *static_cast<Channel*>(data);
    self.news.hear();
    const auto current = self.panel->read();
    if (self.revision != current.revision ||
        !(self.effects == current.effects)) {
      self.revision = current.revision;
      self.effects = current.effects;
      self.tell("devices", menu(current));
    }
    self.tell_signs();
    return G_SOURCE_CONTINUE;
  }

  void tell_signs() {
    auto now = panel->signs();
    const auto before = std::exchange(told, now);
    if (now.generation != before.generation || now.speaking != before.speaking)
      tell("speaking", speaking(now));
    if (now.request != before.request || now.sending != before.sending)
      tell("sending", list({fl_value_new_int(now.request),
                            fl_value_new_bool(now.sending)}));
    // 2 is a computer that is too slow for the strong noise suppression, 3 a
    // fault. Then the light one is heard.
    if (now.generation != before.generation || now.noise != before.noise)
      tell("noise", list({fl_value_new_int(now.noise)}));
    if (!now.microphone.empty() && (now.generation != before.generation ||
                                    now.microphone != before.microphone))
      tell("microphone", list({fl_value_new_string(now.microphone.c_str())}));
    if (now.level >= 0)
      tell("level",
           list({fl_value_new_int(now.request), fl_value_new_int(now.level),
                 fl_value_new_int(now.sure)}));
  }

  void tell(const char* what, FlValue* taken) {
    g_autoptr(FlValue) value = taken;
    fl_method_channel_invoke_method(methods, what, value, nullptr, nullptr,
                                    nullptr);
  }

  static void action(FlMethodChannel*, FlMethodCall* call, gpointer data) {
    auto& self = *static_cast<Channel*>(data);
    auto* method = fl_method_call_get_name(call);
    auto* args = fl_method_call_get_args(call);
    g_autoptr(FlValue) result = nullptr;
    if (g_str_equal(method, "devices")) {
      result = menu(self.panel->read());
    } else if (g_str_equal(method, "signs")) {
      // Whoever begins to listen has heard nothing of what holds now.
      self.told = {};
      self.tell_signs();
    } else if (g_str_equal(method, "applyAudio")) {
      result = fl_value_new_bool(apply(*self.panel, args));
    } else if (g_str_equal(method, "effects")) {
      VoiceEffects effects;
      if (!switches(args, effects)) {
        fl_method_call_respond_error(call, "invalid", nullptr, nullptr,
                                     nullptr);
        return;
      }
      self.panel->choose(effects);
    } else if (g_str_equal(method, "tryStrong")) {
      if (fl_value_get_type(args) != FL_VALUE_TYPE_NULL) {
        fl_method_call_respond_error(call, "invalid", nullptr, nullptr,
                                     nullptr);
        return;
      }
      self.panel->retry_strong();
    } else if (g_str_equal(method, "threshold")) {
      // Null leaves it to the app.
      const bool own = fl_value_get_type(args) == FL_VALUE_TYPE_INT;
      const auto sure = own ? fl_value_get_int(args) : VoiceEar{}.sure;
      if ((!own && fl_value_get_type(args) != FL_VALUE_TYPE_NULL) || sure < 0 ||
          sure > 100) {
        fl_method_call_respond_error(call, "invalid", nullptr, nullptr,
                                     nullptr);
        return;
      }
      self.ear.sure = static_cast<int>(sure);
      self.panel->listen(self.ear);
    } else if (g_str_equal(method, "levels")) {
      self.ear.levels = fl_value_get_type(args) == FL_VALUE_TYPE_BOOL &&
                        fl_value_get_bool(args);
      self.panel->listen(self.ear);
    } else if (g_str_equal(method, "joined")) {
      VoiceLines lines;
      const bool taken = self.watch && take(args, lines);
      if (taken) {
        self.panel->await_effects();
        self.runner.start(lines);
      }
      result = fl_value_new_bool(taken);
    } else {
      fl_method_call_respond_not_implemented(call, nullptr);
      return;
    }
    fl_method_call_respond_success(call, result, nullptr);
  }
};
}  // namespace

void register_voice(FlView* view, std::shared_ptr<MediaBus> bus,
                    std::shared_ptr<VoicePanel> panel) {
  g_object_set_data_full(
      G_OBJECT(view), "lalia-voice", new Channel(view, bus, panel),
      [](gpointer data) { delete static_cast<Channel*>(data); });
}

void cancel_voice(FlView* view) {
  static_cast<Channel*>(g_object_get_data(G_OBJECT(view), "lalia-voice"))
      ->runner.stop();
}

void finish_voice(FlView* view) {
  static_cast<Channel*>(g_object_get_data(G_OBJECT(view), "lalia-voice"))
      ->runner.finish();
}
