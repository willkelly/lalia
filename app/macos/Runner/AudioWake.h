#pragma once

#include <dispatch/dispatch.h>

#include <atomic>

// One semaphore credit covers every wake up to the worker taking it.
// The callback only borrows this object; it never copies a shared_ptr.
class AudioWake {
 public:
  void signal() noexcept {
    if (!pending_.exchange(true)) dispatch_semaphore_signal(semaphore_);
  }

  bool wait(bool sleeps) {
    const auto until = sleeps ? DISPATCH_TIME_FOREVER : DISPATCH_TIME_NOW;
    if (dispatch_semaphore_wait(semaphore_, until)) return !sleeps;
    pending_.exchange(false);
    return true;
  }

 private:
  static_assert(std::atomic<bool>::is_always_lock_free);
  std::atomic<bool> pending_{false};
  dispatch_semaphore_t semaphore_ = dispatch_semaphore_create(0);
};
