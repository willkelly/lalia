#include "sleep_lock.h"

#include <gio/gunixfdlist.h>
#include <unistd.h>

#include <utility>

namespace {
constexpr char kName[] = "org.freedesktop.login1";
constexpr char kPath[] = "/org/freedesktop/login1";
constexpr char kManager[] = "org.freedesktop.login1.Manager";
}  // namespace

SleepLock::SleepLock(std::function<void()> sleeping)
    : sleeping_(std::move(sleeping)) {}

SleepLock::~SleepLock() { release(); }

void SleepLock::hold() {
  if (held_) return;
  held_ = g_cancellable_new();
  g_bus_get(G_BUS_TYPE_SYSTEM, held_, connected, this);
}

void SleepLock::release() {
  if (!held_) return;
  g_cancellable_cancel(held_);
  g_clear_object(&held_);
  if (subscription_) g_dbus_connection_signal_unsubscribe(bus_, subscription_);
  subscription_ = 0;
  g_clear_object(&bus_);
  if (lock_ >= 0) close(lock_);
  lock_ = -1;
}

// A cancelled call fails here, when `data` may be gone.
void SleepLock::connected(GObject*, GAsyncResult* result, gpointer data) {
  auto* bus = g_bus_get_finish(result, nullptr);
  if (!bus) return;
  auto& self = *static_cast<SleepLock*>(data);
  self.bus_ = bus;
  // Otherwise the app ends with the bus.
  g_dbus_connection_set_exit_on_close(bus, FALSE);
  self.subscription_ = g_dbus_connection_signal_subscribe(
      bus, kName, kManager, "PrepareForSleep", kPath, nullptr,
      G_DBUS_SIGNAL_FLAGS_NONE, signal, data, nullptr);
  g_dbus_connection_call_with_unix_fd_list(
      bus, kName, kPath, kManager, "Inhibit",
      g_variant_new("(ssss)", "sleep", "Lalia", "Closing voice and video", "delay"),
      G_VARIANT_TYPE("(h)"), G_DBUS_CALL_FLAGS_NONE, -1, nullptr, self.held_,
      locked, data);
}

void SleepLock::locked(GObject* source, GAsyncResult* result, gpointer data) {
  g_autoptr(GUnixFDList) files = nullptr;
  g_autoptr(GVariant) reply = g_dbus_connection_call_with_unix_fd_list_finish(
      G_DBUS_CONNECTION(source), &files, result, nullptr);
  if (!reply || !files) return;
  gint32 index;
  g_variant_get(reply, "(h)", &index);
  static_cast<SleepLock*>(data)->lock_ =
      g_unix_fd_list_get(files, index, nullptr);
}

void SleepLock::signal(GDBusConnection*, const gchar*, const gchar*,
                       const gchar*, const gchar*, GVariant* args,
                       gpointer data) {
  if (!g_variant_is_of_type(args, G_VARIANT_TYPE("(b)"))) return;
  gboolean before;
  g_variant_get(args, "(b)", &before);
  if (before) static_cast<SleepLock*>(data)->sleeping_();
}
