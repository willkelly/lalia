// The notifier against a scripted server on a bus of its own. The server
// answers late, refuses, closes, restarts or never answers, in drawn orders.
// And its sound against a scripted sound library.
#include "notifier.h"

#include <dlfcn.h>
#include <glib/gstdio.h>
#include <unistd.h>

#include <cstdio>
#include <cstdlib>
#include <deque>
#include <random>
#include <set>

#include "chime.h"

namespace {
unsigned seed;

void check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "notifier history %u: %s\n", seed, what);
  std::exit(1);
}

constexpr const char* kName = "org.freedesktop.Notifications";
constexpr const char* kPath = "/org/freedesktop/Notifications";
constexpr const char* kXml =
    "<node><interface name='org.freedesktop.Notifications'>"
    "<method name='GetCapabilities'><arg type='as' direction='out'/></method>"
    "<method name='Notify'><arg type='s' direction='in'/>"
    "<arg type='u' direction='in'/><arg type='s' direction='in'/>"
    "<arg type='s' direction='in'/><arg type='s' direction='in'/>"
    "<arg type='as' direction='in'/><arg type='a{sv}' direction='in'/>"
    "<arg type='i' direction='in'/><arg type='u' direction='out'/></method>"
    "<method name='CloseNotification'><arg type='u' direction='in'/></method>"
    "</interface><interface name='fr.emersion.Mako'>"
    "<property name='Modes' type='as' access='read'/></interface></node>";

GDBusConnection* connect(GTestDBus* bus) {
  g_autoptr(GError) error = nullptr;
  auto* made = g_dbus_connection_new_for_address_sync(
      g_test_dbus_get_bus_address(bus),
      static_cast<GDBusConnectionFlags>(
          G_DBUS_CONNECTION_FLAGS_AUTHENTICATION_CLIENT |
          G_DBUS_CONNECTION_FLAGS_MESSAGE_BUS_CONNECTION),
      nullptr, nullptr, &error);
  check(made != nullptr, error ? error->message : "connect");
  return made;
}

// All that was sent before this on either side has been handled after it.
void settle(GDBusConnection* a, GDBusConnection* b) {
  // The longest chain after answer(): GetCapabilities reply (b to a),
  // Mako Get alongside Notify (a to b), Modes reply (b to a). Allow a
  // round to pass the sender's fence and one for the receiver per hop.
  for (int round = 0; round < 2 + 2 + 2; ++round) {
    for (auto* bus : {a, b}) {
      bool back = false;
      g_dbus_connection_call(
          bus, "org.freedesktop.DBus", "/", "org.freedesktop.DBus", "GetId",
          nullptr, nullptr, G_DBUS_CALL_FLAGS_NONE, G_MAXINT, nullptr,
          [](GObject* bus, GAsyncResult* result, gpointer back) {
            g_autoptr(GVariant) reply = g_dbus_connection_call_finish(
                G_DBUS_CONNECTION(bus), result, nullptr);
            *static_cast<bool*>(back) = true;
          },
          &back);
      while (!back) g_main_context_iteration(nullptr, TRUE);
      while (g_main_context_iteration(nullptr, FALSE)) {
      }
    }
  }
}

