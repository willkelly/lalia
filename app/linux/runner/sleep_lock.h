#ifndef LALIA_SLEEP_LOCK_H
#define LALIA_SLEEP_LOCK_H

#include <gio/gio.h>

#include <functional>

// Makes the computer wait, for as long as the system allows, before it
// sleeps, so that voice can be left first. Without logind it does nothing.
class SleepLock {
 public:
  explicit SleepLock(std::function<void()> sleeping);
  ~SleepLock();
  SleepLock(const SleepLock&) = delete;
  SleepLock& operator=(const SleepLock&) = delete;

  void hold();
  void release();

 private:
  static void connected(GObject*, GAsyncResult* result, gpointer data);
  static void locked(GObject* source, GAsyncResult* result, gpointer data);
  static void signal(GDBusConnection*, const gchar*, const gchar*, const gchar*,
                     const gchar*, GVariant* args, gpointer data);

  std::function<void()> sleeping_;
  // Set while held, and cancelled by the release: no late answer gets in.
  GCancellable* held_ = nullptr;
  GDBusConnection* bus_ = nullptr;
  guint subscription_ = 0;
  int lock_ = -1;
};

#endif
