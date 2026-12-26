#pragma once

#include <sys/epoll.h>
#include <sys/socket.h>
#include <unistd.h>

#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <mutex>
#include <thread>

#include "bell.h"
#include "line.h"

// Only for worker_check: tool/linux-voice.py is a separate process and
// supplies a socket for each lane. The worker borrows this adapter's end.
class SocketLine {
 public:
  static LaliaLine open(int socket) {
    return {new SocketLine(socket),
            [](void* end, uint8_t* bytes, size_t most) {
              return transfer([&] {
                return recv(of(end).socket_, bytes, most, MSG_DONTWAIT);
              });
            },
            [](void* end, const uint8_t* bytes, size_t most) {
              return transfer([&] {
                return send(of(end).socket_, bytes, most,
                            MSG_DONTWAIT | MSG_NOSIGNAL);
              });
            },
            [](void* end, void (*wake)(void*), void* data) {
              auto& self = of(end);
              std::lock_guard<std::mutex> lock(self.mutex_);
              self.wake_ = wake;
              self.data_ = data;
              if (wake) wake(data);
            },
            [](void* end) { of(end).wake(); },
            [](void* end) {
              shutdown(of(end).socket_, SHUT_RDWR);
              of(end).wake();
            },
            [](void* end) { delete &of(end); }};
  }

 private:
  explicit SocketLine(int socket) : socket_(socket) {
    thread_ = std::thread([this] { tell(); });
  }
  ~SocketLine() {
    quit_.ring();
    thread_.join();
    close(socket_);
  }

  static SocketLine& of(void* end) { return *static_cast<SocketLine*>(end); }
  template <typename Action>
  static intptr_t transfer(Action action) {
    ssize_t count;
    do {
      count = action();
    } while (count < 0 && errno == EINTR);
    if (count >= 0) return count;
    return errno == EAGAIN || errno == EWOULDBLOCK ? -1 : 0;
  }

  void wake() {
    std::lock_guard<std::mutex> lock(mutex_);
    if (wake_) wake_(data_);
  }

  void tell() {
    const int news = epoll_create1(EPOLL_CLOEXEC);
    epoll_event quit{};
    quit.events = EPOLLIN;
    quit.data.fd = quit_.file();
    // Only what is new, or it would never rest beside bytes that wait.
    epoll_event line{};
    line.events = EPOLLIN | EPOLLOUT | EPOLLRDHUP | EPOLLET;
    line.data.fd = socket_;
    if (news < 0 || epoll_ctl(news, EPOLL_CTL_ADD, quit_.file(), &quit) < 0 ||
        epoll_ctl(news, EPOLL_CTL_ADD, socket_, &line) < 0) {
      std::perror("worker_check: watching the test sockets");
      std::_Exit(1);
    }
    for (epoll_event now;;) {
      const int count = epoll_wait(news, &now, 1, -1);
      if (count < 0 && errno == EINTR) continue;
      if (count != 1) {
        std::perror("worker_check: waiting for the test sockets");
        std::_Exit(1);
      }
      if (now.data.fd == quit_.file()) break;
      wake();
    }
    close(news);
  }

  const int socket_;
  Bell quit_;
  std::mutex mutex_;
  void (*wake_)(void*) = nullptr;
  void* data_ = nullptr;
  std::thread thread_;
};