struct Server {
  struct Shown {
    std::string title, body;
  };
  explicit Server(GTestDBus* test) : bus(connect(test)) {
    node = g_dbus_node_info_new_for_xml(kXml, nullptr);
    static const GDBusInterfaceVTable methods = {
        [](GDBusConnection*, const gchar*, const gchar*, const gchar*,
           const gchar*, GVariant*, GDBusMethodInvocation* call,
           gpointer self) { static_cast<Server*>(self)->pending.push_back(call); },
        [](GDBusConnection*, const gchar*, const gchar*, const gchar*,
           const gchar*, GError**, gpointer self) -> GVariant* {
          const char* quiet[] = {"default", "dnd"};
          return g_variant_new_strv(quiet, static_cast<Server*>(self)->dnd ? 2 : 1);
        },
        nullptr, {}};
    check(g_dbus_connection_register_object(bus, kPath, node->interfaces[0],
                                            &methods, this, nullptr, nullptr),
          "register");
    check(g_dbus_connection_register_object(bus, "/fr/emersion/Mako",
                                            node->interfaces[1], &methods, this,
                                            nullptr, nullptr),
          "register mako");
  }
  ~Server() {
    while (!pending.empty()) answer(false);
    g_dbus_connection_close_sync(bus, nullptr, nullptr);
    g_dbus_node_info_unref(node);
    g_object_unref(bus);
  }
  void name(const char* method) {
    g_autoptr(GVariant) done = g_dbus_connection_call_sync(
        bus, "org.freedesktop.DBus", "/", "org.freedesktop.DBus", method,
        g_str_equal(method, "RequestName") ? g_variant_new("(su)", kName, 4)
                                           : g_variant_new("(s)", kName),
        nullptr, G_DBUS_CALL_FLAGS_NONE, -1, nullptr, nullptr);
    check(done != nullptr, method);
  }
  void restart(GDBusConnection* client) {
    name("ReleaseName");
    // What was on its way still belongs to the old one.
    settle(client, bus);
    while (!pending.empty()) answer(false);
    shown.clear();
    last = 0;  // The next one gives the same IDs to others.
    name("RequestName");
  }
  void emit(const char* signal, GVariant* args) {
    check(g_dbus_connection_emit_signal(bus, nullptr, kPath, kName, signal,
                                        args, nullptr),
          signal);
  }
  void answer(bool accept) {
    auto* call = pending.front();
    pending.pop_front();
    const std::string method = g_dbus_method_invocation_get_method_name(call);
    auto* args = g_dbus_method_invocation_get_parameters(call);
    // No server refuses to close what it shows, and nothing could be done.
    if (!accept && method != "CloseNotification") {
      g_dbus_method_invocation_return_error(call, G_IO_ERROR, G_IO_ERROR_BUSY,
                                            "refused");
    } else if (method == "GetCapabilities") {
      const char* all[] = {"body", "actions", "body-markup", "sound", nullptr};
      if (!sound) all[3] = nullptr;
      g_dbus_method_invocation_return_value(call, g_variant_new("(^as)", all));
    } else if (method == "Notify") {
      guint32 id;
      const char *title, *body;
      g_variant_get_child(args, 1, "u", &id);
      g_variant_get_child(args, 3, "&s", &title);
      g_variant_get_child(args, 4, "&s", &body);
      g_autoptr(GVariant) hints = g_variant_get_child_value(args, 6);
      if (!shown.count(id)) id = ++last;
      shown[id] = {title, body};
      g_autoptr(GVariant) file =
          g_variant_lookup_value(hints, "sound-file", G_VARIANT_TYPE_STRING);
      check(!file || sound, "a sound for a server that cannot play it");
      played += file != nullptr;
      g_dbus_method_invocation_return_value(call, g_variant_new("(u)", id));
    } else {
      guint32 id;
      g_variant_get(args, "(u)", &id);
      closed(id, 3);
      g_dbus_method_invocation_return_value(call, nullptr);
    }
  }
  void closed(guint32 id, guint32 why) {
    if (shown.erase(id))
      emit("NotificationClosed", g_variant_new("(uu)", id, why));
  }

  GDBusConnection* bus;
  GDBusNodeInfo* node;
  std::deque<GDBusMethodInvocation*> pending;
  std::map<guint32, Shown> shown;
  guint32 last = 0;
  int played = 0;
  bool sound = false;
  bool dnd = false;
};

