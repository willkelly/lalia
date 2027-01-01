#include "my_application.h"
#include "app_menu_channel.h"
#include "full_screen.h"
#include "notify.h"
#include "path_chooser.h"
#ifdef LALIA_MEDIA
#include "app_sound_channel.h"
#include "picture_channel.h"
#include "player_channel.h"
#include "screen_awake.h"
#include "talk_portal_channel.h"
#include "voice_channel.h"
#include "voice_devices.h"
#endif

#include <flutter_linux/flutter_linux.h>

#include <map>
#ifdef GDK_WINDOWING_WAYLAND
#include <gdk/gdkwayland.h>
#endif
#ifdef GDK_WINDOWING_X11
#include <gdk/gdkx.h>
#endif

#include "flutter/generated_plugin_registrant.h"

struct _MyApplication {
  GtkApplication parent_instance;
  char** dart_entrypoint_arguments;
  const char* inherited_ibus_mode;
  const char* inherited_ibus_snooper;
  bool checking_ibus;
  bool direct_ibus;
};

G_DEFINE_TYPE(MyApplication, my_application, GTK_TYPE_APPLICATION)

#ifdef LALIA_MEDIA
// What a film needs of the window, for as long as that is one.
struct FilmWindow {
  explicit FilmWindow(GtkWindow* window) : awake(window), full(window) {}
  ScreenAwake awake;
  FullScreen full;
};

static FilmWindow* film_window(GtkWidget* window) {
  static const char key[] = "lalia-film-window";
  auto* found =
      static_cast<FilmWindow*>(g_object_get_data(G_OBJECT(window), key));
  if (found) return found;
  found = new FilmWindow(GTK_WINDOW(window));
  g_object_set_data_full(
      G_OBJECT(window), key, found,
      [](gpointer data) { delete static_cast<FilmWindow*>(data); });
  g_signal_connect(window, "destroy", G_CALLBACK(+[](GtkWidget* window) {
                     g_object_set_data(G_OBJECT(window), key, nullptr);
                   }),
                   nullptr);
  return found;
}
#endif

static void show_mentions(GtkWindow* window, gint64 count) {
  g_autofree char* title =
      count > 99 ? g_strdup("(99+) Lalia")
                 : g_strdup_printf("(%" G_GINT64_FORMAT ") Lalia", count);
  gtk_window_set_title(window, count ? title : "Lalia");
  auto* bar = gtk_window_get_titlebar(window);
  if (GTK_IS_HEADER_BAR(bar))
    gtk_header_bar_set_title(GTK_HEADER_BAR(bar), count ? title : "Lalia");

  auto* app = gtk_window_get_application(window);
  if (!app) return;
  auto* bus = g_application_get_dbus_connection(G_APPLICATION(app));
  if (!bus) return;
  GVariantBuilder fields;
  g_variant_builder_init(&fields, G_VARIANT_TYPE_VARDICT);
  g_variant_builder_add(&fields, "{sv}", "count", g_variant_new_int64(count));
  g_variant_builder_add(&fields, "{sv}", "count-visible",
                        g_variant_new_boolean(count > 0));
  g_dbus_connection_emit_signal(
      bus, nullptr, "/org/lalia/lalia", "com.canonical.Unity.LauncherEntry",
      "Update", g_variant_new("(sa{sv})", "application://" APPLICATION_ID
                              ".desktop", &fields), nullptr);
}

