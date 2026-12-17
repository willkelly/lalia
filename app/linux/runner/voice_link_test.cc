#include "voice_link.h"

#include <dirent.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cerrno>
#include <cstddef>
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace {
void check(bool ok, const char* message) {
  if (!ok) {
    std::fprintf(stderr, "voice link: %s\n", message);
    std::exit(1);
  }
}

void check_descriptors() {
  auto* directory = opendir("/proc/self/fd");
  check(directory != nullptr, "inspect inherited descriptors");
  while (auto* entry = readdir(directory)) {
    if (entry->d_name[0] == '.') continue;
    const int fd = std::atoi(entry->d_name);
    check(fd <= STDERR_FILENO || fd == dirfd(directory),
          "inherited descriptor");
  }
  closedir(directory);
}

int connect_to(const std::string& name, const char* lane, int flags = 0) {
  const auto path = "lalia.voice." + name + lane;
  sockaddr_un address{};
  address.sun_family = AF_UNIX;
  check(path.size() < sizeof(address.sun_path), "bad name");
  memcpy(address.sun_path + 1, path.data(), path.size());
  const auto fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | flags, 0);
  check(fd >= 0, "socket");
  if (connect(fd, reinterpret_cast<sockaddr*>(&address),
              offsetof(sockaddr_un, sun_path) + 1 + path.size()) == 0)
    return fd;
  check(flags && errno == EAGAIN, "connect");
  close(fd);
  return -1;
}

void pending() {
  gint64 now = -30 * G_TIME_SPAN_SECOND;
  int closed = 0;
  VoiceLink link([](int, int) { check(false, "unexpected connection"); },
                 [&] { ++closed; }, [&] { return now; });
  check(link.prepare() && g_main_context_iteration(nullptr, false) &&
            link.name().empty() && closed == 1,
        "pending deadline");
  now = g_get_monotonic_time();
  check(link.prepare(), "prepare cancellation");
  const int queued = connect_to(link.name(), ".control");
  link.cancel(link.name());
  close(queued);
  check(link.prepare() && !g_main_context_iteration(nullptr, false) &&
            closed == 2,
        "cancelled source survived");

  int wait[2];
  check(pipe(wait) == 0, "child barrier");
  const auto child = fork();
  check(child >= 0, "fork");
  if (!child) {
    close(wait[1]);
    char byte;
    _exit(read(wait[0], &byte, 1) == 0 ? 0 : 1);
  }
  close(wait[0]);
  check(link.identify(link.name(), child), "identify live process");
  int barrier[2];
  check(socketpair(AF_UNIX, SOCK_STREAM, 0, barrier) == 0, "dispatch barrier");
  const auto other = fork();
  check(other >= 0, "fork other");
  if (!other) {
    close(wait[1]);
    close(barrier[0]);
    const auto fd = connect_to(link.name(), ".control");
    char byte;
    if (write(barrier[1], "c", 1) != 1 || read(barrier[1], &byte, 1) != 1)
      _exit(1);
    _exit(recv(fd, &byte, 1, MSG_DONTWAIT) == 0 ? 0 : 1);
  }
  close(barrier[1]);
  char byte;
  check(read(barrier[0], &byte, 1) == 1 &&
            g_main_context_iteration(nullptr, false) &&
            write(barrier[0], "d", 1) == 1,
        "dispatch wrong child");
  close(barrier[0]);
  int status;
  check(waitpid(other, &status, 0) == other && WIFEXITED(status) &&
            !WEXITSTATUS(status) && closed == 2,
        "wrong live PID accepted");
  now += 30 * G_TIME_SPAN_SECOND;
  const auto late = connect_to(link.name(), ".media");
  check(g_main_context_iteration(nullptr, false) && closed == 3 &&
            link.name().empty(),
        "arrival at deadline");
  close(late);
  close(wait[1]);
  siginfo_t info{};
  check(waitid(P_PID, child, &info, WEXITED | WNOWAIT) == 0, "wait for exit");
  check(link.prepare() && !link.identify(link.name(), child) &&
            link.name().empty() && closed == 4,
        "identified exited child");
  check(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
            !WEXITSTATUS(status),
        "child exit");
}

