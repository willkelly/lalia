#include "path_chooser.h"

#include <ctime>

namespace {

void zone_changed(GFileMonitor*, GFile*, GFile*, GFileMonitorEvent event,
                  gpointer data) {
  if (event != G_FILE_MONITOR_EVENT_CHANGES_DONE_HINT &&
      event != G_FILE_MONITOR_EVENT_CREATED &&
      event != G_FILE_MONITOR_EVENT_DELETED)
    return;
  // localtime_r need not reload the system zone on its own.
  tzset();
  fl_method_channel_invoke_method(FL_METHOD_CHANNEL(data), "timeZoneChanged",
                                  nullptr, nullptr, nullptr, nullptr);
}

// Only ask for a file manager's structured selection. Plain text, even
// when it looks like a local path, belongs to Flutter's text editor.
constexpr const char* kTypes[] = {"x-special/gnome-copied-files",
                                  "text/uri-list"};

FlValue* file_selection(GtkSelectionData* selection) {
  gint length;
  auto* bytes = gtk_selection_data_get_data_with_length(selection, &length);
  auto* text = reinterpret_cast<const gchar*>(bytes);
  if (!text || length <= 0 || length > 1024 * 1024 ||
      !g_utf8_validate(text, length, nullptr))
    return nullptr;
  return fl_value_new_string_sized(text, length);
}

void clipboard_targets(GtkClipboard* clipboard, GdkAtom* targets, gint count,
                       gpointer data) {
  g_autoptr(FlMethodCall) call = FL_METHOD_CALL(data);
  for (const char* type : kTypes) {
    auto target = gdk_atom_intern_static_string(type);
    for (int i = 0; i < count; ++i) {
      if (targets[i] != target) continue;
      gtk_clipboard_request_contents(
          clipboard, target,
          [](GtkClipboard*, GtkSelectionData* selection, gpointer data) {
            g_autoptr(FlMethodCall) call = FL_METHOD_CALL(data);
            g_autoptr(FlValue) value = file_selection(selection);
            if (value)
              fl_method_call_respond_success(call, value, nullptr);
            else
              fl_method_call_respond_error(call, "path", nullptr, nullptr,
                                           nullptr);
          },
          g_object_ref(call));
      return;
    }
  }
  fl_method_call_respond_success(call, nullptr, nullptr);
}

// A picture that is no file, as bytes: the core finds out what they are.
constexpr const char* kPictures[] = {"image/png", "image/jpeg", "image/webp",
                                     "image/gif", "image/bmp"};

// A list of one picture without a name, or null if the owner did not hand it
// over.
FlValue* picture_selection(GtkSelectionData* selection) {
  gint length;
  auto* bytes = gtk_selection_data_get_data_with_length(selection, &length);
  if (!bytes || length <= 0) return nullptr;
  auto* picture = fl_value_new_list();
  fl_value_append_take(picture, fl_value_new_string(""));
  fl_value_append_take(picture, fl_value_new_uint8_list(bytes, length));
  auto* pictures = fl_value_new_list();
  fl_value_append_take(pictures, picture);
  return pictures;
}

void clipboard_picture(GtkClipboard* clipboard, GdkAtom* targets, gint count,
                       gpointer data) {
  g_autoptr(FlMethodCall) call = FL_METHOD_CALL(data);
  for (const char* type : kPictures) {
    auto target = gdk_atom_intern_static_string(type);
    for (int i = 0; i < count; ++i) {
      if (targets[i] != target) continue;
      gtk_clipboard_request_contents(
          clipboard, target,
          [](GtkClipboard*, GtkSelectionData* selection, gpointer data) {
            g_autoptr(FlMethodCall) call = FL_METHOD_CALL(data);
            g_autoptr(FlValue) picture = picture_selection(selection);
            if (picture)
              fl_method_call_respond_success(call, picture, nullptr);
            else
              fl_method_call_respond_error(call, "picture", nullptr, nullptr,
                                           nullptr);
          },
          g_object_ref(call));
      return;
    }
  }
  fl_method_call_respond_success(call, nullptr, nullptr);
}

GdkAtom dropped_picture(GdkDragContext* context) {
  for (const char* type : kPictures) {
    auto target = gdk_atom_intern_static_string(type);
    if (g_list_find(gdk_drag_context_list_targets(context), target))
      return target;
  }
  return GDK_NONE;
}

bool names_file(FlValue* selection) {
  g_auto(GStrv) uris = g_uri_list_extract_uris(fl_value_get_string(selection));
  for (auto** uri = uris; *uri; ++uri)
    if (g_ascii_strncasecmp(*uri, "file:", 5) == 0) return true;
  return false;
}

// A file is asked for first. A browser names the address of a picture there,
// and only then the picture itself is taken.
gboolean drag_dropped(GtkWidget* view, GdkDragContext* context, gint, gint,
                      guint time, gpointer) {
  auto target = gtk_drag_dest_find_target(view, context, nullptr);
  if (target == GDK_NONE) return FALSE;
  auto uris = gdk_atom_intern_static_string("text/uri-list");
  if (g_list_find(gdk_drag_context_list_targets(context), uris)) target = uris;
  gtk_drag_get_data(view, context, target, time);
  return TRUE;
}

void drag_received(GtkWidget* view, GdkDragContext* context, gint x, gint y,
                   GtkSelectionData* selection, guint, guint time,
                   gpointer data) {
  g_autoptr(FlValue) value = nullptr;
  if (gtk_selection_data_get_target(selection) ==
      gdk_atom_intern_static_string("text/uri-list")) {
    value = file_selection(selection);
    auto picture = dropped_picture(context);
    if (picture != GDK_NONE && !(value && names_file(value))) {
      gtk_drag_get_data(view, context, picture, time);
      return;
    }
  } else {
    value = picture_selection(selection);
  }
  gtk_drag_finish(context, value != nullptr, FALSE, time);
  g_autoptr(FlValue) args = fl_value_new_list();
  fl_value_append_take(args, fl_value_new_int(x));
  fl_value_append_take(args, fl_value_new_int(y));
  if (value) fl_value_append(args, value);
  else fl_value_append_take(args, fl_value_new_list());
  fl_method_channel_invoke_method(FL_METHOD_CHANNEL(data), "drop", args,
                                  nullptr, nullptr, nullptr);
}

// File names are bytes on Linux. Don't substitute characters: that could
// make the core open an entirely different file.
void path_chosen(GtkDialog* dialog, gint response, gpointer data) {
  auto* call = FL_METHOD_CALL(data);
  if (response == GTK_RESPONSE_ACCEPT &&
      gtk_file_chooser_get_select_multiple(GTK_FILE_CHOOSER(dialog))) {
    auto* paths = gtk_file_chooser_get_filenames(GTK_FILE_CHOOSER(dialog));
    g_autoptr(FlValue) list = fl_value_new_list();
    for (auto* item = paths; item; item = item->next) {
      auto* path = static_cast<const char*>(item->data);
      if (!g_path_is_absolute(path) || !g_utf8_validate(path, -1, nullptr))
        break;
      fl_value_append_take(list, fl_value_new_string(path));
    }
    if (paths && fl_value_get_length(list) == g_slist_length(paths))
      fl_method_call_respond_success(call, list, nullptr);
    else
      fl_method_call_respond_error(call, "path", nullptr, nullptr, nullptr);
    g_slist_free_full(paths, g_free);
  } else if (response == GTK_RESPONSE_ACCEPT) {
    g_autofree char* path =
        gtk_file_chooser_get_filename(GTK_FILE_CHOOSER(dialog));
    // This is early feedback only. The core must still publish the new
    // copy without replacing anything, even if the path changes meanwhile.
    if (path && g_str_equal(fl_method_call_get_name(call), "save") &&
        (g_file_test(path, G_FILE_TEST_EXISTS) ||
         g_file_test(path, G_FILE_TEST_IS_SYMLINK))) {
      fl_method_call_respond_error(call, "exists", nullptr, nullptr, nullptr);
    } else if (path && g_path_is_absolute(path) &&
               g_utf8_validate(path, -1, nullptr)) {
      g_autoptr(FlValue) value = fl_value_new_string(path);
      fl_method_call_respond_success(call, value, nullptr);
    } else {
      fl_method_call_respond_error(call, "path", nullptr, nullptr, nullptr);
    }
  } else {
    fl_method_call_respond_success(call, nullptr, nullptr);
  }
  gtk_widget_destroy(GTK_WIDGET(dialog));
}

// GTK forgets the owner when another application takes PRIMARY. Never
// unconditionally clear the display's selection on a profile switch.
constexpr const char* kPrimary = "lalia-primary";

void primary_text(GtkClipboard*, GtkSelectionData* selection, guint,
                  gpointer owner) {
  const auto* text = static_cast<const char*>(
      g_object_get_data(G_OBJECT(owner), kPrimary));
  if (text) gtk_selection_data_set_text(selection, text, -1);
}

void primary_lost(GtkClipboard*, gpointer owner) {
  g_object_set_data(G_OBJECT(owner), kPrimary, nullptr);
}

// Only decoded, tightly packed straight RGBA. Never give a desktop image
// loader the contents or location of the private file.
bool copy_image(FlValue* args) {
  if (fl_value_get_type(args) != FL_VALUE_TYPE_LIST ||
      fl_value_get_length(args) != 3)
    return false;
  auto* w = fl_value_get_list_value(args, 0);
  auto* h = fl_value_get_list_value(args, 1);
  auto* pixels = fl_value_get_list_value(args, 2);
  if (fl_value_get_type(w) != FL_VALUE_TYPE_INT ||
      fl_value_get_type(h) != FL_VALUE_TYPE_INT ||
      fl_value_get_type(pixels) != FL_VALUE_TYPE_UINT8_LIST)
    return false;
  const auto width = fl_value_get_int(w);
  const auto height = fl_value_get_int(h);
  if (width < 1 || width > 4096 || height < 1 || height > 4096 ||
      width * height > 8000000 ||
      fl_value_get_length(pixels) != static_cast<size_t>(width * height * 4))
    return false;
  g_autoptr(GBytes) bytes = g_bytes_new(fl_value_get_uint8_list(pixels),
                                       fl_value_get_length(pixels));
  g_autoptr(GdkPixbuf) image = gdk_pixbuf_new_from_bytes(
      bytes, GDK_COLORSPACE_RGB, TRUE, 8, width, height, width * 4);
  if (!image) return false;
  gtk_clipboard_set_image(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD), image);
  return true;
}

