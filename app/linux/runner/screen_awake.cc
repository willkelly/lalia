#include "screen_awake.h"

#ifdef GDK_WINDOWING_WAYLAND
#include <gdk/gdkwayland.h>

#include "idle-inhibit-client.h"
#endif

ScreenAwake::ScreenAwake(GtkWindow* window) : window_(window) {
#ifdef GDK_WINDOWING_WAYLAND
  auto* shown = gdk_display_get_default();
  if (!GDK_IS_WAYLAND_DISPLAY(shown)) return;
  auto* display = gdk_wayland_display_get_wl_display(shown);
  // A queue of its own: GTK's events stay where they are.
  queue_ = wl_display_create_queue(display);
  auto* wrapped =
      static_cast<wl_display*>(wl_proxy_create_wrapper(display));
  wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(wrapped), queue_);
  auto* registry = wl_display_get_registry(wrapped);
  wl_proxy_wrapper_destroy(wrapped);
  static const wl_registry_listener listener = {
      [](void* data, wl_registry* registry, uint32_t name,
         const char* interface, uint32_t) {
        if (!g_str_equal(interface, zwp_idle_inhibit_manager_v1_interface.name))
          return;
        *static_cast<zwp_idle_inhibit_manager_v1**>(data) =
            static_cast<zwp_idle_inhibit_manager_v1*>(wl_registry_bind(
                registry, name, &zwp_idle_inhibit_manager_v1_interface, 1));
      },
      [](void*, wl_registry*, uint32_t) {},
  };
  wl_registry_add_listener(registry, &listener, &manager_);
  wl_display_roundtrip_queue(display, queue_);
  wl_registry_destroy(registry);
#endif
}

ScreenAwake::~ScreenAwake() {
  hold(false);
#ifdef GDK_WINDOWING_WAYLAND
  if (manager_) zwp_idle_inhibit_manager_v1_destroy(manager_);
  if (queue_) wl_event_queue_destroy(queue_);
#endif
}

void ScreenAwake::hold(bool held) {
  auto* app = gtk_window_get_application(window_);
  if (held && !cookie_ && app)
    cookie_ = gtk_application_inhibit(app, window_, GTK_APPLICATION_INHIBIT_IDLE,
                                      "A video is playing");
  if (!held && cookie_) {
    if (app) gtk_application_uninhibit(app, cookie_);
    cookie_ = 0;
  }
#ifdef GDK_WINDOWING_WAYLAND
  auto* shown = gtk_widget_get_window(GTK_WIDGET(window_));
  if (held && manager_ && !inhibitor_ && shown) {
    inhibitor_ = zwp_idle_inhibit_manager_v1_create_inhibitor(
        manager_, gdk_wayland_window_get_wl_surface(shown));
  } else if (!held && inhibitor_) {
    zwp_idle_inhibitor_v1_destroy(inhibitor_);
    inhibitor_ = nullptr;
  }
#endif
}
