#include "app_sound_channel.h"

#include "app_sound.h"
#include "core_library.h"

namespace {
using Apps = std::optional<std::vector<ListedApp>>;

void look(GTask* task, gpointer, gpointer window, GCancellable*) {
  auto* apps = new Apps(sound_apps(GPOINTER_TO_UINT(window)));
  g_task_return_pointer(task, apps, [](gpointer data) {
    delete static_cast<Apps*>(data);
  });
}

void answer(GObject*, GAsyncResult* result, gpointer data) {
  g_autoptr(FlMethodCall) call = FL_METHOD_CALL(data);
  auto* apps =
      static_cast<Apps*>(g_task_propagate_pointer(G_TASK(result), nullptr));
  const auto found = std::move(*apps);
  delete apps;
  if (!found) {
    fl_method_call_respond_error(call, "server", nullptr, nullptr, nullptr);
    return;
  }
  g_autoptr(FlValue) list = fl_value_new_list();
  for (const auto& [app, plays, window] : *found) {
    auto* row = fl_value_new_list();
    fl_value_append_take(row, fl_value_new_string(app.name.c_str()));
    fl_value_append_take(row, fl_value_new_string(app.program.c_str()));
    fl_value_append_take(row, fl_value_new_bool(plays));
    fl_value_append_take(row, fl_value_new_bool(window));
    fl_value_append_take(list, row);
  }
  fl_method_call_respond_success(call, list, nullptr);
}

// [session, number, name, program]. False: nobody can record it any more.
bool start(AppRecorder& recorder, FlValue* args) {
  if (fl_value_get_type(args) != FL_VALUE_TYPE_LIST ||
      fl_value_get_length(args) != 4)
    return false;
  int64_t numbers[2];
  std::string names[2];
  for (size_t i = 0; i < 2; ++i) {
    auto* number = fl_value_get_list_value(args, i);
    auto* name = fl_value_get_list_value(args, i + 2);
    if (fl_value_get_type(number) != FL_VALUE_TYPE_INT ||
        fl_value_get_type(name) != FL_VALUE_TYPE_STRING)
      return false;
    numbers[i] = fl_value_get_int(number);
    names[i] = fl_value_get_string(name);
  }
  LaliaLine line;
  if (!take_app_sound(numbers[0], numbers[1], line)) return false;
  recorder.start(line, numbers[1], {names[0], names[1]});
  return true;
}

struct Channel {
  AppRecorder recorder;
  FlMethodChannel* methods;

  explicit Channel(FlView* view) {
    g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
    methods = fl_method_channel_new(
        fl_engine_get_binary_messenger(fl_view_get_engine(view)),
        "lalia/app_sound", FL_METHOD_CODEC(codec));
    fl_method_channel_set_method_call_handler(methods, action, this, nullptr);
  }

  ~Channel() {
    fl_method_channel_set_method_call_handler(methods, nullptr, nullptr,
                                              nullptr);
    g_object_unref(methods);
  }

  static void action(FlMethodChannel*, FlMethodCall* call, gpointer data) {
    auto& self = *static_cast<Channel*>(data);
    const auto* method = fl_method_call_get_name(call);
    if (g_str_equal(method, "apps")) {
      g_autoptr(GTask) task =
          g_task_new(nullptr, nullptr, answer, g_object_ref(call));
      // The process that has the window, if there is one.
      auto* window = fl_method_call_get_args(call);
      if (fl_value_get_type(window) == FL_VALUE_TYPE_INT)
        g_task_set_task_data(
            task, GUINT_TO_POINTER(fl_value_get_int(window)), nullptr);
      g_task_run_in_thread(task, look);
    } else if (!g_str_equal(method, "record")) {
      fl_method_call_respond_not_implemented(call, nullptr);
    } else if (start(self.recorder, fl_method_call_get_args(call))) {
      fl_method_call_respond_success(call, nullptr, nullptr);
    } else {
      fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
    }
  }
};
}  // namespace

void register_app_sound(FlView* view) {
  g_object_set_data_full(
      G_OBJECT(view), "lalia-app-sound", new Channel(view),
      [](gpointer data) { delete static_cast<Channel*>(data); });
}

void finish_app_sound(FlView* view) {
  static_cast<Channel*>(g_object_get_data(G_OBJECT(view), "lalia-app-sound"))
      ->recorder.finish();
}