// Pick a local path only. A separate confirmation in Flutter authorizes
// sharing, browsing or exporting. Never give GTK a peer-supplied filename.
void choose_path(FlMethodChannel*, FlMethodCall* call, gpointer data) {
  const char* method = fl_method_call_get_name(call);
  GtkFileChooserAction action;
  const char* title;
  const bool subtitles = g_str_equal(method, "openSubtitles");
  const bool multiple = subtitles || g_str_equal(method, "openFiles");
  const bool refresh = g_str_equal(method, "refreshPrimary");
  if (g_str_equal(method, "copyImage")) {
    if (copy_image(fl_method_call_get_args(call)))
      fl_method_call_respond_success(call, nullptr, nullptr);
    else
      fl_method_call_respond_error(call, "image", nullptr, nullptr, nullptr);
    return;
  } else if (refresh || g_str_equal(method, "setPrimary")) {
    auto* text = fl_method_call_get_args(call);
    if (fl_value_get_type(text) != FL_VALUE_TYPE_STRING) {
      fl_method_call_respond_error(call, "text", nullptr, nullptr, nullptr);
      return;
    }
    auto* primary = gtk_clipboard_get(GDK_SELECTION_PRIMARY);
    if (refresh) {
      // Change the data offered by our existing callback only. A new
      // clipboard claim here would steal another client's selection.
      if (gtk_clipboard_get_owner(primary) == G_OBJECT(data) &&
          g_object_get_data(G_OBJECT(data), kPrimary))
        g_object_set_data_full(G_OBJECT(data), kPrimary,
                               g_strdup(fl_value_get_string(text)), g_free);
      fl_method_call_respond_success(call, nullptr, nullptr);
      return;
    }
    auto* list = gtk_target_list_new(nullptr, 0);
    gtk_target_list_add_text_targets(list, 0);
    gint count;
    auto* targets = gtk_target_table_new_from_list(list, &count);
    gtk_target_list_unref(list);
    if (gtk_clipboard_set_with_owner(primary, targets, count, primary_text,
                                     primary_lost, G_OBJECT(data))) {
      g_object_set_data_full(G_OBJECT(data), kPrimary,
                             g_strdup(fl_value_get_string(text)), g_free);
    }
    gtk_target_table_free(targets, count);
    fl_method_call_respond_success(call, nullptr, nullptr);
    return;
  } else if (g_str_equal(method, "clearPrimary")) {
    auto* primary = gtk_clipboard_get(GDK_SELECTION_PRIMARY);
    if (gtk_clipboard_get_owner(primary) == G_OBJECT(data) &&
        g_object_get_data(G_OBJECT(data), kPrimary))
      gtk_clipboard_clear(primary);
    fl_method_call_respond_success(call, nullptr, nullptr);
    return;
  } else if (g_str_equal(method, "getPrimary")) {
    gtk_clipboard_request_text(
        gtk_clipboard_get(GDK_SELECTION_PRIMARY),
        [](GtkClipboard*, const gchar* text, gpointer data) {
          g_autoptr(FlMethodCall) call = FL_METHOD_CALL(data);
          g_autoptr(FlValue) value = text ? fl_value_new_string(text) : nullptr;
          fl_method_call_respond_success(call, value, nullptr);
        },
        g_object_ref(call));
    return;
  } else if (g_str_equal(method, "clipboardFiles")) {
    gtk_clipboard_request_targets(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD),
                                  clipboard_targets, g_object_ref(call));
    return;
  } else if (g_str_equal(method, "clipboardPicture")) {
    gtk_clipboard_request_targets(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD),
                                  clipboard_picture, g_object_ref(call));
    return;
  } else if (multiple || g_str_equal(method, "open")) {
    action = GTK_FILE_CHOOSER_ACTION_OPEN;
    title = subtitles ? "Choose subtitles" :
            multiple ? "Choose files to share" : "Choose a file to share";
  } else if (g_str_equal(method, "save")) {
    action = GTK_FILE_CHOOSER_ACTION_SAVE;
    title = "Choose where to save a copy";
  } else if (g_str_equal(method, "folder")) {
    action = GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER;
    title = "Choose a folder";
  } else {
    fl_method_call_respond_not_implemented(call, nullptr);
    return;
  }
  auto* dialog = gtk_file_chooser_dialog_new(
      title, GTK_WINDOW(data), action, "_Cancel", GTK_RESPONSE_CANCEL,
      "Ch_oose", GTK_RESPONSE_ACCEPT, nullptr);
  gtk_file_chooser_set_local_only(GTK_FILE_CHOOSER(dialog), TRUE);
  if (multiple)
    gtk_file_chooser_set_select_multiple(GTK_FILE_CHOOSER(dialog), TRUE);
  // Start in a real directory. In Recent, GTK 3 can focus a still-hidden
  // location entry on '/' and then drop keys while revealing the header.
  gtk_file_chooser_set_current_folder(GTK_FILE_CHOOSER(dialog),
                                      g_get_home_dir());
  gtk_dialog_set_default_response(GTK_DIALOG(dialog), GTK_RESPONSE_ACCEPT);
  gtk_window_set_modal(GTK_WINDOW(dialog), TRUE);
  gtk_window_set_destroy_with_parent(GTK_WINDOW(dialog), TRUE);
  // Keep the main loop running normally, including incoming snapshots.
  g_signal_connect_data(
      dialog, "response", G_CALLBACK(path_chosen), g_object_ref(call),
      [](gpointer p, GClosure*) { g_object_unref(p); }, GConnectFlags(0));
  gtk_widget_show(dialog);
}

}  // namespace