static void window_action(FlMethodChannel*, FlMethodCall* call, gpointer data) {
  auto* method = fl_method_call_get_name(call);
  auto* window = gtk_widget_get_toplevel(GTK_WIDGET(data));
  if (g_str_equal(method, "mentions") && GTK_IS_WINDOW(window)) {
    auto* count = fl_method_call_get_args(call);
    if (fl_value_get_type(count) != FL_VALUE_TYPE_INT ||
        fl_value_get_int(count) < 0) {
      fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
      return;
    }
    show_mentions(GTK_WINDOW(window), fl_value_get_int(count));
    fl_method_call_respond_success(call, nullptr, nullptr);
    return;
  }
  if (g_str_equal(method, "drain") && GTK_IS_WINDOW(window)) {
#ifdef LALIA_MEDIA
    close_talk_portal(FL_VIEW(data));
    cancel_voice(FL_VIEW(data));
    close_players(FL_VIEW(data));
#endif
    close_notifications(FL_VIEW(data));
    // This call can come while the view paints: after a change of size it
    // waits there for a frame and answers channels. To take the surface
    // away then crashes GTK, so the main loop hides the window.
    g_object_set_data_full(G_OBJECT(call), "window", g_object_ref(window),
                           g_object_unref);
    g_idle_add_full(G_PRIORITY_DEFAULT, [](gpointer data) -> gboolean {
      auto* call = FL_METHOD_CALL(data);
      gtk_widget_hide(GTK_WIDGET(g_object_get_data(G_OBJECT(call), "window")));
      fl_method_call_respond_success(call, nullptr, nullptr);
      return G_SOURCE_REMOVE;
    }, g_object_ref(call), g_object_unref);
    return;
  }
  if ((g_str_equal(method, "show") || g_str_equal(method, "raise")) &&
      GTK_IS_WINDOW(window)) {
    gtk_window_present(GTK_WINDOW(window));
    fl_method_call_respond_success(call, nullptr, nullptr);
    return;
  }
#ifndef LALIA_MEDIA
  // Without the player there is no film that needs the window.
  fl_method_call_respond_not_implemented(call, nullptr);
#else
  const bool awake = g_str_equal(method, "awake");
  if (!awake && !g_str_equal(method, "fullscreen")) {
    fl_method_call_respond_not_implemented(call, nullptr);
    return;
  }
  auto* args = fl_method_call_get_args(call);
  if (!GTK_IS_WINDOW(window) || fl_value_get_type(args) != FL_VALUE_TYPE_BOOL) {
    fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
    return;
  }
  auto* film = film_window(window);
  if (awake) {
    film->awake.hold(fl_value_get_bool(args));
    fl_method_call_respond_success(call, nullptr, nullptr);
    return;
  }
  g_autoptr(FlValue) full =
      fl_value_new_bool(film->full.set(fl_value_get_bool(args)));
  fl_method_call_respond_success(call, full, nullptr);
#endif
}

// The system can end the full screen too, with a shortcut of its own.
static gboolean window_state(GtkWidget*, GdkEventWindowState* event,
                             gpointer channel) {
  if (event->changed_mask & GDK_WINDOW_STATE_FULLSCREEN) {
    g_autoptr(FlValue) full = fl_value_new_bool(
        event->new_window_state & GDK_WINDOW_STATE_FULLSCREEN);
    fl_method_channel_invoke_method(FL_METHOD_CHANNEL(channel), "fullscreen",
                                    full, nullptr, nullptr, nullptr);
  }
  return GDK_EVENT_PROPAGATE;
}

// Restore the caller's settings only in the external program's
// environment. Mutating the running application's environment races GTK.
static void launch_uri(FlMethodChannel*, FlMethodCall* call, gpointer data) {
  if (!g_str_equal(fl_method_call_get_name(call), "open")) {
    fl_method_call_respond_not_implemented(call, nullptr);
    return;
  }
  auto* args = fl_method_call_get_args(call);
  if (fl_value_get_type(args) != FL_VALUE_TYPE_STRING) {
    fl_method_call_respond_error(call, "invalid", nullptr, nullptr, nullptr);
    return;
  }
  auto* app = MY_APPLICATION(data);
  g_autoptr(GAppLaunchContext) launch = G_APP_LAUNCH_CONTEXT(
      gdk_display_get_app_launch_context(gdk_display_get_default()));
  auto restore = [launch](const char* key, const char* value) {
    if (value)
      g_app_launch_context_setenv(launch, key, value);
    else
      g_app_launch_context_unsetenv(launch, key);
  };
  restore("IBUS_ENABLE_SYNC_MODE", app->inherited_ibus_mode);
  restore("IBUS_DISABLE_SNOOPER", app->inherited_ibus_snooper);
  // The pack's GTK modules match its own libraries, not a host browser's.
  // An absent setting is different from an explicitly empty one.
  if (g_getenv("LALIA_PACKED")) {
    g_auto(GStrv) keys = g_strsplit(LALIA_LAUNCH_KEYS, ":", -1);
    for (auto p = keys; *p; ++p) {
      const char* key = *p;
      g_autofree char* saved = g_strconcat("LALIA_HOST_", key, nullptr);
      restore(key, g_getenv(saved));
      g_app_launch_context_unsetenv(launch, saved);
    }
    g_app_launch_context_unsetenv(launch, "LALIA_PACKED");
  }
  // The URL can be a private registration page. Return only success.
  g_app_info_launch_default_for_uri_async(
      fl_value_get_string(args), launch, nullptr,
      [](GObject*, GAsyncResult* result, gpointer data) {
        g_autoptr(FlMethodCall) call = FL_METHOD_CALL(data);
        g_autoptr(FlValue) opened = fl_value_new_bool(
            g_app_info_launch_default_for_uri_finish(result, nullptr));
        fl_method_call_respond_success(call, opened, nullptr);
      },
      g_object_ref(call));
}

