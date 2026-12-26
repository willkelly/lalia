#include "voice_runner.h"

#include <dirent.h>
#include <fcntl.h>
#include <poll.h>
#include <sys/socket.h>
#include <unistd.h>

#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <random>
#include <vector>

namespace {
void check(bool ok, const char* message) {
  if (ok) return;
  std::fprintf(stderr, "voice runner: %s\n", message);
  std::exit(1);
}

int open_files() {
  auto* directory = opendir("/proc/self/fd");
  int count = 0;
  while (readdir(directory)) ++count;
  closedir(directory);
  return count;
}

// The core's ends of one join.
struct Join {
  int control, media;
};

Join join(VoiceRunner& runner) {
  int control[2], media[2];
  check(!socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, control) &&
            !socketpair(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC, 0, media),
        "make sockets");
  runner.start(control[1], media[1]);
  return {control[0], media[0]};
}

bool ended(const Join& join) {
  pollfd wait{join.control, POLLIN, 0};
  char byte;
  return poll(&wait, 1, -1) == 1 && recv(join.control, &byte, 1, 0) == 0;
}

// For all that stop() has reached, once it has returned: without a wait.
bool ended_now(const Join& join) {
  char byte;
  return recv(join.control, &byte, 1, MSG_DONTWAIT) == 0;
}

void leave(const Join& join) {
  close(join.control);
  close(join.media);
}

// Joins, leaves, closing of the app and failing sound in any order.
void history(unsigned seed) {
  std::mt19937 draw(seed);
  const int before = open_files();
  std::atomic<int> running{0}, ran{0};
  int joined = 0;
  std::vector<Join> left;
  {
    // Like voice_run: ends with the core's socket, or by itself.
    VoiceRunner runner([&](int control, int media) {
      check(++running == 1, "two joins ran at once");
      char byte;
      while (recv(control, &byte, 1, 0) == 1 && byte != 'x') {
      }
      check(fcntl(control, F_GETFD) >= 0 && fcntl(media, F_GETFD) >= 0,
            "sockets closed while running");
      shutdown(control, SHUT_RDWR);
      shutdown(media, SHUT_RDWR);
      ++ran;
      --running;
    });
    std::vector<Join> live;
    for (int n = draw() % 30; n > 0; --n) {
      switch (draw() % 5) {
        case 0:
        case 1:
          live.push_back(join(runner));
          ++joined;
          break;
        case 2:  // The core leaves.
          if (live.empty()) break;
          leave(live.front());
          live.erase(live.begin());
          break;
        case 3:  // The sound fails.
          if (live.empty()) break;
          check(send(live.front().control, "x", 1, MSG_NOSIGNAL) == 1,
                "tell to fail");
          check(ended(live.front()), "the core learns of the failure");
          leave(live.front());
          live.erase(live.begin());
          break;
        case 4:
          runner.stop();
          for (const auto& one : live) {
            check(ended_now(one), "stop ends every join");
            leave(one);
          }
          live.clear();
          break;
      }
    }
    if (draw() % 2) runner.stop();
    left = live;
  }
  // Some were still in voice when the app closed.
  for (const auto& one : left) {
    check(ended_now(one), "closing ends every join");
    leave(one);
  }
  check(ran == joined, "every join ran once");
  check(open_files() == before, "sockets left open or closed twice");
}

// Closing waits for the worker, and so for ever if stop() leaves out a join
// that has not begun. This says so before any history can wait.
void stop_reaches_all() {
  VoiceRunner runner([](int control, int) {
    char byte;
    while (recv(control, &byte, 1, 0) == 1) {
    }
  });
  const Join joins[] = {join(runner), join(runner), join(runner)};
  runner.stop();
  for (const auto& one : joins) {
    check(ended_now(one), "stop ends the join that runs and all that wait");
    leave(one);
  }
}

// The process may end after finish() without a destructor.
void finish_waits() {
  bool written = false;
  VoiceRunner runner([&](int control, int) {
    char byte;
    while (recv(control, &byte, 1, 0) == 1) {
    }
    written = true;
  });
  const Join before = join(runner);
  runner.finish();
  check(written, "finish waits for the end of a join");
  const Join late = join(runner);
  check(ended_now(late), "a join after the end is closed");
  runner.finish();
  leave(before);
  leave(late);
}
}  // namespace

int main() {
  finish_waits();
  stop_reaches_all();
  for (unsigned seed = 0; seed < 3000; ++seed) history(seed);
  std::puts("voice runner: ok");
}
