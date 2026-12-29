#include "talk_portal.h"

#include <gio/gio.h>

#include <algorithm>
#include <utility>

namespace {
constexpr char kDesktop[] = "org.freedesktop.portal.Desktop";
constexpr char kPath[] = "/org/freedesktop/portal/desktop";
constexpr char kRegistry[] = "org.freedesktop.host.portal.Registry";
constexpr char kShortcuts[] = "org.freedesktop.portal.GlobalShortcuts";
constexpr char kRequest[] = "org.freedesktop.portal.Request";
constexpr char kSession[] = "org.freedesktop.portal.Session";
constexpr char kAction[] = "hold-to-talk";
constexpr char kLogin[] = "org.freedesktop.login1";
constexpr char kManager[] = "org.freedesktop.login1.Manager";
constexpr char kLoginSession[] = "org.freedesktop.login1.Session";
constexpr char kProperties[] = "org.freedesktop.DBus.Properties";

std::string token() {
  g_autofree char* uuid = g_uuid_string_random();
  return g_strdelimit(uuid, "-", '_');
}

std::string assignment(GVariant* shortcuts) {
  if (!shortcuts || g_variant_n_children(shortcuts) != 1) return {};
  const char *id, *trigger;
  g_autoptr(GVariant) fields = nullptr;
  g_variant_get_child(shortcuts, 0, "(&s@a{sv})", &id, &fields);
  if (!g_str_equal(id, kAction) ||
      !g_variant_lookup(fields, "trigger_description", "&s", &trigger))
    return {};
  return trigger;
}
}  // namespace

// GlobalShortcuts only returns a display string. GNOME wraps a single
// accelerator in its translated "Press %s". Never accept a substring: it
// might name a modifier chord, another function key or a second accelerator.
bool TalkPortal::matches(const std::string& actual, const std::string& preferred) {
  if (preferred.empty()) return false;
  auto single = [&](const std::string& key) {
    if (actual == key || actual == "Press " + key) return true;
    std::string format = g_dgettext("xdg-desktop-portal-gnome", "Press %s");
    const auto at = format.find("%s");
    return at != std::string::npos && actual == format.replace(at, 2, key);
  };
  // GTK also spells XF86Launch5 as Launch5.
  return single(preferred) ||
         (preferred.compare(0, 4, "XF86") == 0 && single(preferred.substr(4)));
}

int TalkPortal::key_for(const std::string& actual, const Preferred& resolve) {
  for (int n = 2; n <= 24; ++n) {
    if (n != 10 && matches(actual, resolve(n))) return n;
  }
  return 0;
}

// A replacement uses a private connection of its own. The old connection's
// bus reply releases only the newest request, even across a separate unbind.
struct TalkPortal::Handoff {
  bool closing = false;
  std::weak_ptr<Session> next;
};

struct TalkPortal::Session : std::enable_shared_from_this<Session> {
  enum class Stage {
    connecting, registering, creating, binding, version, configuring, ready, ended
  };
  Stage stage = Stage::connecting;
  const int64_t generation;
  const Preferred resolve;
  int key;
  std::string preferred;
  const std::string restore;
  const bool configure;
  const std::shared_ptr<Handoff> handoff;
  Answer answer;
  Event event;
  GCancellable* cancel = g_cancellable_new();
  GDBusConnection* bus = nullptr;
  guint watch = 0, responses = 0, closures = 0, changes = 0;
  guint screen = 0, saver = 0;
  GDBusConnection* system = nullptr;
  guint sleep = 0, lock = 0, hint = 0;
  std::string owner, sender, session, request;
  bool accepted = false;
  GVariant* response = nullptr;
  std::string initial, candidate;
  bool announced = false;
  bool held = false, reported = false;