// FlView gives each event to Dart before GTK's input method can commit
// the text. Keep presses in order across that round trip: a shortcut can
// change the text client, and Return can empty it. Only Dart knows which
// keys do that (e.g. a digit after Alt+J). Leave interpretation, repeats
// and composition to Flutter and the input method.
struct KeyQueue {
  GQueue events = G_QUEUE_INIT;
  std::map<guint16, GdkEvent*> releases;
  FlBasicMessageChannel* channel;
  bool waiting = false;

  // FlView has no public IM accessor. The main window has one view and
  // no other native editor. Even an asynchronous IM can start a preedit
  // while the view has focus but no key is in flight. The multicontext
  // forwards the active module's signals; don't reset the module too.
  GtkIMContext* composing = nullptr;  // Weak; the view owns the context.
  bool resetting = false;
  guint start = g_signal_lookup("preedit-start", GTK_TYPE_IM_CONTEXT);
  guint changed = g_signal_lookup("preedit-changed", GTK_TYPE_IM_CONTEXT);
  guint end = g_signal_lookup("preedit-end", GTK_TYPE_IM_CONTEXT);
  gulong start_hook;
  gulong changed_hook;
  gulong end_hook;
  gulong applied_handler = 0;
  gulong ended_handler = 0;

  void forget_context() {
    if (!composing) return;
    g_clear_signal_handler(&applied_handler, composing);
    g_clear_signal_handler(&ended_handler, composing);
    g_clear_weak_pointer(&composing);
  }

  void empty_preedit() {
    g_autoptr(FlValue) empty = fl_value_new_string("preedit-empty");
    fl_basic_message_channel_send(channel, empty, nullptr, nullptr, nullptr);
  }

  const char* reset() {
    if (!composing || resetting) return "idle";
    g_autoptr(GtkIMContext) context = GTK_IM_CONTEXT(g_object_ref(composing));
    // IBus may hide the empty preedit in a later D-Bus callback. Keep
    // observing its end without resetting the same composition twice.
    resetting = true;
    // Flutter may detach the old text client before its last update
    // reaches Dart. Report only a commit of the exact pending candidate.
    g_autofree gchar* preview = nullptr;
    gtk_im_context_get_preedit_string(context, &preview, nullptr, nullptr);
    g_autoptr(GString) committed = g_string_new(nullptr);
    const gulong handler = g_signal_connect(
        context, "commit",
        G_CALLBACK(+[](GtkIMContext*, const gchar* text, GString* result) {
          g_string_append(result, text);
        }),
        committed);
    gtk_im_context_reset(context);
    g_signal_handler_disconnect(context, handler);
    if (committed->len && g_str_equal(preview, committed->str))
      return "committed";
    return composing == context && resetting ? "ending" : "reset";
  }

  void clear() {
    for (auto& held : releases) gdk_event_free(held.second);
    releases.clear();
    g_queue_clear_full(&events, [](gpointer e) {
      gdk_event_free(static_cast<GdkEvent*>(e));
    });
    waiting = false;
  }

  ~KeyQueue() {
    g_signal_remove_emission_hook(start, start_hook);
    g_signal_remove_emission_hook(changed, changed_hook);
    g_signal_remove_emission_hook(end, end_hook);
    forget_context();
    fl_basic_message_channel_set_message_handler(channel, nullptr, nullptr,
                                                 nullptr);
    clear();
    g_object_unref(channel);
  }
};

// Close the window for the empty replacement immediately after Flutter's
// handler, even if it sent no editing update and the IM never emits end.
static void preedit_applied(GtkIMContext* context, GtkWidget* view) {
  auto* keys = static_cast<KeyQueue*>(
      g_object_get_data(G_OBJECT(view), "lalia-key-queue"));
  if (keys->resetting && keys->composing == context) {
    g_autoptr(FlValue) applied = fl_value_new_string("preedit-applied");
    fl_basic_message_channel_send(keys->channel, applied, nullptr, nullptr,
                                  nullptr);
  }
}

static void preedit_ended(GtkIMContext* context, GtkWidget* view) {
  auto* keys = static_cast<KeyQueue*>(
      g_object_get_data(G_OBJECT(view), "lalia-key-queue"));
  if (keys->composing != context) return;
  preedit_applied(context, view);
  keys->forget_context();
}

