#include "talk_portal_channel.h"

#include "talk_portal.h"

namespace {
constexpr char kData[] = "lalia-talk-portal";

bool desktop_is(const char* wanted) {
  const char* desktop = g_getenv("XDG_CURRENT_DESKTOP");
  if (!desktop) return false;
  g_auto(GStrv) names = g_strsplit(desktop, ":", -1);
  for (auto p = names; *p; ++p)
    if (!g_ascii_strcasecmp(*p, wanted)) return true;
  return false;
}

// Linux evdev + 8. Do not grab a system action (in particular mic mute
// on F20), a symbol shared with another key or one that varies by group.
std::string preferred(GdkKeymap* map, int64_t number) {
  if ((!desktop_is("GNOME") && !desktop_is("niri")) || number < 2 ||
      number > 24 || number == 10)
    return {};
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

// Resolve reserved keys for an explanation, never for a binding.
FlValue* changed_key(GdkKeymap* map, const char* trigger) {
  if (!trigger || !*trigger) return fl_value_new_null();
  if (TalkPortal::matches(trigger, "F1")) return fl_value_new_int(1);
  if (TalkPortal::matches(trigger, "F10")) return fl_value_new_int(10);
  const auto key = TalkPortal::key_for(
      trigger, [map](int n) { return preferred(map, n); });
  if (key) return fl_value_new_int(key);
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
    const bool configure = g_str_equal(method, "configure");
    if (!configure && !g_str_equal(method, "bind")) {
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
        (!setup && (configure || fl_value_get_type(saved) != FL_VALUE_TYPE_STRING))) {
      fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
      return;
    }
    const char* restore = setup ? "" : fl_value_get_string(saved);
    const auto requested = fl_value_get_int(key);
    const int number = (setup || *restore) && requested >= 2 && requested <= 24
                           ? static_cast<int>(requested)
                           : 0;
    g_object_ref(call);
    portal.bind(
        fl_value_get_int(generation), number,
        [this](int n) { return preferred(map, n); }, restore,
        [this, call](const char* error, const char* trigger) {
          if (error) {
            if (g_str_equal(error, "unsupported") && desktop_is("GNOME"))
              error = "unsupportedGnome";
            g_autoptr(FlValue) actual = changed_key(map, trigger);
            fl_method_call_respond_error(call, error, nullptr, actual, nullptr);
          } else {
            g_autoptr(FlValue) actual = fl_value_new_list();
            fl_value_append_take(actual, changed_key(map, trigger));
            fl_value_append_take(actual, fl_value_new_string(trigger));
            fl_method_call_respond_success(call, actual, nullptr);
          }
          g_object_unref(call);
        },
        configure);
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
