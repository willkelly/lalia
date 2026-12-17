#include "voice_channel.h"

#include <glib-unix.h>
#include <sys/socket.h>

#include <system_error>
#include <thread>

#include "voice_devices.h"
#include "voice_link.h"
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
    fl_value_append_take(row, fl_value_new_bool(device.stereo));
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
  fl_value_append_take(result, fl_value_new_bool(current.headphones));
  fl_value_append_take(result, devices(current.outputs));
  fl_value_append_take(result, devices(current.inputs));
  fl_value_append_take(result, fl_value_new_bool(current.read_failed));
  fl_value_append_take(result, fl_value_new_bool(current.fallback));
  return result;
}

bool apply(VoicePanel& panel, FlValue* args) {
  if (fl_value_get_type(args) != FL_VALUE_TYPE_LIST ||
      fl_value_get_length(args) != 5)
    return false;
  int64_t fields[4];
  for (size_t i = 0; i < 4; ++i) {
    auto* field = fl_value_get_list_value(args, i);
    if (fl_value_get_type(field) != FL_VALUE_TYPE_INT) return false;
    fields[i] = fl_value_get_int(field);
    if (fields[i] < 0 || (i >= 2 && fields[i] > UINT32_MAX)) return false;
  }
  auto* spatial = fl_value_get_list_value(args, 4);
  return fl_value_get_type(spatial) == FL_VALUE_TYPE_BOOL &&
         panel.apply(fields[0], fields[1], fields[2], fields[3],
                     fl_value_get_bool(spatial));
}

struct Channel {
  std::shared_ptr<VoicePanel> panel = std::make_shared<VoicePanel>();
  std::thread worker;
  VoiceLink link;
  FlMethodChannel* methods;
  guint watch = 0;

  Channel(FlView* view, std::shared_ptr<MediaBus> bus)
      : link(
            [this, bus](int control, int media) {
              try {
                worker = std::thread(voice_run, control, media, bus, panel);
              } catch (const std::system_error&) {
                shutdown(control, SHUT_RDWR);
                shutdown(media, SHUT_RDWR);
                return;
              }
              if (g_strcmp0(g_getenv("LALIA_VOICE_PROBE"), "1") == 0)
                g_printerr("Voice runner: authenticated peer on both lanes\n");
            },
            [this]() {
              if (worker.joinable()) worker.join();
            }) {
    g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
    methods = fl_method_channel_new(
        fl_engine_get_binary_messenger(fl_view_get_engine(view)), "lalia/voice",
        FL_METHOD_CODEC(codec));
    fl_method_channel_set_method_call_handler(methods, action, this, nullptr);
    if (panel->changed_fd() >= 0)
      watch = g_unix_fd_add(panel->changed_fd(), G_IO_IN, changed, this);
  }

  ~Channel() {
    if (watch) g_source_remove(watch);
    fl_method_channel_set_method_call_handler(methods, nullptr, nullptr,
                                              nullptr);
    g_object_unref(methods);
  }

  static gboolean changed(int, GIOCondition, gpointer data) {
    auto& self = *static_cast<Channel*>(data);
    g_autoptr(FlValue) value = menu(self.panel->read());
    fl_method_channel_invoke_method(self.methods, "devices", value, nullptr,
                                    nullptr, nullptr);
    return G_SOURCE_CONTINUE;
  }

  static void action(FlMethodChannel*, FlMethodCall* call, gpointer data) {
    auto& self = *static_cast<Channel*>(data);
    auto& link = self.link;
    auto* method = fl_method_call_get_name(call);
    auto* args = fl_method_call_get_args(call);
    g_autoptr(FlValue) result = nullptr;
    if (g_str_equal(method, "devices")) {
      result = menu(self.panel->read());
    } else if (g_str_equal(method, "applyAudio")) {
      result = fl_value_new_bool(apply(*self.panel, args));
    } else if (g_str_equal(method, "prepare")) {
      if (link.prepare()) result = fl_value_new_string(link.name().c_str());
    } else if (g_str_equal(method, "identify") &&
               fl_value_get_type(args) == FL_VALUE_TYPE_LIST &&
               fl_value_get_length(args) == 2) {
      auto* name = fl_value_get_list_value(args, 0);
      auto* child = fl_value_get_list_value(args, 1);
      if (fl_value_get_type(name) == FL_VALUE_TYPE_STRING &&
          fl_value_get_type(child) == FL_VALUE_TYPE_INT) {
        const auto pid = fl_value_get_int(child);
        result =
            fl_value_new_bool(pid > 0 && pid <= G_MAXINT &&
                              link.identify(fl_value_get_string(name), pid));
      }
    } else if (g_str_equal(method, "cancel") &&
               fl_value_get_type(args) == FL_VALUE_TYPE_STRING) {
      link.cancel(fl_value_get_string(args));
    } else {
      fl_method_call_respond_not_implemented(call, nullptr);
      return;
    }
    fl_method_call_respond_success(call, result, nullptr);
  }
};
}  // namespace

void register_voice(FlView* view, std::shared_ptr<MediaBus> bus) {
  g_object_set_data_full(
      G_OBJECT(view), "lalia-voice", new Channel(view, bus),
      [](gpointer data) { delete static_cast<Channel*>(data); });
}

void cancel_voice(FlView* view) {
  auto& link =
      static_cast<Channel*>(g_object_get_data(G_OBJECT(view), "lalia-voice"))
          ->link;
  link.cancel(link.name());
}
