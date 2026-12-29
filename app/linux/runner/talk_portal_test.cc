// An invented desktop on a private bus. No GTK display, app entry or chooser.
#include "talk_portal.h"

#include <gio/gio.h>

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <set>
#include <string>
#include <vector>

namespace {
constexpr char kDesktop[] = "org.freedesktop.portal.Desktop";
constexpr char kPath[] = "/org/freedesktop/portal/desktop";
constexpr char kShortcuts[] = "org.freedesktop.portal.GlobalShortcuts";
constexpr char kSession[] = "org.freedesktop.portal.Session";
constexpr char kRequest[] = "org.freedesktop.portal.Request";
constexpr char kRegistry[] = "org.freedesktop.host.portal.Registry";
constexpr char kLogin[] = "org.freedesktop.login1";
constexpr char kManager[] = "org.freedesktop.login1.Manager";
constexpr char kLoginPath[] = "/org/freedesktop/login1";
constexpr char kMethods[] = R"xml(
<node>
  <interface name="org.freedesktop.host.portal.Registry">
    <method name="Register"><arg type="s"/><arg type="a{sv}"/></method>
  </interface>
  <interface name="org.freedesktop.portal.GlobalShortcuts">
    <property name="version" type="u" access="read"/>
    <method name="ConfigureShortcuts">
      <arg type="o"/><arg type="s"/><arg type="a{sv}"/>
    </method>
    <method name="CreateSession">
      <arg type="a{sv}"/><arg type="o" direction="out"/>
    </method>
    <method name="BindShortcuts">
      <arg type="o"/><arg type="a(sa{sv})"/><arg type="s"/><arg type="a{sv}"/>
      <arg type="o" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.portal.Session"><method name="Close"/></interface>
  <interface name="org.freedesktop.portal.Request"><method name="Close"/></interface>
  <interface name="org.freedesktop.login1.Manager">
    <method name="GetSession">
      <arg type="s"/><arg type="o" direction="out"/>
    </method>
  </interface>
</node>)xml";

void check(bool ok, const char* why) {
  if (ok) return;
  std::fprintf(stderr, "talk portal: %s\n", why);
  std::exit(1);
}

template <typename Until>
void run(Until until) {
  while (!until()) g_main_context_iteration(nullptr, TRUE);
}

GVariant* shortcuts(const char* trigger, const char* id = "hold-to-talk") {
  GVariantBuilder actions, fields;
  g_variant_builder_init(&actions, G_VARIANT_TYPE("a(sa{sv})"));
  g_variant_builder_init(&fields, G_VARIANT_TYPE_VARDICT);
  if (trigger)
    g_variant_builder_add(&fields, "{sv}", "trigger_description",
                          g_variant_new_string(trigger));
  g_variant_builder_add(&actions, "(sa{sv})", id, &fields);
  return g_variant_builder_end(&actions);
}

struct Desktop {
  GDBusConnection* bus;
  GDBusNodeInfo* info;
  std::set<std::string> registrations, created, bound, closed, gone;
  std::string peer, session, request, login;
  bool refuse = false;
  guint version = 2;
  GDBusMethodInvocation* chooser = nullptr;
  std::set<std::string> configured;
  std::string close_before_register;
  int lookups = 0;

  // Check what reached the desktop before the client disconnected. Waiting
  // for the Close we want to see would never fail if it were missing.
  void disconnected() {
    run([&] { return gone.count(peer); });
    check(closed.count(session), "session not closed");
  }

