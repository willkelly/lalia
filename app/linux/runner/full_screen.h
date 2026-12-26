#ifndef LALIA_FULL_SCREEN_H
#define LALIA_FULL_SCREEN_H

#include <gtk/gtk.h>

// Full screen for a film. A window that the person made full before stays so
// afterwards. The window manager answers later, so the window can still be
// full from our last film when the next one asks: that was not the person.
class FullScreen {
 public:
  explicit FullScreen(GtkWindow* window);
  ~FullScreen();
  FullScreen(const FullScreen&) = delete;
  FullScreen& operator=(const FullScreen&) = delete;

  // Returns whether the person had made the window full before.
  bool set(bool wanted);

 private:
  bool is_full() const;
  void said(bool full);

  GtkWindow* window_;
  gulong handler_;
  bool ours_ = false;
  bool before_ = false;
  // What we asked for and the window manager has not answered.
  bool entering_ = false;
  bool leaving_ = false;
};

#endif