static gboolean preedit(GSignalInvocationHint* hint, guint, const GValue* args,
                        gpointer data) {
  auto* context = GTK_IM_CONTEXT(g_value_get_object(args));
  if (!GTK_IS_IM_MULTICONTEXT(context)) return TRUE;
  auto* view = GTK_WIDGET(data);
  auto* keys = static_cast<KeyQueue*>(
      g_object_get_data(G_OBJECT(view), "lalia-key-queue"));
  if (hint->signal_id == keys->changed) {
    // A reset can empty the candidate without ending the preedit.
    // A new nonempty candidate needs its own reset, even if the IM
    // reuses the same preedit across clients without another start.
    if (keys->resetting && keys->composing == context) {
      g_autofree gchar* text = nullptr;
      gtk_im_context_get_preedit_string(context, &text, nullptr, nullptr);
      if (*text) {
        // Installing a new editing state ends Flutter's composing range.
        // Give the client the matching start at its current selection
        // before it handles this change, or it edits the old range at 0.
        keys->resetting = false;
        g_signal_emit_by_name(context, "preedit-start");
      } else {
        // IBus can deliver the empty replacement again after the reset
        // reply. Identify it before the client's editing update: the same
        // text from Backspace would be a real deletion.
        keys->empty_preedit();
      }
    }
  } else if (hint->signal_id == keys->start) {
    // A press that preceded focus-out may still be in the view's queue.
    if ((gtk_widget_has_focus(view) || keys->waiting) &&
        !GTK_IS_FILE_CHOOSER(gtk_grab_get_current())) {
      keys->resetting = false;
      if (keys->composing != context) {
        // The old context may outlive the switch without ever sending end.
        keys->forget_context();
        g_set_weak_pointer(&keys->composing, context);
        keys->applied_handler = g_signal_connect_object(
            context, "preedit-changed", G_CALLBACK(preedit_applied), view,
            G_CONNECT_AFTER);
        keys->ended_handler = g_signal_connect_object(
            context, "preedit-end", G_CALLBACK(preedit_ended), view,
            G_CONNECT_AFTER);
      }
    }
  } else if (keys->composing == context) {
    // Flutter sends the full editing state again on end. It can still
    // contain the temporary deletion from the preceding empty change.
    // Bracket just that handler, not a following commit or key press.
    if (keys->resetting) keys->empty_preedit();
    // GTK simple emits preedit-end *before* commit. Notify Dart after
    // both signals, but before the next key advances at HIGH_IDLE.
    g_idle_add_full(
        G_PRIORITY_DEFAULT,
        [](gpointer data) -> gboolean {
          g_autoptr(FlValue) end = fl_value_new_string("preedit-end");
          fl_basic_message_channel_send(FL_BASIC_MESSAGE_CHANNEL(data), end,
                                        nullptr, nullptr, nullptr);
          return G_SOURCE_REMOVE;
        },
        g_object_ref(keys->channel), g_object_unref);
  }
  return TRUE;
}

static void reset_preedit(FlBasicMessageChannel* channel, FlValue* message,
                          FlBasicMessageChannelResponseHandle* response,
                          gpointer data) {
  const char* result = "idle";
  if (fl_value_get_type(message) == FL_VALUE_TYPE_STRING &&
      g_str_equal(fl_value_get_string(message), "reset"))
    result = static_cast<KeyQueue*>(data)->reset();
  g_autoptr(FlValue) reply = fl_value_new_string(result);
  fl_basic_message_channel_respond(channel, response, reply, nullptr);
}

static void fence(GtkWidget* view, KeyQueue* keys, const char* request);

// FlView puts unhandled events back on GDK's queue and recognizes them
// by (time, keycode, press/release). Two real releases in a burst can
// have the same millisecond timestamp. If we queue the first one's copy
// behind the second release, Flutter discards that release as the copy
// and treats the next press as a repeat. Mark our explicit deliveries
// with a distinct nonzero send_event byte (GDK uses FALSE and TRUE).
// gdk_event_copy preserves it through FlView's round trip.
static constexpr gint8 kForwarded = -1;

