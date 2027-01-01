// The lock against an invented logind on a private bus.
#include "sleep_lock.h"

#include <fcntl.h>
#include <gio/gunixfdlist.h>
#include <poll.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cstdio>
#include <cstdlib>
#include <string>

namespace {
void check(bool ok, const char* message) {
  if (ok) return;
  std::fprintf(stderr, "sleep lock: %s\n", message);
  std::exit(1);
}

struct Logind {
  GDBusConnection* bus;
  int asked = 0;
  // Reads the end of file when the newest lock is let go.
  int lock = -1;
  std::string how;
  GDBusMethodInvocation* waiting = nullptr;
  bool slow = false;

  void answer(GDBusMethodInvocation* call) {
    int pipe[2];
    check(!pipe2(pipe, O_CLOEXEC), "make a lock");
    if (lock >= 0) close(lock);
    lock = pipe[0];
    g_autoptr(GUnixFDList) files = g_unix_fd_list_new_from_array(&pipe[1], 1);
    g_dbus_method_invocation_return_value_with_unix_fd_list(
        call, g_variant_new("(h)", 0), files);
  }

  void sleep(bool before) {
    g_dbus_connection_emit_signal(bus, nullptr, "/org/freedesktop/login1",
                                  "org.freedesktop.login1.Manager",
                                  "PrepareForSleep",
                                  g_variant_new("(b)", before), nullptr);
  }

  bool held() {
    pollfd state{lock, POLLIN, 0};
    return lock >= 0 && poll(&state, 1, 0) == 0;
  }
};

template <typename Until>
void run(Until until) {
  while (!until()) g_main_context_iteration(nullptr, TRUE);
}

// Everything sent before this has arrived and was answered.
void settle(GDBusConnection* bus) {
  for (int i = 0; i < 3; ++i) {
    bool done = false;
    g_dbus_connection_call(
        bus, "org.freedesktop.DBus", "/", "org.freedesktop.DBus", "GetId",
        nullptr, nullptr, G_DBUS_CALL_FLAGS_NONE, -1, nullptr,
        [](GObject* source, GAsyncResult* result, gpointer data) {
          g_autoptr(GVariant) reply = g_dbus_connection_call_finish(
              G_DBUS_CONNECTION(source), result, nullptr);
          *static_cast<bool*>(data) = true;
        },
        &done);
    run([&] { return done; });
    while (g_main_context_iteration(nullptr, FALSE)) {
    }
  }
}
// Whether the app finds the system bus; asked before this is answered before.
bool reach() {
  bool done = false, found = false;
  struct Answer {
    bool &done, &found;
  } answer{done, found};
  g_bus_get(
      G_BUS_TYPE_SYSTEM, nullptr,
      [](GObject*, GAsyncResult* result, gpointer data) {
        auto& answer = *static_cast<Answer*>(data);
        g_autoptr(GDBusConnection) bus = g_bus_get_finish(result, nullptr);
        answer.found = bus != nullptr;
        answer.done = true;
      },
      &answer);
  run([&] { return done; });
  while (g_main_context_iteration(nullptr, FALSE)) {
  }
  return found;
}

void without_bus() {
  // No bus at all: nothing happens and nothing is said.
  g_setenv("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus", TRUE);
  {
    SleepLock lock([] { check(false, "sleeps without a bus"); });
    lock.hold();
    check(!reach(), "found a bus that is not there");
    lock.release();
    lock.hold();
  }
  check(!reach(), "found a bus that is not there");
}
}  // namespace