  // The bus delivers earlier signals before this request. GIO answers
  // Peer.Ping itself after queuing their callbacks. A client that closes
  // instead may already have left the bus.
  void delivered(const std::string& name) {
    bool done = false;
    g_dbus_connection_call(
        bus, name.c_str(), "/", "org.freedesktop.DBus.Peer", "Ping", nullptr,
        G_VARIANT_TYPE_UNIT, G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, nullptr,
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

  void own(bool take, const char* name = kDesktop) {
    g_autoptr(GVariant) reply = g_dbus_connection_call_sync(
        bus, "org.freedesktop.DBus", "/", "org.freedesktop.DBus",
        take ? "RequestName" : "ReleaseName",
        take ? g_variant_new("(su)", name, 0u) : g_variant_new("(s)", name),
        G_VARIANT_TYPE("(u)"), G_DBUS_CALL_FLAGS_NONE, -1, nullptr, nullptr);
    check(reply != nullptr, "change portal owner");
    guint code;
    g_variant_get(reply, "(u)", &code);
    check(code == 1, "portal owner changed");
  }

  void offer(const char* path, const char* interface) {
    static const GDBusInterfaceVTable methods = {
        [](GDBusConnection*, const char* sender, const char* path, const char*,
           const char* method, GVariant* args, GDBusMethodInvocation* call,
           gpointer data) {
          static_cast<Desktop*>(data)->called(sender, path, method, args, call);
        },
        [](GDBusConnection*, const char*, const char*, const char*,
           const char* property, GError**, gpointer data) {
          check(g_str_equal(property, "version"), "unexpected property");
          return g_variant_new_uint32(static_cast<Desktop*>(data)->version);
        },
        nullptr,
        {}};
    check(g_dbus_connection_register_object(
              bus, path, g_dbus_node_info_lookup_interface(info, interface),
              &methods, this, nullptr, nullptr) != 0,
          "offer portal method");
  }

  void emit(const std::string& path, const char* iface, const char* name,
            GVariant* args) {
    check(g_dbus_connection_emit_signal(bus, peer.c_str(), path.c_str(), iface,
                                        name, args, nullptr),
          "emit portal signal");
  }

  void called(const char* sender, const char* path, const char* method,
              GVariant* args, GDBusMethodInvocation* call) {
    if (g_str_equal(method, "GetSession")) {
      ++lookups;
      login = sender;
      g_dbus_method_invocation_return_value(
          call, g_variant_new("(o)", "/org/freedesktop/login1/session/test"));
      return;
    }
    if (g_str_equal(method, "Close")) {
      closed.insert(path);
      g_dbus_method_invocation_return_value(call, nullptr);
      return;
    }
    if (g_str_equal(method, "Register")) {
      if (!close_before_register.empty()) {
        check(closed.count(close_before_register), "registered before Close");
        close_before_register.clear();
      }
      const char* id;
      g_variant_get_child(args, 0, "&s", &id);
      check(g_str_equal(id, "org.lalia.lalia"), "wrong application identity");
      check(registrations.insert(sender).second, "reused a peer");
      if (refuse) {
        g_dbus_method_invocation_return_dbus_error(
            call, "org.freedesktop.portal.Error.Failed", "No desktop entry");
        return;
      }
      peer = sender;
      g_dbus_method_invocation_return_value(call, nullptr);
      return;
    }
    check(peer == sender && !refuse, "portal used before registration");
    if (g_str_equal(method, "ConfigureShortcuts")) {
      const char *handle, *parent;
      g_autoptr(GVariant) options = nullptr;
      g_variant_get(args, "(&o&s@a{sv})", &handle, &parent, &options);
      check(version >= 2 && bound.count(sender) && session == handle &&
                !*parent && !g_variant_n_children(options),
            "wrong configuration request");
      check(!chooser && configured.insert(sender).second, "second chooser");
      chooser = call;
      return;
    }
    std::string name = sender + 1;
    std::replace(name.begin(), name.end(), '.', '_');
    const bool create = g_str_equal(method, "CreateSession");
    g_autoptr(GVariant) options = g_variant_get_child_value(args, create ? 0 : 3);
    const char* token;
    check(g_variant_lookup(options, "handle_token", "&s", &token),
          "missing request token");
    request = std::string(kPath) + "/request/" + name + "/" + token;
    if (create) {
      check(created.insert(sender).second, "second session");
      check(g_variant_lookup(options, "session_handle_token", "&s", &token),
            "missing session token");
      session = std::string(kPath) + "/session/" + name + "/" + token;
      offer(session.c_str(), kSession);
      // Deliberately beat the method reply.
      GVariantBuilder fields;
      g_variant_builder_init(&fields, G_VARIANT_TYPE_VARDICT);
      g_variant_builder_add(&fields, "{sv}", "session_handle",
                            g_variant_new_string(session.c_str()));
      emit(request, kRequest, "Response",
           g_variant_new("(ua{sv})", 0u, &fields));
    } else {
      check(bound.insert(sender).second, "second bind");
      const char *handle, *action, *key;
      g_variant_get_child(args, 0, "&o", &handle);
      check(session == handle, "different session");
      g_autoptr(GVariant) actions = g_variant_get_child_value(args, 1);
      check(g_variant_n_children(actions) == 1, "expected one action");
      g_autoptr(GVariant) fields = nullptr;
      g_variant_get_child(actions, 0, "(&s@a{sv})", &action, &fields);
      check(g_str_equal(action, "hold-to-talk"), "wrong action");
      check(g_variant_lookup(fields, "preferred_trigger", "&s", &key) &&
                g_str_equal(key, "F19"),
            "wrong preference");
      offer(request.c_str(), kRequest);
    }
    g_dbus_method_invocation_return_value(
        call, g_variant_new("(o)", request.c_str()));
  }

  void finish(const char* error = nullptr) {
    check(chooser, "no chooser");
    if (error)
      g_dbus_method_invocation_return_dbus_error(chooser, error, "refused");
    else
      g_dbus_method_invocation_return_value(chooser, nullptr);
    chooser = nullptr;
  }

  void answer(const std::string& path, const char* trigger, guint refusal = 1) {
    GVariantBuilder fields;
    g_variant_builder_init(&fields, G_VARIANT_TYPE_VARDICT);
    if (trigger)
      g_variant_builder_add(&fields, "{sv}", "shortcuts", shortcuts(trigger));
    emit(path, kRequest, "Response",
         g_variant_new("(ua{sv})", trigger ? 0u : refusal, &fields));
  }

  void change(const char* key, const char* id = "hold-to-talk") {
    emit(kPath, kShortcuts, "ShortcutsChanged",
         g_variant_new("(o@a(sa{sv}))", session.c_str(), shortcuts(key, id)));
  }

  void edge(bool down, const char* id = "hold-to-talk",
            const char* other = nullptr) {
    emit(kPath, kShortcuts, down ? "Activated" : "Deactivated",
         g_variant_new("(osta{sv})", other ? other : session.c_str(), id,
                       guint64{0}, nullptr));
  }
};
}  // namespace

int main() {
  auto* daemon = g_test_dbus_new(G_TEST_DBUS_NONE);
  g_test_dbus_up(daemon);
  const auto* address = g_test_dbus_get_bus_address(daemon);
  g_setenv("DBUS_SYSTEM_BUS_ADDRESS", address, TRUE);
  check(g_strcmp0(g_getenv("DBUS_SESSION_BUS_ADDRESS"), address) == 0,
        "private session bus only");
  Desktop desktop;
  desktop.bus = g_dbus_connection_new_for_address_sync(
      address,
      static_cast<GDBusConnectionFlags>(
          G_DBUS_CONNECTION_FLAGS_AUTHENTICATION_CLIENT |
          G_DBUS_CONNECTION_FLAGS_MESSAGE_BUS_CONNECTION),
      nullptr, nullptr, nullptr);
  check(desktop.bus != nullptr, "reach private bus");
  desktop.info = g_dbus_node_info_new_for_xml(kMethods, nullptr);
  check(desktop.info != nullptr, "parse interfaces");
  desktop.offer(kPath, kRegistry);
  desktop.offer(kPath, kShortcuts);
  desktop.offer(kLoginPath, kManager);
  desktop.own(true);
  desktop.own(true, kLogin);
  desktop.own(true, "org.gnome.ScreenSaver");
  auto departures = g_dbus_connection_signal_subscribe(
      desktop.bus, "org.freedesktop.DBus", "org.freedesktop.DBus",
      "NameOwnerChanged", "/org/freedesktop/DBus", nullptr,
      G_DBUS_SIGNAL_FLAGS_NONE,
      [](GDBusConnection*, const char*, const char*, const char*, const char*,
         GVariant* args, gpointer data) {
        const char *name, *old, *owner;
        g_variant_get(args, "(&s&s&s)", &name, &old, &owner);
        if (!*owner) static_cast<Desktop*>(data)->gone.insert(name);
      },
      &desktop, nullptr);

  std::vector<std::string> events, replies;
  int64_t now = g_get_monotonic_time();
  TalkPortal portal([&](int64_t generation, const char* kind, int64_t time,
                        const char* reason, const char* trigger) {
    check(time >= now && time <= g_get_monotonic_time(), "wrong clock");
    now = time;
    auto event = std::to_string(generation) + ":" + kind;
    if (reason) event += std::string(":") + reason;
    if (trigger) event += std::string(":") + trigger;
    events.push_back(event);
  });
  auto answer = [&](const char* error, const char* actual) {
    replies.push_back(std::string(error ? error : "ok") + ":" +
                      (actual ? actual : ""));
  };
  auto expect = [&](const char* expected) {
    run([&] { return !replies.empty(); });
    check(replies.size() == 1 && replies.front() == expected, expected);
    replies.clear();
  };
  std::string symbol = "F19";
  std::string other = "F9";
  auto preferred = [&](int key) -> std::string {
    if (key == 19) return symbol;
    if (key == 9) return other;
    return {};
  };
  auto start = [&](int64_t id, bool setup = false, bool configure = false) {
    const auto before = desktop.bound.size();
    portal.bind(id, 19, preferred, setup ? "" : "Press F19", answer, configure);
    run([&] { return desktop.bound.size() > before || !replies.empty(); });
    check(replies.empty(), "answered before the grant");
  };
  auto grant = [&] {
    desktop.change("Press F19");
    desktop.answer(desktop.request, "Press F19");
    desktop.delivered(desktop.peer);
    check(!replies.empty(), "unanswered grant");
    expect("ok:Press F19");
  };
  auto hear = [&](const std::vector<std::string>& expected) {
    desktop.delivered(desktop.peer);
    check(events == expected, "unexpected edge or loss");
    events.clear();
  };

  desktop.refuse = true;
  portal.bind(1, 19, preferred, "", answer);
  expect("register:");
  desktop.refuse = false;
  start(2, true);
  desktop.edge(true);  // Held across the grant.
  grant();
  desktop.edge(true);
  desktop.edge(false);
  desktop.edge(true, "other");
  desktop.edge(false, "other");
  desktop.edge(true, "hold-to-talk", "/elsewhere");
  desktop.edge(false, "hold-to-talk", "/elsewhere");
  desktop.edge(true);
  desktop.edge(true);
  desktop.edge(false, "other");
  desktop.edge(false, "hold-to-talk", "/elsewhere");
  desktop.edge(true);
  desktop.edge(false);
  desktop.edge(false);
  desktop.edge(true);
  desktop.change("Press F9");
  hear({"2:down", "2:up", "2:down", "2:lost:changed:Press F9"});
  check(TalkPortal::matches("Press F8", "F8") &&
            TalkPortal::matches("Press Launch5", "XF86Launch5") &&
            !TalkPortal::matches("Press F18", "F1") &&
            !TalkPortal::matches("Press <Control>F8", "F8") &&
            !TalkPortal::matches("Press F8", ""),
        "only a single exact assignment can be suggested");
  desktop.disconnected();

  start(3);
  desktop.answer(desktop.request, "Press <Control>F19");
  expect("changed:Press <Control>F19");
  start(4);
  desktop.answer(desktop.request, "F19");
  expect("changed:F19");  // Even the saved description must match.
  start(5);
  desktop.answer(desktop.request, nullptr);
  expect("denied:");

  start(6);
  const auto old = desktop.request;
  portal.unbind(6);
  expect("cancelled:");
  desktop.disconnected();
  check(desktop.closed.count(old), "request not closed");
  start(7);
  desktop.answer(old, "Press F19");
  portal.unbind(6);
  portal.bind(6, 8, preferred, "", answer);
  expect("stale:");
  portal.keymap_changed();
  grant();
  desktop.edge(true);
  desktop.emit(desktop.session, kSession, "Closed",
               g_variant_new("(a{sv})", nullptr));
  hear({"7:down", "7:lost:closed"});

  start(8);
  grant();
  portal.unbind(8);
  desktop.disconnected();
  start(9);
  grant();
  desktop.edge(true);
  hear({"9:down"});
  desktop.own(false);
  desktop.disconnected();
  hear({"9:lost:lost"});
  desktop.own(true);
  start(10);
  grant();
  desktop.edge(true);
  hear({"10:down"});
  desktop.emit("/org/gnome/ScreenSaver", "org.gnome.ScreenSaver",
               "ActiveChanged", g_variant_new("(b)", TRUE));
  hear({"10:lost:locked"});

  // The subscription precedes the query on the system connection.
  const int before = desktop.lookups;
  start(11);
  grant();
  run([&] { return desktop.lookups > before; });
  desktop.edge(true);
  hear({"11:down"});
  check(g_dbus_connection_emit_signal(
            desktop.bus, nullptr, kLoginPath, kManager, "PrepareForSleep",
            g_variant_new("(b)", TRUE), nullptr),
        "announce sleep");
  desktop.delivered(desktop.login);
  hear({"11:lost:sleep"});
  start(12);
  grant();
  desktop.edge(true);
  hear({"12:down"});
  portal.keymap_changed();
  desktop.edge(false);
  hear({"12:up"});
  desktop.edge(true);
  hear({"12:down"});
  symbol.clear();  // No longer safe to bind.
  portal.keymap_changed();
  desktop.disconnected();
  hear({"12:lost:layout"});
  symbol = "F19";
  start(13);
  symbol = "XF86Launch5";
  portal.keymap_changed();
  expect("layout:");
  desktop.disconnected();
  symbol = "F19";
  start(14, true);
  desktop.change("Press F9");
  desktop.answer(desktop.request, "Press F9");
  expect("ok:Press F9");
  desktop.edge(true);
  desktop.edge(false);
  hear({"14:down", "14:up"});
  other.clear();
  portal.keymap_changed();
  hear({"14:lost:layout"});
  other = "F9";
  start(15);
  desktop.answer(desktop.request, "Press F9");
  expect("changed:Press F9");
  start(16, true);
  desktop.answer(desktop.request, "Press <Control>F9");
  expect("changed:Press <Control>F9");
  start(17, true);
  desktop.answer(desktop.request, "Press F10");
  expect("changed:Press F10");
  start(18, true);
  desktop.change("Press F19");
  desktop.answer(desktop.request, "Press F9");
  expect("changed:Press F9");
  auto choose = [&](int64_t id, const char* remembered = "Press F9") {
    start(id, true, true);
    desktop.change(remembered);
    desktop.answer(desktop.request, remembered);
    run([&] { return desktop.chooser || !replies.empty(); });
    check(desktop.chooser && replies.empty(), "expected configuration");
    hear({std::to_string(id) + ":choosing:" + remembered});
  };
  check(desktop.configured.empty(), "opened chooser without Change key");
  choose(19);
  desktop.edge(true);
  desktop.change("Press F19");
  hear({});
  check(replies.empty(), "granted before ConfigureShortcuts succeeded");
  desktop.finish();
  expect("ok:Press F19");
  desktop.edge(true);
  desktop.edge(false);
  desktop.edge(true);
  desktop.change("Press F9");
  hear({"19:down", "19:lost:changed:Press F9"});

  choose(20);
  desktop.finish();
  desktop.delivered(desktop.peer);
  check(replies.empty(), "silent dismissal granted a key");
  const auto previous = desktop.session;
  desktop.close_before_register = previous;
  portal.unbind(20);
  expect("cancelled:");
  const auto registrations = desktop.registrations.size();
  portal.bind(21, 19, preferred, "", answer, true);
  portal.unbind(21);
  expect("cancelled:");
  choose(22);
  check(desktop.registrations.size() == registrations + 1, "stale replacement");
  desktop.finish();
  desktop.emit(kPath, kShortcuts, "ShortcutsChanged",
               g_variant_new("(o@a(sa{sv}))", previous.c_str(),
                             shortcuts("Press F19")));
  hear({});
  check(replies.empty(), "old choice crossed sessions");
  desktop.change("Press F9");  // Picking the same key is a choice too.
  expect("ok:Press F9");
  other.clear();
  portal.keymap_changed();
  hear({"22:lost:layout"});
  other = "F9";

  choose(23, "Press <Control>F9");
  desktop.finish();
  desktop.change("Press F19");
  expect("ok:Press F19");
  choose(24);
  desktop.change("Press F19");
  desktop.change("Press F9");
  expect("changed:Press F9");
  desktop.finish();
  choose(25);
  desktop.change("Press F19");
  desktop.finish("org.freedesktop.portal.Error.Failed");
  expect("configureFailed:");
  choose(26);
  desktop.finish("org.freedesktop.DBus.Error.UnknownMethod");
  expect("unsupported:");
  desktop.version = 1;
  start(27, true, true);
  desktop.answer(desktop.request, "Press F9");
  expect("unsupported:");
  desktop.version = 2;
  choose(28);
  desktop.finish();
  desktop.change("Press <Control>F9");
  expect("changed:Press <Control>F9");
  choose(29);
  desktop.finish();
  desktop.change("");
  expect("unassigned:");
  start(30, true);
  desktop.answer(desktop.request, "");
  expect("unassigned:");
  start(31, true);
  desktop.answer(desktop.request, nullptr, 2);
  expect("bindFailed:");
  choose(32);
  desktop.emit("/org/gnome/ScreenSaver", "org.gnome.ScreenSaver",
               "ActiveChanged", g_variant_new("(b)", TRUE));
  expect("locked:");
  desktop.finish();
  start(33);
  desktop.answer(desktop.request, "");
  expect("unassigned:");
  choose(34);
  desktop.finish();
  desktop.change(nullptr);
  expect("unassigned:");
  choose(35);
  desktop.finish();
  desktop.change("Press F19", "other");
  expect("unassigned:");
  choose(36, "");
  desktop.finish();
  desktop.change("Press F19");
  expect("ok:Press F19");
  start(37);
  grant();
  desktop.edge(true);
  hear({"37:down"});
  g_dbus_connection_signal_unsubscribe(desktop.bus, departures);
  g_test_dbus_stop(daemon);
  run([&] { return !events.empty(); });
  check(events == std::vector<std::string>{"37:lost:lost"}, "bus loss");
  check(replies.empty(), "second reply after shutdown");
  g_object_unref(desktop.bus);
  g_dbus_node_info_unref(desktop.info);
  g_object_unref(daemon);
  std::puts("talk portal: ok");
}