static gboolean advance(gpointer data) {
  auto* view = GTK_WIDGET(data);
  auto* keys = static_cast<KeyQueue*>(
      g_object_get_data(G_OBJECT(view), "lalia-key-queue"));
  if (!gtk_widget_get_realized(view)) {
    keys->clear();
    return G_SOURCE_REMOVE;
  }
  keys->waiting = true;
  while (!g_queue_is_empty(&keys->events)) {
    auto* event = static_cast<GdkEvent*>(g_queue_pop_head(&keys->events));
    if (event->type == GDK_FOCUS_CHANGE) {
      gdk_event_free(event);
      fence(view, keys, "focus-out");
      return G_SOURCE_REMOVE;
    }
    if (event->type == GDK_DELETE) {
      gdk_event_free(event);
      gtk_window_close(GTK_WINDOW(gtk_widget_get_toplevel(view)));
      continue;
    }
    // Resume at FlView's default handler. Reposting through GDK would
    // re-enter our own signal handler and overtake or duplicate events.
    const bool pressed = event->type == GDK_KEY_PRESS;
    event->key.send_event = kForwarded;
    if (pressed) {
      GTK_WIDGET_GET_CLASS(view)->key_press_event(view, &event->key);
    } else {
      GTK_WIDGET_GET_CLASS(view)->key_release_event(view, &event->key);
    }
    gdk_event_free(event);
    if (pressed) {
      fence(view, keys, "sync");
      return G_SOURCE_REMOVE;
    }
  }
  keys->waiting = false;
  return G_SOURCE_REMOVE;
}

// The Dart reply follows the preceding key handlers. Run below the
// default-priority GTask completions that feed unhandled keys to the IM
// and deliver editing state. Don't guess a delay or send later keys past
// a stalled isolate. Each outstanding round trip holds the view alive.
static void fence(GtkWidget* view, KeyQueue* keys, const char* request) {
  g_autoptr(FlValue) message = fl_value_new_string(request);
  fl_basic_message_channel_send(
      keys->channel, message, nullptr,
      [](GObject* channel, GAsyncResult* result, gpointer data) {
        [[maybe_unused]] g_autoptr(FlValue) reply = fl_basic_message_channel_send_finish(
            FL_BASIC_MESSAGE_CHANNEL(channel), result, nullptr);
        g_idle_add_full(G_PRIORITY_HIGH_IDLE, advance, data, g_object_unref);
      },
      g_object_ref(view));
}

static void track_held(KeyQueue* keys, GdkEventKey* key) {
  if (key->is_modifier) return;  // Flutter synchronizes these from state.
  const auto code = key->hardware_keycode;
  auto held = keys->releases.find(code);
  if (held != keys->releases.end()) {
    gdk_event_free(held->second);
    keys->releases.erase(held);
  }
  if (key->type == GDK_KEY_PRESS) {
    auto* release = gdk_event_copy(reinterpret_cast<GdkEvent*>(key));
    release->type = GDK_KEY_RELEASE;
    keys->releases.emplace(code, release);
  }
}

static gboolean ordered_key(GtkWidget* view, GdkEventKey* key, KeyQueue* keys) {
  // Let FlView retire the copy before the idle callback advances the
  // queue. An old release must not cancel a newer press's focus-out.
  if (key->send_event == kForwarded) return FALSE;
  track_held(keys, key);
  g_queue_push_tail(&keys->events,
                    gdk_event_copy(reinterpret_cast<GdkEvent*>(key)));
  if (!keys->waiting) advance(view);
  return TRUE;
}

// The matching release may go to another window. Otherwise Flutter
// treats the first Return back here as an auto-repeat and drops it.
// Keep the release behind its press, even if the press is still queued.
static gboolean focus_out(GtkWidget* view, GdkEventFocus* event, KeyQueue* keys) {
  for (auto& held : keys->releases) {
    g_queue_push_tail(&keys->events, held.second);
  }
  keys->releases.clear();
  // Flutter keeps the same text client when another window takes focus.
  // Finish its preedit after the last press and before any returning key.
  g_queue_push_tail(&keys->events,
                    gdk_event_copy(reinterpret_cast<GdkEvent*>(event)));
  if (!keys->waiting) advance(view);
  return FALSE;
}

// What was typed before the close belongs to the text that is saved. The
// close waits behind those keys and is then asked for once more.
static gboolean ordered_close(GtkWidget* window, GdkEvent* event, GtkWidget* view) {
  auto* keys = static_cast<KeyQueue*>(
      g_object_get_data(G_OBJECT(view), "lalia-key-queue"));
  if (!keys || !keys->waiting) return FALSE;
  g_queue_push_tail(&keys->events, gdk_event_copy(event));
  return TRUE;
}

// Called when first Flutter frame received.
static void first_frame_cb(MyApplication* self, FlView* view) {
  gtk_widget_show(gtk_widget_get_toplevel(GTK_WIDGET(view)));
}

