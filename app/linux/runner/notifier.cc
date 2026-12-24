#include "notifier.h"

#include <iterator>
#include <utility>

namespace {
constexpr const char* kName = "org.freedesktop.Notifications";
constexpr const char* kPath = "/org/freedesktop/Notifications";
constexpr int kNoTimeLimit = G_MAXINT;
}  // namespace

struct Notifier::Reply {
  std::function<void(GVariant*)> done;
};

Notifier::Notifier(
    GDBusConnection* bus, std::string app, std::string sound,
    std::function<void(const std::string&, const std::string&)> clicked,
    std::function<void()> ring)
    : bus_(bus ? G_DBUS_CONNECTION(g_object_ref(bus)) : nullptr),
      app_(std::move(app)),
      sound_(std::move(sound)),
      clicked_(std::move(clicked)),
      ring_(std::move(ring)) {
  if (!bus_) return;
  signals_ = g_dbus_connection_signal_subscribe(
      bus_, kName, kName, nullptr, kPath, nullptr, G_DBUS_SIGNAL_FLAGS_NONE,
      [](GDBusConnection*, const gchar*, const gchar*, const gchar*,
         const gchar* name, GVariant* args, gpointer self) {
        static_cast<Notifier*>(self)->signal(name, args);
      },
      this, nullptr);
  owners_ = g_dbus_connection_signal_subscribe(
      bus_, "org.freedesktop.DBus", "org.freedesktop.DBus", "NameOwnerChanged",
      "/org/freedesktop/DBus", kName, G_DBUS_SIGNAL_FLAGS_NONE,
      [](GDBusConnection*, const gchar*, const gchar*, const gchar*,
         const gchar*, GVariant* args, gpointer self) {
        if (!g_variant_is_of_type(args, G_VARIANT_TYPE("(sss)"))) return;
        static_cast<Notifier*>(self)->owner_changed();
      },
      this, nullptr);
}

Notifier::~Notifier() {
  g_cancellable_cancel(ended_);
  g_object_unref(ended_);
  if (!bus_) return;
  g_dbus_connection_signal_unsubscribe(bus_, signals_);
  g_dbus_connection_signal_unsubscribe(bus_, owners_);
  g_object_unref(bus_);
}

// The answer comes later on this thread, with null for every failure. After
// the end of this object it does not come.
void Notifier::call(const char* path, const char* interface, const char* method,
                    GVariant* args, const char* reply, GDBusCallFlags flags,
                    std::function<void(GVariant*)> done) {
  g_dbus_connection_call(
      bus_, kName, path, interface, method, args, G_VARIANT_TYPE(reply), flags,
      kNoTimeLimit, ended_,
      [](GObject* bus, GAsyncResult* result, gpointer data) {
        std::unique_ptr<Reply> reply(static_cast<Reply*>(data));
        g_autoptr(GError) error = nullptr;
        g_autoptr(GVariant) value = g_dbus_connection_call_finish(
            G_DBUS_CONNECTION(bus), result, &error);
        if (g_error_matches(error, G_IO_ERROR, G_IO_ERROR_CANCELLED)) return;
        reply->done(value);
      },
      new Reply{std::move(done)});
}

void Notifier::show(const std::string& key, Note note) {
  if (!bus_) {
    if (note.ring) ring_();
    return;
  }
  const auto old = slots_.find(key);
  if (!note.fresh && (old == slots_.end() || old->second.wish == Slot::kClose))
    return;
  auto& slot = slots_[key];
  if (!slot.sending) {
    send(key, std::move(note));
    return;
  }
  // The newest text wins, but it must not swallow a ring that still waits.
  note.ring |= slot.wish == Slot::kShow && slot.next.ring;
  slot.wish = Slot::kShow;
  slot.next = std::move(note);
}

void Notifier::close(const std::string& key) {
  auto found = slots_.find(key);
  if (found == slots_.end()) return;
  auto& slot = found->second;
  if (slot.sending) {
    slot.wish = Slot::kClose;
    return;
  }
  withdraw(slot.id);
  slots_.erase(found);
}

void Notifier::close_all() {
  if (!bus_) return;
  bool sent = false;
  for (const auto& entry : slots_) {
    const Slot& slot = entry.second;
    if (slot.sending || !slot.id) continue;
    withdraw(slot.id);
    sent = true;
  }
  slots_.clear();
  if (sent) g_dbus_connection_flush_sync(bus_, nullptr, nullptr);
}

void Notifier::withdraw(guint32 id) {
  g_dbus_connection_call(bus_, kName, kPath, kName, "CloseNotification",
                         g_variant_new("(u)", id), nullptr,
                         G_DBUS_CALL_FLAGS_NO_AUTO_START, kNoTimeLimit, nullptr,
                         nullptr, nullptr);
}

