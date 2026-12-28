#include "talk_portal_channel.h"

#include "talk_portal.h"

namespace {
constexpr char kData[] = "lalia-talk-portal";

bool supported() {
  const char* desktop = g_getenv("XDG_CURRENT_DESKTOP");
  if (!desktop) return false;
  g_auto(GStrv) names = g_strsplit(desktop, ":", -1);
  for (auto p = names; *p; ++p)
    if (!g_ascii_strcasecmp(*p, "GNOME") || !g_ascii_strcasecmp(*p, "niri"))
      return true;
  return false;
}

// Linux evdev + 8. Do not grab a system action (in particular mic mute
// on F20), a symbol shared with another key or one that varies by group.
std::string preferred(GdkKeymap* map, int64_t number) {
  if (!supported() || number < 2 || number > 24 || number == 10) return {};
  const guint code = number <= 10 ? 66 + number
                     : number <= 12 ? 84 + number
                                    : 178 + number;
  g_autofree GdkKeymapKey* keys = nullptr;
  g_autofree guint* symbols = nullptr;
  int count = 0;
  if (!gdk_keymap_get_entries_for_keycode(map, code, &keys, &symbols, &count))
    return {};
  guint symbol = 0;
  for (int i = 0; i < count; ++i) {
    if (keys[i].level != 0) continue;
    if (!symbols[i] || (symbol && symbols[i] != symbol)) return {};
    symbol = symbols[i];
  }
  if (!symbol) return {};
  g_autofree GdkKeymapKey* sources = nullptr;
  if (!gdk_keymap_get_entries_for_keyval(map, symbol, &sources, &count))
    return {};
  for (int i = 0; i < count; ++i)
    if (sources[i].level == 0 && sources[i].keycode != code) return {};
  if (symbol == GDK_KEY_F1 + number - 1) return "F" + std::to_string(number);
  if (symbol == GDK_KEY_Tools ||
      (symbol >= GDK_KEY_Launch5 && symbol <= GDK_KEY_Launch9))
    return std::string("XF86") + gdk_keyval_name(symbol);
  return {};
}

// The number is only a suggestion for another silent test. Resolve the
// reserved keys for the explanation, but never request them in preferred().
FlValue* changed_key(GdkKeymap* map, const char* trigger) {
  if (!trigger || !*trigger) return fl_value_new_null();
  for (int n = 1; n <= 24; ++n) {
    const auto key = n == 1 || n == 10 ? "F" + std::to_string(n)
                                       : preferred(map, n);
    if (TalkPortal::matches(trigger, key)) return fl_value_new_int(n);
  }
  return fl_value_new_null();
}

struct Channel {
  FlMethodChannel* channel;
  GdkKeymap* map;
  gulong layout;
  TalkPortal portal{[this](int64_t generation, const char* kind, int64_t micros,
                           const char* reason, const char* trigger) {
    g_autoptr(FlValue) args = fl_value_new_list();
    fl_value_append_take(args, fl_value_new_int(generation));
    fl_value_append_take(args, fl_value_new_int(micros));
    fl_value_append_take(args, reason ? fl_value_new_string(reason)
                                      : fl_value_new_null());
    fl_value_append_take(args, changed_key(map, trigger));
    fl_method_channel_invoke_method(channel, kind, args, nullptr, nullptr,
                                    nullptr);
  }};

  explicit Channel(FlView* view) {
    g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
    channel = fl_method_channel_new(
        fl_engine_get_binary_messenger(fl_view_get_engine(view)),
        "org.lalia.lalia/talk_portal", FL_METHOD_CODEC(codec));
    fl_method_channel_set_method_call_handler(
        channel,
        [](FlMethodChannel*, FlMethodCall* call, gpointer data) {
          static_cast<Channel*>(data)->called(call);
        },
        this, nullptr);
    map = gdk_keymap_get_for_display(gtk_widget_get_display(GTK_WIDGET(view)));
    layout = g_signal_connect(
        map, "keys-changed", G_CALLBACK(+[](GdkKeymap*, Channel* self) {
          self->portal.keymap_changed();
        }),
        this);
  }

  ~Channel() {
    g_signal_handler_disconnect(map, layout);
    portal.lose("cancelled");
    fl_method_channel_set_method_call_handler(channel, nullptr, nullptr,
                                              nullptr);
    g_object_unref(channel);
  }

  void called(FlMethodCall* call) {
    const char* method = fl_method_call_get_name(call);
    auto* args = fl_method_call_get_args(call);
    if (g_str_equal(method, "unbind") &&
        fl_value_get_type(args) == FL_VALUE_TYPE_INT) {
      portal.unbind(fl_value_get_int(args));
      fl_method_call_respond_success(call, nullptr, nullptr);
      return;
    }
    if (!g_str_equal(method, "bind")) {
      fl_method_call_respond_not_implemented(call, nullptr);
      return;
    }
    if (fl_value_get_type(args) != FL_VALUE_TYPE_LIST ||
        fl_value_get_length(args) != 3) {
      fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
      return;
    }
    auto* generation = fl_value_get_list_value(args, 0);
    auto* key = fl_value_get_list_value(args, 1);
    auto* saved = fl_value_get_list_value(args, 2);
    const bool setup = fl_value_get_type(saved) == FL_VALUE_TYPE_NULL;
    if (fl_value_get_type(generation) != FL_VALUE_TYPE_INT ||
        fl_value_get_type(key) != FL_VALUE_TYPE_INT ||
        (!setup && fl_value_get_type(saved) != FL_VALUE_TYPE_STRING)) {
      fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
      return;
    }
    const char* restore = setup ? "" : fl_value_get_string(saved);
    const auto number = setup || *restore ? fl_value_get_int(key) : 0;
    g_object_ref(call);
    portal.bind(
        fl_value_get_int(generation),
        [this, number] { return preferred(map, number); }, restore,
        [this, call](const char* error, const char* trigger) {
          if (error) {
            g_autoptr(FlValue) actual = changed_key(map, trigger);
            fl_method_call_respond_error(call, error, nullptr, actual, nullptr);
          } else {
            g_autoptr(FlValue) actual = fl_value_new_string(trigger);
            fl_method_call_respond_success(call, actual, nullptr);
          }
          g_object_unref(call);
        });
  }
};
}  // namespace

void register_talk_portal(FlView* view) {
  g_object_set_data_full(G_OBJECT(view), kData, new Channel(view),
                         [](gpointer data) { delete static_cast<Channel*>(data); });
}

void close_talk_portal(FlView* view) {
  g_object_set_data(G_OBJECT(view), kData, nullptr);
}
