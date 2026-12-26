#include "voice_runner.h"

#include <sys/socket.h>
#include <unistd.h>

#include <system_error>

VoiceRunner::VoiceRunner(Run run) : run_(std::move(run)) {}

VoiceRunner::~VoiceRunner() { finish(); }

void VoiceRunner::finish() {
  {
    std::lock_guard<std::mutex> lock(mutex_);
    closing_ = true;
  }
  stop();
  woken_.notify_one();
  if (worker_.joinable()) worker_.join();
}

void VoiceRunner::start(int control, int media) {
  bool closing;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    closing = closing_;
  }
  if (closing) {
    close(control);
    close(media);
    return;
  }
  if (!worker_.joinable()) {
    try {
      worker_ = std::thread(&VoiceRunner::work, this);
    } catch (const std::system_error&) {
      // The core takes the end of its sockets as "the sound failed".
      close(control);
      close(media);
      return;
    }
  }
  {
    std::lock_guard<std::mutex> lock(mutex_);
    joins_.emplace_back(control, media);
  }
  woken_.notify_one();
}

void VoiceRunner::stop() {
  // Under the lock no number here can already belong to another file.
  std::lock_guard<std::mutex> lock(mutex_);
  for (const auto& sockets : joins_) {
    shutdown(sockets.first, SHUT_RDWR);
    shutdown(sockets.second, SHUT_RDWR);
  }
}

void VoiceRunner::work() {
  std::unique_lock<std::mutex> lock(mutex_);
  while (true) {
    woken_.wait(lock, [this] { return closing_ || !joins_.empty(); });
    if (joins_.empty()) return;
    const auto sockets = joins_.front();
    lock.unlock();
    run_(sockets.first, sockets.second);
    lock.lock();
    joins_.pop_front();
    close(sockets.first);
    close(sockets.second);
  }
}