  Session(int64_t generation, int key, Preferred lookup, std::string restore,
          Answer answer, Event event, bool configure,
          std::shared_ptr<Handoff> handoff)
      : generation(generation),
        resolve(std::move(lookup)),
        key(key),
        preferred(resolve(key)),
        restore(std::move(restore)),
        configure(configure),
        handoff(std::move(handoff)),
        answer(std::move(answer)),
        event(std::move(event)) {}

  // Each completion belongs to the attempt that sent it. Cancellation
  // alone cannot recall a success already queued for the main context.
  using Weak = std::weak_ptr<Session>;
  static std::shared_ptr<Session> take(gpointer data) {
    std::unique_ptr<Weak> weak(static_cast<Weak*>(data));
    auto self = weak->lock();
    return self && self->stage != Stage::ended ? self : nullptr;
  }

  void start() {
    if (stage == Stage::ended) return;
    if (handoff->closing) {
      handoff->next = weak_from_this();
      return;
    }
    if (preferred.empty() || (configure && !restore.empty()))
      return end("unavailable");
    // Never inherit the shared connection's portal identity or start a
    // replacement bus. Both supported desktops publish the session address.
    const char* address = g_getenv("DBUS_SESSION_BUS_ADDRESS");
    if (!address || !*address) return end("unavailable");
    g_dbus_connection_new_for_address(
        address,
        static_cast<GDBusConnectionFlags>(
            G_DBUS_CONNECTION_FLAGS_AUTHENTICATION_CLIENT |
            G_DBUS_CONNECTION_FLAGS_MESSAGE_BUS_CONNECTION),
        nullptr, cancel,
        [](GObject*, GAsyncResult* result, gpointer data) {
          g_autoptr(GDBusConnection) bus =
              g_dbus_connection_new_for_address_finish(result, nullptr);
          auto self = take(data);
          if (!self) return;
          if (!bus) return self->end("unavailable");
          self->connected(g_steal_pointer(&bus));
        },
        new Weak(weak_from_this()));
  }

  void connected(GDBusConnection* connection) {
    bus = connection;
    g_dbus_connection_set_exit_on_close(bus, FALSE);
    sender = g_dbus_connection_get_unique_name(bus) + 1;
    std::replace(sender.begin(), sender.end(), '.', '_');
    auto monitor = [&](const char* name) {
      return g_dbus_connection_signal_subscribe(
          bus, name, name, "ActiveChanged", nullptr, nullptr,
          G_DBUS_SIGNAL_FLAGS_NONE, interruption, this, nullptr);
    };
    screen = monitor("org.gnome.ScreenSaver");
    saver = monitor("org.freedesktop.ScreenSaver");
    g_bus_get(
        G_BUS_TYPE_SYSTEM, cancel,
        [](GObject*, GAsyncResult* result, gpointer data) {
          g_autoptr(GDBusConnection) system = g_bus_get_finish(result, nullptr);
          auto self = take(data);
          if (self && system) self->monitor_login(g_steal_pointer(&system));
        },
        new Weak(weak_from_this()));
    // Pin every call and signal to the same portal process. A replacement
    // knows neither our app ID nor our session. Never rearm on its arrival.
    watch = g_bus_watch_name_on_connection(
        bus, kDesktop, G_BUS_NAME_WATCHER_FLAGS_AUTO_START,
        [](GDBusConnection*, const char*, const char* name, gpointer data) {
          auto self = static_cast<Weak*>(data)->lock();
          if (!self || self->stage != Stage::connecting) return;
          self->owner = name;
          self->stage = Stage::registering;
          self->call(kRegistry, "Register",
                     g_variant_new("(sa{sv})", APPLICATION_ID, nullptr),
                     G_VARIANT_TYPE_UNIT);
        },
        [](GDBusConnection*, const char*, gpointer data) {
          auto self = static_cast<Weak*>(data)->lock();
          if (self) self->end(self->owner.empty() ? "unavailable" : "lost");
        },
        new Weak(weak_from_this()),
        [](gpointer data) { delete static_cast<Weak*>(data); });
  }