int main() {
  // GIO shares the system bus connection. A failed connection can outlive
  // its callback, so give each bus address its own process.
  const auto child = fork();
  check(child >= 0, "start the check without a bus");
  if (child == 0) {
    without_bus();
    _exit(0);
  }
  int status;
  check(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
            WEXITSTATUS(status) == 0,
        "check without a bus");

  auto* daemon = g_test_dbus_new(G_TEST_DBUS_NONE);
  g_test_dbus_up(daemon);
  g_setenv("DBUS_SYSTEM_BUS_ADDRESS", g_test_dbus_get_bus_address(daemon),
           TRUE);
  Logind logind;
  logind.bus = g_dbus_connection_new_for_address_sync(
      g_test_dbus_get_bus_address(daemon),
      static_cast<GDBusConnectionFlags>(
          G_DBUS_CONNECTION_FLAGS_AUTHENTICATION_CLIENT |
          G_DBUS_CONNECTION_FLAGS_MESSAGE_BUS_CONNECTION),
      nullptr, nullptr, nullptr);
  check(logind.bus != nullptr, "reach the private bus");

  int slept = 0;
  SleepLock lock([&] { ++slept; });
  g_autoptr(GError) error = nullptr;
  auto* own = g_bus_get_sync(G_BUS_TYPE_SYSTEM, nullptr, &error);
  check(own != nullptr, error ? error->message : "no bus");

  // A bus without logind.
  lock.hold();
  settle(own);
  lock.release();

  g_autoptr(GDBusNodeInfo) info = g_dbus_node_info_new_for_xml(
      "<node><interface name='org.freedesktop.login1.Manager'>"
      "<method name='Inhibit'>"
      "<arg type='s' direction='in'/><arg type='s' direction='in'/>"
      "<arg type='s' direction='in'/><arg type='s' direction='in'/>"
      "<arg type='h' direction='out'/></method></interface></node>",
      nullptr);
  const GDBusInterfaceVTable table = {
      [](GDBusConnection*, const gchar*, const gchar*, const gchar*,
         const gchar*, GVariant* args, GDBusMethodInvocation* call,
         gpointer data) {
        auto& self = *static_cast<Logind*>(data);
        const gchar *what, *who, *why, *mode;
        g_variant_get(args, "(&s&s&s&s)", &what, &who, &why, &mode);
        self.how = std::string(what) + " " + mode;
        ++self.asked;
        if (self.slow) {
          self.waiting = call;
        } else {
          self.answer(call);
        }
      },
      nullptr,
      nullptr,
      {}};
  check(g_dbus_connection_register_object(logind.bus, "/org/freedesktop/login1",
                                          info->interfaces[0], &table, &logind,
                                          nullptr, nullptr) != 0,
        "offer the invented logind");
  g_autoptr(GVariant) named = g_dbus_connection_call_sync(
      logind.bus, "org.freedesktop.DBus", "/", "org.freedesktop.DBus",
      "RequestName", g_variant_new("(su)", "org.freedesktop.login1", 0),
      nullptr, G_DBUS_CALL_FLAGS_NONE, -1, nullptr, nullptr);
  check(named != nullptr, "take the name");

  lock.hold();
  lock.hold();
  run([&] { return logind.asked > 0; });
  settle(own);
  check(logind.asked == 1 && logind.how == "sleep delay", "one delay lock");
  check(logind.held(), "held in voice");
  logind.sleep(false);
  settle(logind.bus);
  settle(own);
  check(slept == 0, "waking is not sleeping");
  logind.sleep(true);
  run([&] { return slept > 0; });
  check(slept == 1 && logind.held(), "told once, and it still waits");
  lock.release();
  check(!logind.held(), "let go after leaving");
  logind.sleep(true);
  settle(logind.bus);
  settle(own);
  check(slept == 1, "out of voice nothing is told");

  // Left before logind answered.
  logind.slow = true;
  lock.hold();
  run([&] { return logind.waiting != nullptr; });
  lock.release();
  logind.answer(logind.waiting);
  settle(logind.bus);
  settle(own);
  check(!logind.held(), "a late lock is let go");
  logind.slow = false;
  lock.hold();
  run([&] { return logind.asked == 3; });
  settle(own);
  check(logind.held(), "held again");
  lock.release();
  std::puts("sleep lock: ok");
  // The private bus ends with this process's own daemon object.
  g_object_unref(own);
  g_dbus_connection_close_sync(logind.bus, nullptr, nullptr);
  g_object_unref(logind.bus);
  g_test_dbus_stop(daemon);
  g_object_unref(daemon);
}
