#include "notify.h"

#include <dlfcn.h>

#include <atomic>
#include <memory>
#include <thread>

#include "notifier.h"

namespace {
// tool/chime.py writes exactly this header and format.
constexpr gsize kWaveHeader = 44;

// The part of <pulse/simple.h> that one sound needs. PipeWire has it, too.
// The library is loaded when it is needed, so that Lalia also starts on a
// computer without it. Its binary interface has been the same since 2006.
struct SampleSpec {
  int format;
  uint32_t rate;
  uint8_t channels;
};
constexpr SampleSpec kChime = {3 /* S16LE */, 48000, 1};
constexpr int kPlayback = 1;

void play_samples(const char* samples, gsize size) {
  void* pulse = dlopen("libpulse-simple.so.0", RTLD_NOW | RTLD_LOCAL);
  if (!pulse) return;
  auto* open = reinterpret_cast<void* (*)(
      const char* server, const char* name, int direction, const char* device,
      const char* stream, const SampleSpec*, const void* map,
      const void* buffer, int* error)>(dlsym(pulse, "pa_simple_new"));
  auto* write = reinterpret_cast<int (*)(void*, const void*, size_t, int*)>(
      dlsym(pulse, "pa_simple_write"));
  auto* drain = reinterpret_cast<int (*)(void*, int*)>(
      dlsym(pulse, "pa_simple_drain"));
  auto* close =
      reinterpret_cast<void (*)(void*)>(dlsym(pulse, "pa_simple_free"));
  if (!open || !write || !drain || !close) return;
  void* stream = open(nullptr, "Lalia", kPlayback, nullptr, "New message",
                      &kChime, nullptr, nullptr, nullptr);
  if (!stream) return;
  if (write(stream, samples, size, nullptr) == 0) drain(stream, nullptr);
  close(stream);
}

// One short sound at a time. Without a sound server nothing happens. A server
// that does not answer holds only the thread, and Lalia still ends.
class Chime {
 public:
  explicit Chime(std::string file) : file_(std::move(file)) {}

  void play() {
    if (playing_->exchange(true)) return;
    std::thread([playing = playing_, file = file_] {
      g_autofree char* wave = nullptr;
      gsize size = 0;
      if (g_file_get_contents(file.c_str(), &wave, &size, nullptr) &&
          size > kWaveHeader)
        play_samples(wave + kWaveHeader, size - kWaveHeader);
      *playing = false;
    }).detach();
  }

 private:
  const std::string file_;
  const std::shared_ptr<std::atomic_bool> playing_ =
      std::make_shared<std::atomic_bool>(false);
};

struct Notifications {
  FlView* view;
  FlMethodChannel* channel;
  Chime chime;
  Notifier notifier;

  Notifications(FlView* view, GDBusConnection* bus, const std::string& sound)
      : view(view),
        chime(sound),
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
    const auto* method = fl_method_call_get_name(call);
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
