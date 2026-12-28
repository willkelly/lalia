#include "app_menu_channel.h"

#include "app_menu.h"

namespace {
const char* menu(MenuAction action) {
  g_autofree char* program = g_file_read_link("/proc/self/exe", nullptr);
  return app_menu(program, action);
}

void called(FlMethodChannel*, FlMethodCall* call, gpointer) {
  const auto* method = fl_method_call_get_name(call);
  MenuAction action;
  if (g_str_equal(method, "status")) {
    action = MenuAction::status;
  } else if (g_str_equal(method, "setEnabled")) {
    auto* args = fl_method_call_get_args(call);
    if (fl_value_get_type(args) != FL_VALUE_TYPE_BOOL) {
      fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
      return;
    }
    action = fl_value_get_bool(args) ? MenuAction::add : MenuAction::remove;
  } else {
    fl_method_call_respond_not_implemented(call, nullptr);
    return;
  }
  g_autoptr(FlValue) state = fl_value_new_string(menu(action));
  fl_method_call_respond_success(call, state, nullptr);
}
}  // namespace

void register_app_menu(FlView* view) {
  menu(MenuAction::refresh);
  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  g_autoptr(FlMethodChannel) channel = fl_method_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)),
      "lalia/app_menu", FL_METHOD_CODEC(codec));
  fl_method_channel_set_method_call_handler(channel, called, nullptr, nullptr);
}
