#pragma once

#include <sys/eventfd.h>
#include <unistd.h>

#include <cerrno>

// Wakes a loop that waits for files, from any thread. However often it rang,
// one hear() is enough.
class Bell {
 public:
  Bell() : file_(eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)) {}
  ~Bell() {
    if (file_ >= 0) close(file_);
  }
  Bell(const Bell&) = delete;
  Bell& operator=(const Bell&) = delete;

  // It can be read once it has rung. -1: there is none.
  int file() const { return file_; }
  void ring() {
    while (eventfd_write(file_, 1) < 0 && errno == EINTR) {
    }
  }
  void hear() {
    eventfd_t count;
    while (eventfd_read(file_, &count) < 0 && errno == EINTR) {
    }
  }

 private:
  const int file_;
};
