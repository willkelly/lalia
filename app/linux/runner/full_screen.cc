#include "full_screen.h"

FullScreen::FullScreen(GtkWindow* window) : window_(window) {
  handler_ = g_signal_connect(
      window, "window-state-event",
      G_CALLBACK(+[](GtkWidget*, GdkEventWindowState* event, gpointer data) {
        if (event->changed_mask & GDK_WINDOW_STATE_FULLSCREEN)
          static_cast<FullScreen*>(data)->said(event->new_window_state &
                                               GDK_WINDOW_STATE_FULLSCREEN);
        return GDK_EVENT_PROPAGATE;
      }),
      this);
}

FullScreen::~FullScreen() { g_signal_handler_disconnect(window_, handler_); }

bool FullScreen::is_full() const {
  auto* shown = gtk_widget_get_window(GTK_WIDGET(window_));
  return shown && gdk_window_get_state(shown) & GDK_WINDOW_STATE_FULLSCREEN;
}

bool FullScreen::set(bool wanted) {
  if (wanted) {
    if (!ours_) before_ = is_full() && !leaving_;
    ours_ = true;
    entering_ = !before_;
    gtk_window_fullscreen(window_);
    return before_;
  }
  if (ours_ && !before_) {
    // If the system has ended it already, there is nothing to ask for: a late
    // request could undo what the person does next.
    leaving_ = is_full() || entering_;
    if (leaving_) gtk_window_unfullscreen(window_);
  }
  ours_ = entering_ = false;
  return false;
}

void FullScreen::said(bool full) {
  if (!full && leaving_)
    leaving_ = false;
  else
    entering_ = false;
}