  // A locker may notify the session bus, logind, or both. A lock request
  // alone is enough to disarm. Unlock and resume never restore a shortcut.
  static void interruption(GDBusConnection*, const char*, const char*,
                           const char*, const char* name, GVariant* args,
                           gpointer data) {
    auto* self = static_cast<Session*>(data);
    if (g_str_equal(name, "Lock")) return self->end("locked");
    gboolean active;
    if (g_str_equal(name, "PropertiesChanged")) {
      if (!g_variant_is_of_type(args, G_VARIANT_TYPE("(sa{sv}as)"))) return;
      g_autoptr(GVariant) values = g_variant_get_child_value(args, 1);
      if (!g_variant_lookup(values, "LockedHint", "b", &active)) return;
    } else {
      if (!g_variant_is_of_type(args, G_VARIANT_TYPE("(b)"))) return;
      g_variant_get(args, "(b)", &active);
    }
    if (active)
      self->end(g_str_equal(name, "PrepareForSleep") ? "sleep" : "locked");
  }

  void monitor_login(GDBusConnection* connection) {
    system = connection;
    g_dbus_connection_set_exit_on_close(system, FALSE);
    sleep = g_dbus_connection_signal_subscribe(
        system, kLogin, kManager, "PrepareForSleep", "/org/freedesktop/login1",
        nullptr, G_DBUS_SIGNAL_FLAGS_NONE, interruption, this, nullptr);
    // Resolve the caller's graphical session, even for a systemd user unit.
    g_dbus_connection_call(
        system, kLogin, "/org/freedesktop/login1", kManager, "GetSession",
        g_variant_new("(s)", "auto"), G_VARIANT_TYPE("(o)"),
        G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, cancel,
        [](GObject* source, GAsyncResult* result, gpointer data) {
          g_autoptr(GVariant) reply = g_dbus_connection_call_finish(
              G_DBUS_CONNECTION(source), result, nullptr);
          auto self = take(data);
          if (!self || !reply) return;
          const char* path;
          g_variant_get(reply, "(&o)", &path);
          self->lock = g_dbus_connection_signal_subscribe(
              self->system, kLogin, kLoginSession, "Lock", path, nullptr,
              G_DBUS_SIGNAL_FLAGS_NONE, interruption, self.get(), nullptr);
          self->hint = g_dbus_connection_signal_subscribe(
              self->system, kLogin, kProperties, "PropertiesChanged", path,
              kLoginSession, G_DBUS_SIGNAL_FLAGS_NONE, interruption, self.get(),
              nullptr);
        },
        new Weak(weak_from_this()));
  }

  void call(const char* interface, const char* method, GVariant* args,
            const GVariantType* type) {
    g_dbus_connection_call(
        bus, owner.c_str(), kPath, interface, method, args, type,
        G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, cancel,
        [](GObject* source, GAsyncResult* result, gpointer data) {
          g_autoptr(GVariant) reply = g_dbus_connection_call_finish(
              G_DBUS_CONNECTION(source), result, nullptr);
          auto self = take(data);
          if (!self) return;
          if (self->stage == Stage::registering) {
            if (!reply) return self->end("register");
            return self->create();
          }
          if (!reply) return self->end("unavailable");
          const char* path;
          g_variant_get(reply, "(&o)", &path);
          if (self->request != path) return self->end("unavailable");
          self->accepted = true;
          self->finish_request();
        },
        new Weak(weak_from_this()));
  }

