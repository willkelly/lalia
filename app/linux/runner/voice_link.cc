#include "voice_link.h"

#include <glib-unix.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/un.h>
#include <unistd.h>

#include <cerrno>
#include <cstddef>
#include <cstring>
#include <utility>

namespace {
void remove_watch(guint& watch) {
  if (watch) g_source_remove(std::exchange(watch, 0));
}

void release(int& fd) {
  if (fd >= 0) ::close(std::exchange(fd, -1));
}

bool live(int pidfd) {
  pollfd entry{pidfd, POLLIN, 0};
  return pidfd >= 0 && poll(&entry, 1, 0) == 0;
}

}  // namespace

bool voice_peer_matches(int fd, uid_t uid, pid_t child) {
  ucred peer{};
  socklen_t size = sizeof(peer);
  return child > 0 &&
         getsockopt(fd, SOL_SOCKET, SO_PEERCRED, &peer, &size) == 0 &&
         size == sizeof(peer) && peer.uid == uid && peer.pid == child;
}

VoiceLink::VoiceLink(Connected connected, Disconnected disconnected, Clock now)
    : connected_(std::move(connected)),
      disconnected_(std::move(disconnected)),
      now_(std::move(now)) {}

VoiceLink::~VoiceLink() { close(); }

bool VoiceLink::listen_on(Lane& lane, const char* suffix) {
  sockaddr_un address{};
  address.sun_family = AF_UNIX;
  const std::string path = "lalia.voice." + name_ + suffix;
  if (path.size() >= sizeof(address.sun_path)) return false;
  memcpy(address.sun_path + 1, path.data(), path.size());
  lane.listener =
      socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
  if (lane.listener < 0 ||
      bind(lane.listener, reinterpret_cast<sockaddr*>(&address),
           offsetof(sockaddr_un, sun_path) + 1 + path.size()) ||
      listen(lane.listener, 64))
    return false;
  lane.watch = g_unix_fd_add(
      lane.listener, G_IO_IN,
      [](int fd, GIOCondition condition, gpointer data) -> gboolean {
        auto* link = static_cast<VoiceLink*>(data);
        if (condition & (G_IO_ERR | G_IO_HUP | G_IO_NVAL)) {
          link->close();
          return G_SOURCE_REMOVE;
        }
        auto& lane =
            fd == link->controls_.listener ? link->controls_ : link->packets_;
        link->accept_from(lane);
        return lane.watch ? G_SOURCE_CONTINUE : G_SOURCE_REMOVE;
      },
      this);
  return lane.watch != 0;
}

bool VoiceLink::prepare() {
  if (!name_.empty()) return false;
  unsigned char bytes[16];
  if (getentropy(bytes, sizeof(bytes))) return false;
  constexpr char hex[] = "0123456789abcdef";
  for (const auto byte : bytes) {
    name_ += hex[byte >> 4];
    name_ += hex[byte & 15];
  }
  expires_ = now_() + 30 * G_TIME_SPAN_SECOND;
  if (!listen_on(controls_, ".control") || !listen_on(packets_, ".media")) {
    close();
    return false;
  }
  g_autoptr(GSource) deadline = g_timeout_source_new(0);
  g_source_set_ready_time(deadline, expires_);
  g_source_set_callback(
      deadline,
      [](gpointer data) -> gboolean {
        static_cast<VoiceLink*>(data)->close();
        return G_SOURCE_REMOVE;
      },
      this, nullptr);
  deadline_ = g_source_attach(deadline, nullptr);
  return true;
}

bool VoiceLink::identify(const std::string& name, pid_t child) {
  if (name_.empty() || name != name_ || child_ != -1 || child <= 0 ||
      child == getpid())
    return false;
  pidfd_ = syscall(SYS_pidfd_open, child, 0);
  if (!live(pidfd_) || now_() >= expires_) {
    close();
    return false;
  }
  child_ = child;
  exit_watch_ = g_unix_fd_add(
      pidfd_, G_IO_IN,
      [](int, GIOCondition, gpointer data) -> gboolean {
        static_cast<VoiceLink*>(data)->close();
        return G_SOURCE_REMOVE;
      },
      this);
  return true;
}

void VoiceLink::accept_from(Lane& lane) {
  // Bound the work per dispatch so a busy listener can't starve a PID
  // acknowledgement, the other lane, child exit or the original deadline.
  for (int count = 0; count < 16; ++count) {
    if (now_() >= expires_) return close();
    int fd =
        accept4(lane.listener, nullptr, nullptr, SOCK_NONBLOCK | SOCK_CLOEXEC);
    if (fd < 0) {
      if (errno == EAGAIN || errno == EINTR || errno == ECONNABORTED) return;
      return close();
    }
    if (!voice_peer_matches(fd, geteuid(), child_)) {
      release(fd);
      continue;
    }
    lane.socket = fd;
    stop_listening(lane);
    if (!live(pidfd_)) return close();
    lane.watch = g_unix_fd_add(
        fd, static_cast<GIOCondition>(G_IO_HUP | G_IO_ERR),
        [](int, GIOCondition, gpointer data) -> gboolean {
          static_cast<VoiceLink*>(data)->close();
          return G_SOURCE_REMOVE;
        },
        this);
    if (controls_.socket >= 0 && packets_.socket >= 0) {
      remove_watch(deadline_);
      paired_ = true;
      connected_(controls_.socket, packets_.socket);
    }
    return;
  }
}

void VoiceLink::stop_listening(Lane& lane) {
  remove_watch(lane.watch);
  release(lane.listener);
}

void VoiceLink::cancel(const std::string& name) {
  if (name == name_) close();
}

void VoiceLink::close() {
  if (name_.empty()) return;
  remove_watch(deadline_);
  remove_watch(exit_watch_);
  stop_listening(controls_);
  stop_listening(packets_);
  if (std::exchange(paired_, false)) {
    shutdown(controls_.socket, SHUT_RDWR);
    shutdown(packets_.socket, SHUT_RDWR);
  }
  disconnected_();
  release(controls_.socket);
  release(packets_.socket);
  release(pidfd_);
  child_ = -1;
  name_.clear();
}
