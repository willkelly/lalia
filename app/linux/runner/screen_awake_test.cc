// Asks the Sway around it what it knows of this window. See linux-awake.py.
#include "full_screen.h"
#include "screen_awake.h"

#include <cstdio>
#include <cstdlib>
#include <string>

namespace {
std::string last_tree;

void check(bool right, const char* what) {
  if (right) return;
  std::printf("%s\nscreen awake: %s\n", last_tree.c_str(), what);
  std::exit(1);
}

std::string sway(const char* args) {
  g_autofree char* out = nullptr;
  g_autofree char* command = g_strconcat("swaymsg ", args, nullptr);
  check(g_spawn_command_line_sync(command, &out, nullptr, nullptr, nullptr),
        "no swaymsg");
  return out;
}

// Whether Sway keeps the screen on for a window.
bool awake() {
  gdk_display_sync(gdk_display_get_default());
  last_tree = sway("-t get_tree");
  return last_tree.find("\"inhibit_idle\": true") != std::string::npos;
}

// Whether Sway shows the window with this title full.
bool full(const char* title) {
  gdk_display_sync(gdk_display_get_default());
  last_tree = sway("-t get_tree");
  static const std::string mode = "\"fullscreen_mode\": ";
  const auto name =
      last_tree.find("\"name\": \"" + std::string(title) + "\"");
  check(name != std::string::npos, "the window is not there");
  const auto at = last_tree.find(mode, name);
  check(at != std::string::npos, "no word about full screen");
  return last_tree[at + mode.size()] != '0';
}

// Until the window itself has heard of it.
void until(GtkWindow* window, bool wanted) {
  for (;;) {
    auto* shown = gtk_widget_get_window(GTK_WIDGET(window));
    const bool now = shown && gdk_window_get_state(shown) &
                                  GDK_WINDOW_STATE_FULLSCREEN;
    if (now == wanted) break;
    gtk_main_iteration();
  }
  // The state changes before the word about it comes.
  while (gtk_events_pending()) gtk_main_iteration();
}

GtkWindow* open(GtkApplication* app, const char* title) {
  auto* window = GTK_WINDOW(gtk_application_window_new(app));
  gtk_window_set_title(window, title);
  gtk_window_present(window);
  return window;
}

// Out of one film and into the next, before Sway has answered.
void at_once(GtkApplication* app) {
  auto* window = open(app, "at once");
  {
    FullScreen screen(window);
    check(!screen.set(true), "full before the first film");
    until(window, true);
    check(full("at once"), "the film is not full");
    screen.set(false);
    check(!screen.set(true), "our own full screen counts as the person's");
    check(full("at once"), "the second film is not full");
    screen.set(false);
    check(!full("at once"), "full after the second film");
  }
  gtk_widget_destroy(GTK_WIDGET(window));
}

// Sway ends a film's full screen, and then the person makes the window full.
void by_the_person(GtkApplication* app) {
  auto* window = open(app, "person");
  {
    FullScreen screen(window);
    screen.set(true);
    until(window, true);
    sway("'[title=person] fullscreen disable'");
    until(window, false);
    screen.set(false);
    sway("'[title=person] fullscreen enable'");
    until(window, true);
    check(screen.set(true), "the person's full screen is not seen");
    screen.set(false);
    check(full("person"), "the person's full screen is lost");
  }
  gtk_widget_destroy(GTK_WIDGET(window));
}

void shown(GtkApplication* app) {
  at_once(app);
  by_the_person(app);
  auto* window = GTK_WINDOW(gtk_application_window_new(app));
  // The rule of linux-awake.py makes it full once Sway has it.
  gtk_window_set_title(window, "film");
  g_signal_connect(
      window, "window-state-event",
      G_CALLBACK(+[](GtkWindow* window, GdkEventWindowState* event, gpointer) {
        const auto now = event->changed_mask & event->new_window_state;
        if (!(now & GDK_WINDOW_STATE_FULLSCREEN)) return GDK_EVENT_PROPAGATE;
        {
          ScreenAwake screen(window);
          check(!awake(), "held before it was asked");
          screen.hold(true);
          screen.hold(true);
          check(awake(), "not held");
          screen.hold(false);
          check(!awake(), "still held");
          screen.hold(true);
          check(awake(), "not held again");
        }
        check(!awake(), "held after its end");
        std::puts("screen awake check: ok");
        g_application_quit(g_application_get_default());
        return GDK_EVENT_PROPAGATE;
      }),
      nullptr);
  gtk_window_present(window);
}
}  // namespace

int main(int argc, char** argv) {
  g_autoptr(GtkApplication) app =
      gtk_application_new(nullptr, G_APPLICATION_NON_UNIQUE);
  g_signal_connect(app, "activate", G_CALLBACK(shown), nullptr);
  return g_application_run(G_APPLICATION(app), argc, argv);
}