#ifdef GDK_WINDOWING_WAYLAND
static bool prefer_direct_ibus() {
  if (g_getenv("GTK_IM_MODULE")) return false;
  if (const char* choice = g_getenv("LALIA_WAYLAND_IBUS"))
    return g_str_equal(choice, "1");

  // Only Sway's ibus-wayland path has exhibited split key/commit order.
  // Prefer the desktop's own identification over an inherited IPC socket.
  const char* desktop = g_getenv("XDG_CURRENT_DESKTOP");
  const char* socket = g_getenv("SWAYSOCK");
  bool sway = socket && *socket;
  if (desktop && *desktop) {
    sway = false;
    g_auto(GStrv) names = g_strsplit(desktop, ":", -1);
    for (auto p = names; *p; ++p) {
      if (!g_ascii_strcasecmp(*p, "GNOME") || !g_ascii_strcasecmp(*p, "KDE"))
        return false;
      if (!g_ascii_strcasecmp(*p, "sway")) sway = true;
    }
  }
  const char* xim = g_getenv("XMODIFIERS");
  const char* qt = g_getenv("QT_IM_MODULE");
  return sway && !(xim && g_str_has_prefix(xim, "@im=fcitx")) &&
         !(qt && g_str_has_prefix(qt, "fcitx"));
}

static void check_ibus(GApplication* application) {
  if (!prefer_direct_ibus()) return;
  auto* bus = g_application_get_dbus_connection(application);
  if (!bus) return;
  MY_APPLICATION(application)->checking_ibus = true;
  // Let the session bus answer while GTK opens the display.
  // Fcitx can own the IBus compatibility name, so check its actual owner.
  g_dbus_connection_call(
      bus, "org.freedesktop.DBus", "/org/freedesktop/DBus",
      "org.freedesktop.DBus", "GetConnectionUnixProcessID",
      g_variant_new("(s)", "org.freedesktop.IBus"), G_VARIANT_TYPE("(u)"),
      G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, nullptr,
      [](GObject* source, GAsyncResult* result, gpointer data) {
        g_autoptr(MyApplication) app = MY_APPLICATION(data);
        g_autoptr(GVariant) reply = g_dbus_connection_call_finish(
            G_DBUS_CONNECTION(source), result, nullptr);
        if (!reply) return;
        guint32 pid;
        g_variant_get(reply, "(u)", &pid);
        g_autofree char* link = g_strdup_printf("/proc/%u/exe", pid);
        g_autofree char* exe = g_file_read_link(link, nullptr);
        app->direct_ibus = exe && (g_str_has_suffix(exe, "/ibus-daemon") ||
                                  g_str_has_suffix(exe, "/.ibus-daemon-real"));
      },
      g_object_ref(application));
}
#endif

static void my_application_startup(GApplication* application) {
#ifdef GDK_WINDOWING_WAYLAND
  check_ibus(application);
#endif
  G_APPLICATION_CLASS(my_application_parent_class)->startup(application);
  // Match Lalia's dark panes in the GTK header bar and file choosers
  // when the desktop theme supplies a dark variant.
  g_object_set(gtk_settings_get_default(), "gtk-application-prefer-dark-theme",
               TRUE, nullptr);
}