// Learn once for each server what it can do, then hand over.
void Notifier::send(const std::string& key, Note note) {
  slots_[key].sending = true;
  if (known_) {
    notify(key, note);
    return;
  }
  call(kPath, kName, "GetCapabilities", nullptr, "(as)", G_DBUS_CALL_FLAGS_NONE,
       [this, key, note = std::move(note)](GVariant* reply) {
         markup_ = actions_ = plays_ = false;
         known_ = reply != nullptr;
         if (!reply) {
           if (note.ring) ring_();
           answered(key, 0);
           return;
         }
         g_autoptr(GVariantIter) names = nullptr;
         g_variant_get(reply, "(as)", &names);
         const char* name;
         while (g_variant_iter_next(names, "&s", &name)) {
           markup_ |= g_str_equal(name, "body-markup");
           actions_ |= g_str_equal(name, "actions");
           plays_ |= g_str_equal(name, "sound");
         }
         notify(key, note);
       });
}

void Notifier::notify(const std::string& key, const Note& note) {
  GVariantBuilder actions, hints;
  g_variant_builder_init(&actions, G_VARIANT_TYPE("as"));
  if (actions_) {
    g_variant_builder_add(&actions, "s", "default");
    g_variant_builder_add(&actions, "s", "Open");
  }
  g_variant_builder_init(&hints, G_VARIANT_TYPE("a{sv}"));
  auto hint = [&](const char* name, GVariant* value) {
    g_variant_builder_add(&hints, "{sv}", name, value);
  };
  hint("desktop-entry", g_variant_new_string(app_.c_str()));
  hint("category", g_variant_new_string("im.received"));
  hint("urgency", g_variant_new_byte(1));
  if (note.ring && plays_)
    hint("sound-file", g_variant_new_string(sound_.c_str()));
  else
    hint("suppress-sound", g_variant_new_boolean(TRUE));
  g_autofree char* safe = g_markup_escape_text(note.body.c_str(), -1);
  call(kPath, kName, "Notify",
       g_variant_new("(susssasa{sv}i)", "Lalia", slots_[key].id, "",
                     note.title.c_str(), markup_ ? safe : note.body.c_str(),
                     &actions, &hints, -1),
       "(u)", G_DBUS_CALL_FLAGS_NONE, [this, key](GVariant* reply) {
         guint32 id = 0;
         if (reply) g_variant_get(reply, "(u)", &id);
         answered(key, id);
       });
  if (note.ring && !plays_) ring_unless_quiet();
}

void Notifier::answered(const std::string& key, guint32 id) {
  auto found = slots_.find(key);
  if (found == slots_.end()) return;
  auto& slot = found->second;
  slot.sending = false;
  // A refused replacement leaves the old notification on the screen.
  if (id) slot.id = id;
  const auto wish = std::exchange(slot.wish, Slot::kNothing);
  // A newer one gets its own try, also after a refusal.
  if (wish == Slot::kShow) {
    send(key, std::move(slot.next));
    return;
  }
  if (slot.id && wish == Slot::kClose) withdraw(slot.id);
  if (!slot.id || wish == Slot::kClose) slots_.erase(found);
}

// Only mako is asked. A server that never answers stays silent.
void Notifier::ring_unless_quiet() {
  call("/fr/emersion/Mako", "org.freedesktop.DBus.Properties", "Get",
       g_variant_new("(ss)", "fr.emersion.Mako", "Modes"), "(v)",
       G_DBUS_CALL_FLAGS_NO_AUTO_START, [this](GVariant* reply) {
         if (reply) {
           g_autoptr(GVariant) modes = nullptr;
           g_variant_get(reply, "(v)", &modes);
           if (g_variant_is_of_type(modes, G_VARIANT_TYPE_STRING_ARRAY)) {
             g_autofree const char** names = g_variant_get_strv(modes, nullptr);
             if (g_strv_contains(names, "do-not-disturb") ||
                 g_strv_contains(names, "dnd"))
               return;
           }
         }
         ring_();
       });
}

// Whatever ran before is gone, and its IDs mean nothing to the next server.
// A call on its way gets its own answer or failure.
void Notifier::owner_changed() {
  known_ = false;
  for (auto it = slots_.begin(); it != slots_.end();) {
    it->second.id = 0;
    it = it->second.sending ? std::next(it) : slots_.erase(it);
  }
}

void Notifier::signal(const char* name, GVariant* args) {
  guint32 id;
  if (g_str_equal(name, "ActivationToken") &&
      g_variant_is_of_type(args, G_VARIANT_TYPE("(us)"))) {
    const char* token;
    g_variant_get(args, "(u&s)", &id, &token);
    token_id_ = id;
    token_ = token;
    return;
  }
  const bool action = g_str_equal(name, "ActionInvoked") &&
                      g_variant_is_of_type(args, G_VARIANT_TYPE("(us)"));
  if (!action && !(g_str_equal(name, "NotificationClosed") &&
                   g_variant_is_of_type(args, G_VARIANT_TYPE("(uu)"))))
    return;
  g_variant_get_child(args, 0, "u", &id);
  for (auto it = slots_.begin(); it != slots_.end(); ++it) {
    if (it->second.id != id || it->second.sending) continue;
    const auto key = it->first;
    slots_.erase(it);
    if (!action) return;
    withdraw(id);
    const auto token = token_id_ == id ? std::exchange(token_, {}) : "";
    clicked_(key, token);
    return;
  }
}
