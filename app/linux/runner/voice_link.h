#ifndef LALIA_VOICE_LINK_H
#define LALIA_VOICE_LINK_H

#include <glib.h>
#include <sys/types.h>

#include <functional>
#include <string>

// Compare both kernel identities, including when the runner is relocated
// into a user namespace. A pid of zero never denotes the expected child.
bool voice_peer_matches(int fd, uid_t uid, pid_t child);

// One launch, confined to the default GLib context. The connected callback
// borrows both nonblocking descriptors; stop the worker before returning
// from the disconnected callback (also called synchronously on cancellation
// or if prepare fails after allocating a name).
// Neither callback may re-enter or delete this object.
class VoiceLink {
 public:
  using Connected = std::function<void(int controls, int packets)>;
  using Disconnected = std::function<void()>;
  // Same epoch and microseconds as g_get_monotonic_time: GLib schedules
  // the wakeup in that domain even when tests offset the boundary checks.
  using Clock = std::function<gint64()>;
  VoiceLink(Connected connected, Disconnected disconnected,
            Clock now = g_get_monotonic_time);
  ~VoiceLink();
  VoiceLink(const VoiceLink&) = delete;
  VoiceLink& operator=(const VoiceLink&) = delete;

  // The child receives the name through its environment. It must wait
  // for the first stdin command, sent only after identify succeeds.
  bool prepare();
  const std::string& name() const { return name_; }
  bool identify(const std::string& name, pid_t child);
  void cancel(const std::string& name);

 private:
  struct Lane {
    int listener = -1;
    int socket = -1;
    guint watch = 0;
  };
  bool listen_on(Lane& lane, const char* suffix);
  void accept_from(Lane& lane);
  void close();
  static void stop_listening(Lane& lane);
  Connected connected_;
  Disconnected disconnected_;
  Clock now_;
  std::string name_;
  Lane controls_, packets_;
  pid_t child_ = -1;
  int pidfd_ = -1;
  guint exit_watch_ = 0;
  guint deadline_ = 0;
  gint64 expires_ = 0;
  bool paired_ = false;
};

#endif