void history(GTestDBus* test) {
  std::mt19937 random(seed);
  auto draw = [&](unsigned n) { return random() % n; };
  Server server(test);
  server.sound = draw(2);
  server.dnd = draw(4) == 0;
  auto* bus = connect(test);
  std::vector<std::pair<std::string, std::string>> clicks;
  int wanted = 0, rings = 0;
  Notifier notifier(
      bus, "app", "/chime.wav",
      [&](const std::string& key, const std::string& token) {
        clicks.emplace_back(key, token);
      },
      [&] { ++rings; });
  const bool present = draw(8) != 0;
  if (present) server.name("RequestName");
  const std::string keys[] = {"a", "b", "c"};
  auto show = [&](const std::string& key, int text) {
    const bool ring = draw(2);
    wanted += ring;
    notifier.show(key, {key, "<" + std::to_string(text) + "> & more", ring});
  };
  for (int step = 0; step < 40; ++step) {
    const auto& key = keys[draw(3)];
    switch (draw(8)) {
      case 0:
      case 1:
      case 2:
        show(key, step);
        break;
      case 3:
        notifier.close(key);
        break;
      case 4:
        if (!server.pending.empty()) server.answer(draw(6) != 0);
        break;
      case 5:
        if (!server.shown.empty()) server.closed(server.shown.begin()->first, 2);
        break;
      case 6:
        if (present && draw(3) == 0) {
          server.restart(bus);
          settle(bus, server.bus);
        }
        break;
      case 7: {
        // Only a notification that nobody replaces right now.
        settle(bus, server.bus);
        if (server.shown.empty() || !server.pending.empty()) break;
        const auto [id, note] = *server.shown.begin();
        const bool token = draw(2);
        clicks.clear();
        // Another application's token must not become ours.
        server.emit("ActivationToken",
                    g_variant_new("(us)", token ? id : id + 1000, "t"));
        server.emit("ActionInvoked", g_variant_new("(us)", id, "default"));
        server.closed(id, 2);
        settle(bus, server.bus);
        check(clicks.size() == 1 && clicks[0].first == note.title &&
                  clicks[0].second == (token ? "t" : ""),
              "a click tells its chat once, with its own token");
      }
    }
    if (draw(2)) settle(bus, server.bus);
    std::multiset<std::string> titles;
    for (auto& [id, note] : server.shown) titles.insert(note.title);
    for (auto& name : keys)
      check(titles.count(name) <= 1, "two notifications for one chat");
  }
  auto finish = [&] {
    for (settle(bus, server.bus); !server.pending.empty();
         settle(bus, server.bus))
      server.answer(true);
  };
  // What was asked for last is what is there, whatever happened before.
  std::map<std::string, std::string> left, found;
  for (auto& key : keys) {
    if (draw(3)) {
      show(key, 100);
      left[key] = "&lt;100&gt; &amp; more";
    } else {
      notifier.close(key);
    }
  }
  // An edit changes only what is there.
  for (auto& key : keys) {
    if (draw(2)) continue;
    notifier.show(key, {key, "edited", false, false});
    if (left.count(key)) left[key] = "edited";
  }
  finish();
  for (auto& [id, note] : server.shown) found[note.title] = note.body;
  check(found == (present ? left : decltype(left){}), "the wrong ones are left");
  check(server.played + rings <= wanted, "more rings than asked for");
  const int before = server.played + rings;
  notifier.show("a", {"a", "first", false});
  notifier.show("a", {"a", "ring", true});
  notifier.show("a", {"a", "then an edit", false});
  finish();
  if (present) check(server.played + rings - before <= 1, "rang twice");
  const bool quiet = present && server.dnd && !server.sound;
  check(server.played + rings - before == (quiet ? 0 : 1), "one ring");
  // An answer that never comes holds nothing up.
  notifier.show("b", {"b", "late", false});
  settle(bus, server.bus);
  notifier.close_all();
  settle(bus, server.bus);
  if (present) {
    auto* late = server.pending.front();
    server.pending.pop_front();
    while (!server.pending.empty()) server.answer(true);
    server.pending.push_back(late);
  }
  for (auto& [id, note] : server.shown)
    check(note.title == "b", "still there after the end");
  g_dbus_connection_close_sync(bus, nullptr, nullptr);
  g_object_unref(bus);
}