// Implements GApplication::activate.
static void my_application_activate(GApplication* application) {
  MyApplication* self = MY_APPLICATION(application);
  GtkWindow* window =
      GTK_WINDOW(gtk_application_window_new(GTK_APPLICATION(application)));
  g_autofree char* program = g_file_read_link("/proc/self/exe", nullptr);
  if (program) {
    g_autofree char* folder = g_path_get_dirname(program);
    GList* icons = nullptr;
    for (auto name : {"icon-32.png", "icon-512.png"}) {
      g_autofree char* path = g_build_filename(folder, "data", name, nullptr);
      if (auto* icon = gdk_pixbuf_new_from_file(path, nullptr))
        icons = g_list_prepend(icons, icon);
    }
    gtk_window_set_icon_list(window, icons);
    g_list_free_full(icons, g_object_unref);
  }
#ifdef GDK_WINDOWING_WAYLAND
  // Select once, before FlView creates its first input context. Use GTK's
  // module cache and fallback without changing the child environment.
  if (self->direct_ibus && GDK_IS_WAYLAND_DISPLAY(gdk_display_get_default())) {
    auto* settings = gtk_settings_get_default();
    g_autofree char* module = nullptr;
    g_object_get(settings, "gtk-im-module", &module, nullptr);
    if (g_strcmp0(module, "wayland") == 0)
      g_object_set(settings, "gtk-im-module", "ibus:wayland", nullptr);
  }
#endif

  // Use a header bar when running in GNOME as this is the common style used
  // by applications and is the setup most users will be using (e.g. Ubuntu
  // desktop).
  // If running on X and not using GNOME then just use a traditional title bar
  // in case the window manager does more exotic layout, e.g. tiling.
  // If running on Wayland assume the header bar will work (may need changing
  // if future cases occur).
  gboolean use_header_bar = TRUE;
#ifdef GDK_WINDOWING_X11
  GdkScreen* screen = gtk_window_get_screen(window);
  if (GDK_IS_X11_SCREEN(screen)) {
    const gchar* wm_name = gdk_x11_screen_get_window_manager_name(screen);
    if (g_strcmp0(wm_name, "GNOME Shell") != 0) {
      use_header_bar = FALSE;
    }
  }
#endif
  if (use_header_bar) {
    GtkHeaderBar* header_bar = GTK_HEADER_BAR(gtk_header_bar_new());
    gtk_widget_show(GTK_WIDGET(header_bar));
    gtk_header_bar_set_title(header_bar, "Lalia");
    gtk_header_bar_set_show_close_button(header_bar, TRUE);
    gtk_window_set_titlebar(window, GTK_WIDGET(header_bar));
  } else {
    gtk_window_set_title(window, "Lalia");
  }

  // On a small screen the window is smaller, with some room for the frame that
  // the window manager may add around it.
  GdkDisplay* screens = gtk_widget_get_display(GTK_WIDGET(window));
  GdkMonitor* monitor = gdk_display_get_primary_monitor(screens);
  if (!monitor) monitor = gdk_display_get_monitor(screens, 0);
  GdkRectangle area = {0, 0, 1280, 720};
  if (monitor) gdk_monitor_get_workarea(monitor, &area);
  constexpr int kFrame = 48;
  gtk_window_set_default_size(window, MIN(1280, area.width - kFrame),
                              MIN(720, area.height - kFrame));

  g_autoptr(FlDartProject) project = fl_dart_project_new();
  fl_dart_project_set_dart_entrypoint_arguments(
      project, self->dart_entrypoint_arguments);

  FlView* view = fl_view_new(project);
  GdkRGBA background_color;
  // Background defaults to black, override it here if necessary, e.g. #00000000
  // for transparent.
  gdk_rgba_parse(&background_color, "#000000");
  fl_view_set_background_color(view, &background_color);
  gtk_widget_show(GTK_WIDGET(view));
  // Before the view is realized: then it adds its own handler, which must
  // come second.
  g_signal_connect_object(window, "delete-event", G_CALLBACK(ordered_close),
                          view, GConnectFlags(0));
  gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(view));

  // Show the window when Flutter renders.
  // Requires the view to be realized so we can start rendering.
  g_signal_connect_swapped(view, "first-frame", G_CALLBACK(first_frame_cb),
                           self);
  gtk_widget_realize(GTK_WIDGET(view));

  fl_register_plugins(FL_PLUGIN_REGISTRY(view));
#ifdef LALIA_APP_MENU
  register_app_menu(view);
#endif
  register_path_chooser(view, window);
  register_notifications(view, application);
#ifdef LALIA_MEDIA
  auto panel = std::make_shared<VoicePanel>();
  auto bus = register_player(view, [panel] { panel->wake(); });
  register_voice(view, std::move(bus), std::move(panel));
  register_talk_portal(view);
  register_pictures(view);
  register_app_sound(view);
