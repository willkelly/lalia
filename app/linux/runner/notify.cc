#include "notify.h"

#include "chime.h"
#include "notifier.h"

namespace {
struct Notifications {
  FlView* view;
  FlMethodChannel* channel;
  Chime chime;
  Notifier notifier;

  Notifications(FlView* view, GDBusConnection* bus, const std::string& sound)
      : view(view),
        chime("libpulse-simple.so.0", sound,
              [this](const std::string& why) {
                if (!why.empty())
                  g_message("No message sound: %s", why.c_str());
                g_autoptr(FlValue) silent = fl_value_new_bool(!why.empty());
                fl_method_channel_invoke_method(channel, "silent", silent,
                                                nullptr, nullptr, nullptr);
              }),
        notifier(
            bus, APPLICATION_ID, sound,
            [this](const std::string& key, const std::string& token) {
              clicked(key, token);
            },
            [this] { chime.play(); }) {
    g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
    channel = fl_method_channel_new(
        fl_engine_get_binary_messenger(fl_view_get_engine(view)),
        "lalia/notify", FL_METHOD_CODEC(codec));
    fl_method_channel_set_method_call_handler(
        channel,
        [](FlMethodChannel*, FlMethodCall* call, gpointer self) {
          static_cast<Notifications*>(self)->called(call);
        },
        this, nullptr);
  }
  ~Notifications() {
    fl_method_channel_set_method_call_handler(channel, nullptr, nullptr,
                                              nullptr);
    g_object_unref(channel);
  }

  void clicked(const std::string& key, const std::string& token) {
    auto* window = gtk_widget_get_toplevel(GTK_WIDGET(view));
    if (!GTK_IS_WINDOW(window)) return;
    if (!token.empty())
      gtk_window_set_startup_id(GTK_WINDOW(window), token.c_str());
    gtk_window_present(GTK_WINDOW(window));
    g_autoptr(FlValue) chat = fl_value_new_string(key.c_str());
    fl_method_channel_invoke_method(channel, "opened", chat, nullptr, nullptr,
                                    nullptr);
  }

  void called(FlMethodCall* call) {
    auto* args = fl_method_call_get_args(call);
    const auto* method = fl_method_call_get_name(call);
    // A new Dart program or profile has missed what was told before.
    if (g_str_equal(method, "silent")) {
      g_autoptr(FlValue) silent = fl_value_new_bool(!chime.silence().empty());
      fl_method_call_respond_success(call, silent, nullptr);
      return;
    }
    auto text = [&](const char* name) {
      auto* value = fl_value_lookup_string(args, name);
      return value && fl_value_get_type(value) == FL_VALUE_TYPE_STRING
                 ? fl_value_get_string(value)
                 : nullptr;
    };
    if (fl_value_get_type(args) != FL_VALUE_TYPE_MAP || !text("chat")) {
      fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
      return;
    }
    auto flag = [&](const char* name) {
      auto* value = fl_value_lookup_string(args, name);
      return value && fl_value_get_type(value) == FL_VALUE_TYPE_BOOL &&
             fl_value_get_bool(value);
    };
    if (g_str_equal(method, "close")) {
      notifier.close(text("chat"));
    } else if (g_str_equal(method, "show") && text("title") && text("body")) {
      notifier.show(text("chat"), {text("title"), text("body"), flag("ring"),
                                   flag("fresh")});
    } else {
      fl_method_call_respond_not_implemented(call, nullptr);
      return;
    }
    fl_method_call_respond_success(call, nullptr, nullptr);
  }
};

constexpr const char* kData = "lalia-notifications";
}  // namespace

void register_notifications(FlView* view, GApplication* application) {
  g_autofree char* program = g_file_read_link("/proc/self/exe", nullptr);
  g_autofree char* folder = g_path_get_dirname(program ? program : ".");
  g_autofree char* sound = g_build_filename(
      folder, "data", "flutter_assets", "sounds", "message.wav", nullptr);
  g_object_set_data_full(
      G_OBJECT(view), kData,
      new Notifications(view, g_application_get_dbus_connection(application),
                        sound),
      [](gpointer data) { delete static_cast<Notifications*>(data); });
}

void close_notifications(FlView* view) {
  auto* all = static_cast<Notifications*>(
      g_object_get_data(G_OBJECT(view), kData));
  if (!all) return;
  all->notifier.close_all();
}
