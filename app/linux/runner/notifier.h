#pragma once

#include <gio/gio.h>

#include <functional>
#include <map>
#include <memory>
#include <string>

// One notification for each key on the desktop's own server
// (org.freedesktop.Notifications). doc/design/notifications.md, section 4,
// has the states. Nothing here waits: a server that never answers holds one
// slot, and without a server or a bus nothing happens.
class Notifier {
 public:
  struct Note {
    std::string title;
    std::string body;  // Plain text.
    bool ring = false;
    bool fresh = true;  // Else only change one that is still there.
  };
  // `clicked` gets the key and the server's focus token, which can be empty.
  // `ring` is for a server that does not play `sound` (a file) itself.
  Notifier(GDBusConnection* bus, std::string app, std::string sound,
           std::function<void(const std::string&, const std::string&)> clicked,
           std::function<void()> ring);
  ~Notifier();
  Notifier(const Notifier&) = delete;
  Notifier& operator=(const Notifier&) = delete;

  void show(const std::string& key, Note note);
  void close(const std::string& key);
  // Before the process ends. Waits for the bus at most, never the server.
  void close_all();

 private:
  struct Slot {
    guint32 id = 0;  // Shown, unless it is being replaced.
    bool sending = false;
    enum { kNothing, kShow, kClose } wish = kNothing;
    Note next;
  };
  struct Reply;

  void send(const std::string& key, Note note);
  void notify(const std::string& key, const Note& note);
  void answered(const std::string& key, guint32 id);
  void withdraw(guint32 id);
  void ring_unless_quiet();
  void owner_changed();
  void signal(const char* name, GVariant* args);
  void call(const char* path, const char* interface, const char* method,
            GVariant* args, const char* reply, GDBusCallFlags flags,
            std::function<void(GVariant*)> done);

  GDBusConnection* bus_;
  const std::string app_;
  const std::string sound_;
  const std::function<void(const std::string&, const std::string&)> clicked_;
  const std::function<void()> ring_;
  GCancellable* ended_ = g_cancellable_new();
  guint signals_ = 0;
  guint owners_ = 0;
  std::map<std::string, Slot> slots_;
  std::string token_;
  guint32 token_id_ = 0;
  bool known_ = false;  // The abilities of the server that runs now.
  bool markup_ = false;
  bool actions_ = false;
  bool plays_ = false;
};