#endif
  // Flutter detaches the window before quitting GtkApplication. Stop its
  // engine while the implicit view still has a GL context, before Mesa's
  // process exit handlers race the raster thread. Flutter 3.41.4 has no
  // public engine stop. Its FlEngine::dispose calls Shutdown synchronously.
  // Rely on the detached view owning this engine through process exit:
  // recheck that lifetime and repeated disposal on an SDK upgrade.
  g_signal_connect_object(application, "shutdown",
                          G_CALLBACK(+[](GApplication*, FlView* view) {
#ifdef LALIA_MEDIA
                            // The view outlives this, so nothing else waits.
                            close_talk_portal(view);
                            finish_voice(view);
                            finish_app_sound(view);
                            close_players(view);
#endif
                            close_notifications(view);
                            g_object_run_dispose(G_OBJECT(fl_view_get_engine(view)));
                          }),
                          view, GConnectFlags(0));
  g_autoptr(FlStandardMethodCodec) launch_codec = fl_standard_method_codec_new();
  g_autoptr(FlMethodChannel) launch = fl_method_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)),
      "lalia/launch", FL_METHOD_CODEC(launch_codec));
  fl_method_channel_set_method_call_handler(launch, launch_uri, self, nullptr);
  g_autoptr(FlMethodChannel) display = fl_method_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)),
      "lalia/window", FL_METHOD_CODEC(launch_codec));
  fl_method_channel_set_method_call_handler(display, window_action, view,
                                           nullptr);
  g_signal_connect_data(window, "window-state-event", G_CALLBACK(window_state),
                        g_object_ref(display),
                        [](gpointer channel, GClosure*) {
                          g_object_unref(channel);
                        },
                        static_cast<GConnectFlags>(0));

  auto* keys = new KeyQueue();
  g_autoptr(FlStringCodec) codec = fl_string_codec_new();
  keys->channel = fl_basic_message_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)),
      "lalia/key-fence", FL_MESSAGE_CODEC(codec));
  g_object_set_data_full(G_OBJECT(view), "lalia-key-queue", keys,
                         [](gpointer d) { delete static_cast<KeyQueue*>(d); });
  keys->start_hook =
      g_signal_add_emission_hook(keys->start, 0, preedit, view, nullptr);
  keys->changed_hook =
      g_signal_add_emission_hook(keys->changed, 0, preedit, view, nullptr);
  keys->end_hook =
      g_signal_add_emission_hook(keys->end, 0, preedit, view, nullptr);
  fl_basic_message_channel_set_message_handler(keys->channel, reset_preedit,
                                               keys, nullptr);
  g_signal_connect(view, "key-press-event", G_CALLBACK(ordered_key), keys);
  g_signal_connect(view, "key-release-event", G_CALLBACK(ordered_key), keys);
  g_signal_connect(view, "focus-out-event", G_CALLBACK(focus_out), keys);

  gtk_widget_grab_focus(GTK_WIDGET(view));
}

// Implements GApplication::local_command_line.
static gboolean my_application_local_command_line(GApplication* application,
                                                  gchar*** arguments,
                                                  int* exit_status) {
  MyApplication* self = MY_APPLICATION(application);
  // Strip out the first argument as it is the binary name.
  self->dart_entrypoint_arguments = g_strdupv(*arguments + 1);

  g_autoptr(GError) error = nullptr;
  if (!g_application_register(application, nullptr, &error)) {
    g_warning("Failed to register: %s", error->message);
    *exit_status = 1;
    return TRUE;
  }

  if (self->checking_ibus) {
    // Dispatch already queued replies before creating the view, but
    // don't wait for a reply. Late results cannot switch a live IM.
    g_application_hold(application);
    g_idle_add([](gpointer data) -> gboolean {
      auto* app = G_APPLICATION(data);
      g_application_activate(app);
      g_application_release(app);
      return G_SOURCE_REMOVE;
    }, application);
  } else {
    g_application_activate(application);
  }
  *exit_status = 0;

  return TRUE;
}

// Implements GApplication::shutdown.
static void my_application_shutdown(GApplication* application) {
  // MyApplication* self = MY_APPLICATION(object);

  // Perform any actions required at application shutdown.

  G_APPLICATION_CLASS(my_application_parent_class)->shutdown(application);
}

// Implements GObject::dispose.
static void my_application_dispose(GObject* object) {
  MyApplication* self = MY_APPLICATION(object);
  g_clear_pointer(&self->dart_entrypoint_arguments, g_strfreev);
  G_OBJECT_CLASS(my_application_parent_class)->dispose(object);
}

static void my_application_class_init(MyApplicationClass* klass) {
  G_APPLICATION_CLASS(klass)->activate = my_application_activate;
  G_APPLICATION_CLASS(klass)->local_command_line =
      my_application_local_command_line;
  G_APPLICATION_CLASS(klass)->startup = my_application_startup;
  G_APPLICATION_CLASS(klass)->shutdown = my_application_shutdown;
  G_OBJECT_CLASS(klass)->dispose = my_application_dispose;
}

static void my_application_init(MyApplication* self) {}

MyApplication* my_application_new(const char* inherited_ibus_mode,
                                  const char* inherited_ibus_snooper) {
  // Set the program name to the application ID, which helps various systems
  // like GTK and desktop environments map this running application to its
  // corresponding .desktop file. This ensures better integration by allowing
  // the application to be recognized beyond its binary name.
  g_set_prgname(APPLICATION_ID);

  auto* app = MY_APPLICATION(g_object_new(my_application_get_type(),
                                          "application-id", APPLICATION_ID,
                                          "flags", G_APPLICATION_NON_UNIQUE,
                                          nullptr));
  app->inherited_ibus_mode = inherited_ibus_mode;
  app->inherited_ibus_snooper = inherited_ibus_snooper;
  return app;
}