  void create() {
    stage = Stage::creating;
    const auto id = token();
    session = std::string(kPath) + "/session/" + sender + "/" + id;
    // Subscribe before CreateSession: even Response can beat the call
    // completion. Unsubscribing on this same thread fences these callbacks.
    auto listen = [&](const char* interface, const char* member,
                      const char* path) {
      return g_dbus_connection_signal_subscribe(
          bus, owner.c_str(), interface, member, path, nullptr,
          G_DBUS_SIGNAL_FLAGS_NONE,
          [](GDBusConnection*, const char*, const char* path, const char* iface,
             const char* name, GVariant* args, gpointer data) {
            static_cast<Session*>(data)->signal(path, iface, name, args);
          },
          this, nullptr);
    };
    responses = listen(kRequest, "Response", nullptr);
    closures = listen(kSession, "Closed", session.c_str());
    changes = listen(kShortcuts, nullptr, kPath);
    GVariantBuilder options;
    begin_request(&options);
    g_variant_builder_add(&options, "{sv}", "session_handle_token",
                          g_variant_new_string(id.c_str()));
    call(kShortcuts, "CreateSession", g_variant_new("(a{sv})", &options),
         G_VARIANT_TYPE("(o)"));
  }

  void begin_request(GVariantBuilder* options) {
    accepted = false;
    const auto id = token();
    request = std::string(kPath) + "/request/" + sender + "/" + id;
    g_variant_builder_init(options, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(options, "{sv}", "handle_token",
                          g_variant_new_string(id.c_str()));
  }

  void bind() {
    // GNOME can list nothing until BindShortcuts actually grabs the key.
    // Settings and DMS reuse a saved action by ID. There is no silent flag.
    stage = Stage::binding;
    GVariantBuilder options, actions, fields;
    begin_request(&options);
    g_variant_builder_init(&fields, G_VARIANT_TYPE_VARDICT);
    g_variant_builder_add(&fields, "{sv}", "description",
                          g_variant_new_string("Hold to talk"));
    g_variant_builder_add(&fields, "{sv}", "preferred_trigger",
                          g_variant_new_string(preferred.c_str()));
    g_variant_builder_init(&actions, G_VARIANT_TYPE("a(sa{sv})"));
    g_variant_builder_add(&actions, "(sa{sv})", kAction, &fields);
    call(kShortcuts, "BindShortcuts",
         g_variant_new("(oa(sa{sv})sa{sv})", session.c_str(), &actions, "",
                       &options),
         G_VARIANT_TYPE("(o)"));
  }

  void finish_request() {
    if (!accepted || !response) return;
    request.clear();
    g_autoptr(GVariant) result = g_steal_pointer(&response);
    guint code;
    g_autoptr(GVariant) fields = nullptr;
    g_variant_get(result, "(u@a{sv})", &code, &fields);
    if (code) {
      if (stage == Stage::binding && code == 2) return end("bindFailed");
      return end(code == 1 ? "denied" : "unavailable");
    }
    if (stage == Stage::creating) {
      const char* handle;
      // The portal returns a string for historical reasons.
      if (!g_variant_lookup(fields, "session_handle", "&s", &handle) ||
          session != handle)
        return end("unavailable");
      return bind();
    }
    g_autoptr(GVariant) actions = g_variant_lookup_value(
        fields, "shortcuts", G_VARIANT_TYPE("a(sa{sv})"));
    const auto actual = assignment(actions);
    if (!configure && actual.empty()) return end("unassigned");
    if ((announced && initial != actual) ||
        (!restore.empty() && restore != actual))
      return end("changed", actual.c_str());
    if (configure) {
      // BindShortcuts returns the remembered key, even if it is a chord
      // we cannot use. Let the person replace it in the desktop's window.
      initial = actual;
      stage = Stage::version;
      return configure_call(kProperties, "Get",
                            g_variant_new("(ss)", kShortcuts, "version"),
                            G_VARIANT_TYPE("(v)"));
    }
    grant(actual);
  }

  void configure_call(const char* interface, const char* method, GVariant* args,
                      const GVariantType* type) {
    g_dbus_connection_call(
        bus, owner.c_str(), kPath, interface, method, args, type,
        G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, cancel,
        [](GObject* source, GAsyncResult* result, gpointer data) {
          g_autoptr(GError) error = nullptr;
          g_autoptr(GVariant) reply = g_dbus_connection_call_finish(
              G_DBUS_CONNECTION(source), result, &error);
          auto self = take(data);
          if (!self) return;
          if (!reply) {
            const bool missing =
                g_error_matches(error, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_METHOD) ||
                g_error_matches(error, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_PROPERTY) ||
                g_error_matches(error, G_DBUS_ERROR, G_DBUS_ERROR_UNKNOWN_INTERFACE);
            return self->end(missing ? "unsupported" : "configureFailed");
          }
          if (self->stage == Stage::version) {
            g_autoptr(GVariant) value = nullptr;
            g_variant_get(reply, "(v)", &value);
            if (!g_variant_is_of_type(value, G_VARIANT_TYPE_UINT32) ||
                g_variant_get_uint32(value) < 2)
              return self->end("unsupported");
            self->stage = Stage::configuring;
            self->accepted = false;
            self->configure_call(
                kShortcuts, "ConfigureShortcuts",
                g_variant_new("(osa{sv})", self->session.c_str(), "", nullptr),
                G_VARIANT_TYPE_UNIT);
            self->event(self->generation, "choosing", g_get_monotonic_time(),
                        nullptr, self->initial.c_str());
            return;
          }
          // Success alone says nothing about the choice. Cancellation can
          // be silent. ShortcutsChanged can also precede this reply.
          self->accepted = true;
          if (!self->candidate.empty()) self->grant(self->candidate);
        },
        new Weak(weak_from_this()));
  }

  void grant(const std::string& actual) {
    if (!matches(actual, preferred)) {
      // A desktop can remember its first grant. Only an explicit silent
      // test may try it. Watch the layout of the granted key from now on.
      const int kept = restore.empty() ? key_for(actual, resolve) : 0;
      if (!kept) return end("changed", actual.c_str());
      key = kept;
      preferred = resolve(key);
    }
    stage = Stage::ready;
    auto reply = std::move(answer);
    reply(nullptr, actual.c_str());
  }

  void signal(const char* path, const char* iface, const char* name,
              GVariant* args) {
    if (g_str_equal(iface, kSession)) return end("closed");
    if (g_str_equal(iface, kRequest)) {
      if (request != path || response) return;
      if (!g_variant_is_of_type(args, G_VARIANT_TYPE("(ua{sv})")))
        return end("unavailable");
      response = g_variant_ref(args);
      return finish_request();
    }
    const char* handle;
    if (g_str_equal(name, "ShortcutsChanged")) {
      if (!g_variant_is_of_type(args, G_VARIANT_TYPE("(oa(sa{sv}))")))
        return end("changed");
      g_autoptr(GVariant) actions = nullptr;
      g_variant_get(args, "(&o@a(sa{sv}))", &handle, &actions);
      if (session != handle) return;
      const auto actual = assignment(actions);
      if (stage == Stage::configuring && candidate.empty()) {
        if (actual.empty()) return end("unassigned");
        candidate = actual;
        if (accepted) grant(candidate);
        return;
      }
      // GNOME announces the initial grab before answering BindShortcuts.
      if (stage != Stage::binding || announced)
        return end("changed", actual.c_str());
      announced = true;
      initial = actual;
      return;
    }
    const bool down = g_str_equal(name, "Activated");
    if (!down && !g_str_equal(name, "Deactivated")) return;
    if (!g_variant_is_of_type(args, G_VARIANT_TYPE("(osta{sv})")))
      return end("lost");
    const char* id;
    g_variant_get_child(args, 0, "&o", &handle);
    g_variant_get_child(args, 1, "&s", &id);
    if (session != handle || !g_str_equal(id, kAction) || held == down) return;
    held = down;
    // An activation during setup must be released before a fresh press.
    if (stage != Stage::ready || (!down && !reported)) return;
    reported = down;
    // The portal timestamp has an undefined epoch and can be zero.
    event(generation, down ? "down" : "up", g_get_monotonic_time(), nullptr,
          nullptr);
  }

  void end(const char* reason, const char* actual = nullptr) {
    if (stage == Stage::ended) return;
    const bool ready = stage == Stage::ready;
    stage = Stage::ended;
    g_cancellable_cancel(cancel);
    g_clear_object(&cancel);
    g_clear_pointer(&response, g_variant_unref);
    if (watch) g_bus_unwatch_name(watch);
    if (system) {
      for (auto id : {sleep, lock, hint})
        if (id) g_dbus_connection_signal_unsubscribe(system, id);
      g_clear_object(&system);
    }
    if (bus) {
      for (auto id : {responses, closures, changes, screen, saver})
        if (id) g_dbus_connection_signal_unsubscribe(bus, id);
      if (!g_dbus_connection_is_closed(bus)) {
        auto close = [&](const std::string& path, const char* interface) {
          if (path.empty()) return;
          g_dbus_connection_call(bus, owner.c_str(), path.c_str(), interface,
                                 "Close", nullptr, nullptr,
                                 G_DBUS_CALL_FLAGS_NO_AUTO_START, -1, nullptr,
                                 nullptr, nullptr);
        };
        close(request, kRequest);
        close(session, kSession);
        // A local flush can finish before the daemon has read either
        // Close. Let the bus itself acknowledge everything ahead of GetId
        // before disconnecting or registering another session.
        handoff->closing = true;
        g_dbus_connection_call(
            bus, "org.freedesktop.DBus", "/", "org.freedesktop.DBus", "GetId",
            nullptr, G_VARIANT_TYPE("(s)"), G_DBUS_CALL_FLAGS_NONE, -1, nullptr,
            [](GObject* source, GAsyncResult* result, gpointer data) {
              std::unique_ptr<std::shared_ptr<Handoff>> pending(
                  static_cast<std::shared_ptr<Handoff>*>(data));
              auto* bus = G_DBUS_CONNECTION(source);
              if (auto* reply =
                      g_dbus_connection_call_finish(bus, result, nullptr))
                g_variant_unref(reply);
              g_dbus_connection_close(bus, nullptr, nullptr, nullptr);
              auto& handoff = **pending;
              handoff.closing = false;
              auto next = handoff.next.lock();
              handoff.next.reset();
              if (next) next->start();
            },
            new std::shared_ptr<Handoff>(handoff));
      }
      g_clear_object(&bus);
    }
    if (!ready) {
      auto reply = std::move(answer);
      reply(reason, actual);
    } else if (!g_str_equal(reason, "cancelled")) {
      event(generation, "lost", g_get_monotonic_time(), reason, actual);
    }
  }
};

TalkPortal::TalkPortal(Event event)
    : event_(std::move(event)), handoff_(std::make_shared<Handoff>()) {}

TalkPortal::~TalkPortal() { lose("cancelled"); }

void TalkPortal::bind(int64_t generation, int key, Preferred preferred,
                      std::string restore, Answer answer, bool configure) {
  if (generation <= last_) return answer("stale", nullptr);
  last_ = generation;
  lose("cancelled");
  session_ = std::make_shared<Session>(generation, key, std::move(preferred),
                                       std::move(restore), std::move(answer),
                                       event_, configure, handoff_);
  session_->start();
}

void TalkPortal::keymap_changed() {
  // GDK on Wayland announces even a reissue of the same keymap.
  if (session_ && session_->stage != Session::Stage::ended &&
      session_->resolve(session_->key) != session_->preferred)
    lose("layout");
}

void TalkPortal::unbind(int64_t generation) {
  if (generation == last_) lose("cancelled");
}

void TalkPortal::lose(const char* reason) {
  auto session = std::move(session_);
  if (session) session->end(reason);
}