void run(bool partial) {
  auto* loop = g_main_loop_new(nullptr, false);
  bool paired = false;
  VoiceLink link(
      [&](int control, int media) {
        check(!paired && !partial, "unexpected pair");
        paired = true;
        check(send(control, "c", 1, MSG_NOSIGNAL) == 1 &&
                  send(media, "m", 1, MSG_NOSIGNAL) == 1,
              "lane handshake");
      },
      [&]() { g_main_loop_quit(loop); });
  check(link.prepare(), "listen");
  const std::string old = link.name();
  link.cancel(old);
  check(link.prepare() && link.name() != old, "name reuse");
  link.cancel(old);
  const auto name = link.name();
  check(name.size() == 32, "late cancel");
  int start[2];
  check(pipe(start) == 0, "pipe");
  // Spawn a child which execs this test to discard all inherited
  // CLOEXEC descriptors. No rendezvous name in the command line.
  const pid_t child = fork();
  check(child >= 0, "fork");
  if (!child) {
    close(start[1]);
    if (dup2(start[0], STDIN_FILENO) < 0 ||
        setenv("LALIA_VOICE", name.c_str(), 1))
      _exit(1);
    close(start[0]);
    execl("/proc/self/exe", "link_check", partial ? "partial" : "both",
          nullptr);
    _exit(1);
  }
  close(start[0]);
  // A stranger arriving before PID acknowledgement cannot be promoted.
  const auto early = connect_to(name, ".control");
  check(voice_peer_matches(early, geteuid(), getpid()) &&
            !voice_peer_matches(early, geteuid() ^ 1, getpid()) &&
            !voice_peer_matches(early, geteuid(), child),
        "kernel UID/PID checks");
  check(g_main_context_iteration(nullptr, false), "dispatch early stranger");
  char byte;
  check(read(early, &byte, 1) == 0, "early stranger retained");
  close(early);
  check(!link.identify(old, child) && link.identify(name, child),
        "child identity");
  // Fill both backlogs after acknowledgement. The real child uses a
  // blocking connect off the UI and peer loops. GLib must drain both.
  for (const char* lane : {".control", ".media"}) {
    int count = 0;
    for (; count < 128; ++count) {
      const int fd = connect_to(name, lane, SOCK_NONBLOCK);
      if (fd < 0) break;
      close(fd);
    }
    check(count > 0 && count < 128, "no backlog pressure");
  }
  check(write(start[1], "s", 1) == 1, "start child");
  close(start[1]);
  g_main_loop_run(loop);
  int status = 0;
  check(waitpid(child, &status, 0) == child && WIFEXITED(status) &&
            WEXITSTATUS(status) == 0,
        "child failed");
  check(link.name().empty() && paired != partial, "link lifecycle");
  g_main_loop_unref(loop);
}
}  // namespace

int main(int argc, char** argv) {
  if (argc == 2) {
    check_descriptors();
    char byte;
    if (read(STDIN_FILENO, &byte, 1) != 1) return 1;
    const std::string name = getenv("LALIA_VOICE");
    const int media = connect_to(name, ".media");
    if (!voice_peer_matches(media, geteuid(), getppid())) return 1;
    if (!strcmp(argv[1], "partial")) return 0;
    const int control = connect_to(name, ".control");
    if (!voice_peer_matches(control, geteuid(), getppid())) return 1;
    if (read(control, &byte, 1) != 1 || byte != 'c') return 1;
    return read(media, &byte, 1) == 1 && byte == 'm' ? 0 : 1;
  }
  // Build launchers may pass their own descriptors. Start clean before
  // opening any links; the exec child must still catch every leaked fd.
  closefrom(STDERR_FILENO + 1);
  pending();
  run(false);
  run(true);
  std::puts(
      "Voice rendezvous: verified both lanes, backlog and pending child exit");
}