// The library is missing until it is installed, the sound server comes and
// goes, does not answer for a while or breaks off.
void sounds(GTestDBus* test, const char* pulse) {
  std::mt19937 random(seed);
  auto draw = [&](unsigned n) { return random() % n; };
  // The same library, steered from here.
  auto* steer = dlopen(pulse, RTLD_NOW | RTLD_LOCAL);
  check(steer != nullptr, "the scripted sound library");
  auto* set = reinterpret_cast<void (*)(bool, bool, bool)>(
      dlsym(steer, "fake_set"));
  auto* count = reinterpret_cast<void (*)(int*, size_t*)>(
      dlsym(steer, "fake_count"));
  auto* wait =
      reinterpret_cast<void (*)(int, int)>(dlsym(steer, "fake_wait"));
  g_autofree char* folder = g_dir_make_tmp("lalia-chime-XXXXXX", nullptr);
  check(folder != nullptr, "a folder");
  // dlopen remembers even a deleted symlink. A temporary directory name
  // used again must not install the library early in the next history.
  const std::string library =
      std::string(folder) + "/pulse-" + std::to_string(seed) + ".so";
  const std::string wave = std::string(folder) + "/chime.wav";
  check(g_file_set_contents(wave.c_str(), std::string(144, 'x').c_str(), 144,
                            nullptr),
        "a sound file");
  std::vector<std::string> told;
  Chime chime(library, wave,
              [&](const std::string& why) { told.push_back(why); });
  Server server(test);
  auto* bus = connect(test);
  server.name("RequestName");
  Notifier notifier(bus, "app", wave, [](auto&, auto&) {},
                    [&] { chime.play(); });
  bool installed = false, running = false, breaks = false;
  std::string expected;  // The kind of the last reason.
  size_t changes = 0;
  for (int step = 0; step < 12; ++step) {
    switch (draw(4)) {
      case 0:
        if (!installed) check(symlink(pulse, library.c_str()) == 0, "install");
        installed = true;
        break;
      case 1:
        running = !running;
        break;
      case 2:
        breaks = !breaks;
        break;
      default:
        break;
    }
    const bool held = installed && draw(2);
    set(running, held, breaks);
    int calls, after;
    size_t bytes, heard;
    count(&calls, &bytes);
    const auto title = std::to_string(step);
    notifier.show("a", {title, "text", true});
    if (held) notifier.show("b", {title, "text", true});
    for (settle(bus, server.bus); !server.pending.empty();
         settle(bus, server.bus))
      server.answer(true);
    // The notifications are there, whatever the sound does.
    std::multiset<std::string> titles;
    for (auto& [id, note] : server.shown) titles.insert(note.title);
    check(titles.count(title) == (held ? 2 : 1), "the sound held it back");
    if (held) check(chime.playing(), "a sound without an answer has ended");
    set(running, false, breaks);
    while (chime.playing()) g_main_context_iteration(nullptr, TRUE);
    count(&after, &heard);
    // One that comes while another one waits is dropped.
    const int expected_calls = installed ? 1 : 0;
    if (after - calls != expected_calls)
      std::fprintf(stderr, "step %d: %d sound calls, expected %d\n", step,
                   after - calls, expected_calls);
    check(after - calls == expected_calls, "one sound at a time");
    check(heard - bytes == (installed && running && !breaks ? 100 : 0),
          "the whole sound");
    const std::string kind = !installed ? "the sound library is missing: "
                             : !running ? "no sound server: "
                             : breaks   ? "the sound broke off: "
                                        : "";
    changes += kind != expected;
    expected = kind;
    check(told.size() == changes, "each reason is told once");
    check(chime.silence().compare(0, kind.size(), kind) == 0 &&
              chime.silence().empty() == kind.empty(),
          "the reason");
    check(told.empty() || told.back() == chime.silence(), "the last reason");
  }
  // Nobody is told after the end, also not by a sound that still waits.
  told.clear();
  int calls = 0;
  if (installed) {
    size_t bytes;
    count(&calls, &bytes);
    set(false, true, false);
    Chime ended(library, wave,
                [&](const std::string& why) { told.push_back(why); });
    ended.play();
    wait(calls + 1, 0);
  }
  set(false, false, false);
  if (installed) wait(0, calls + 1);
  while (g_main_context_iteration(nullptr, FALSE)) {
  }
  check(told.empty(), "told after the end");
  notifier.close_all();
  // Else the server gets this call after its end.
  settle(bus, server.bus);
  g_dbus_connection_close_sync(bus, nullptr, nullptr);
  g_object_unref(bus);
  g_unlink(library.c_str());
  g_unlink(wave.c_str());
  g_rmdir(folder);
}
}  // namespace

int main(int count, char** args) {
  check(count == 2, "usage: notifier_check SOUND-LIBRARY");
  auto* bus = g_test_dbus_new(G_TEST_DBUS_NONE);
  g_test_dbus_up(bus);
  g_autofree char* pulse = g_canonicalize_filename(args[1], nullptr);
  // The landing counts the parts that came to their end.
  int passed = 0;
  for (; seed < 300; ++seed) sounds(bus, pulse);
  ++passed;
  for (seed = 0; seed < 2000; ++seed) history(bus);
  ++passed;
  // Without a bus there is only the ring.
  int rings = 0;
  Notifier none(nullptr, "app", "", [](auto&, auto&) {}, [&] { ++rings; });
  none.show("a", {"a", "b", true});
  none.close("a");
  none.close_all();
  check(rings == 1, "no bus");
  ++passed;
  g_test_dbus_down(bus);
  g_object_unref(bus);
  std::printf("# pass %d\n", passed);
}
