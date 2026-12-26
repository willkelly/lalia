#ifndef LALIA_SCREEN_AWAKE_H
#define LALIA_SCREEN_AWAKE_H

#include <gtk/gtk.h>

struct wl_event_queue;
struct zwp_idle_inhibit_manager_v1;
struct zwp_idle_inhibitor_v1;

// Keeps the screen on, and the computer unlocked, while a film runs in
// `window`. GNOME listens to the session, and Sway to the Wayland protocol
// "idle inhibit". A system that knows neither goes dark as always.
class ScreenAwake {
 public:
  explicit ScreenAwake(GtkWindow* window);
  ~ScreenAwake();
  ScreenAwake(const ScreenAwake&) = delete;
  ScreenAwake& operator=(const ScreenAwake&) = delete;

  void hold(bool held);

 private:
  GtkWindow* window_;
  guint cookie_ = 0;
  wl_event_queue* queue_ = nullptr;
  zwp_idle_inhibit_manager_v1* manager_ = nullptr;
  zwp_idle_inhibitor_v1* inhibitor_ = nullptr;
};

#endif