void register_path_chooser(FlView* view, GtkWindow* parent) {
  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  g_autoptr(FlMethodChannel) channel = fl_method_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)), "lalia/path",
      FL_METHOD_CODEC(codec));
  fl_method_channel_set_method_call_handler(channel, choose_path, parent,
                                            nullptr);
  // Watch the path (including replacement of the symlink), not the
  // particular zoneinfo file to which it points today.
  g_autoptr(GFile) zone = g_file_new_for_path("/etc/localtime");
  auto* monitor = g_file_monitor_file(zone, G_FILE_MONITOR_NONE, nullptr, nullptr);
  if (monitor) {
    g_signal_connect_object(monitor, "changed", G_CALLBACK(zone_changed),
                            channel, GConnectFlags(0));
    g_object_set_data_full(G_OBJECT(view), "lalia-zone", monitor, g_object_unref);
  }
  // GTK reports logical coordinates relative to the view. Copy only:
  // even an accepted drop just opens a review and may be cancelled.
  gtk_drag_dest_set(
      GTK_WIDGET(view),
      static_cast<GtkDestDefaults>(GTK_DEST_DEFAULT_MOTION |
                                   GTK_DEST_DEFAULT_HIGHLIGHT),
      nullptr, 0, GDK_ACTION_COPY);
  auto* targets = gtk_target_list_new(nullptr, 0);
  gtk_target_list_add_uri_targets(targets, 0);
  for (const char* type : kPictures)
    gtk_target_list_add(targets, gdk_atom_intern_static_string(type), 0, 0);
  gtk_drag_dest_set_target_list(GTK_WIDGET(view), targets);
  gtk_target_list_unref(targets);
  g_signal_connect(view, "drag-drop", G_CALLBACK(drag_dropped), nullptr);
  g_signal_connect_object(view, "drag-data-received", G_CALLBACK(drag_received),
                          channel, GConnectFlags(0));
}
