#include "voice_runner.h"

#include <system_error>
#include <utility>

namespace {
void drop(const VoiceLines& lines) {
  for (const auto& line : lines) line.drop(line.end);
}
}  // namespace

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

void VoiceRunner::start(const VoiceLines& lines) {
  std::unique_lock<std::mutex> lock(mutex_);
  if (closing_) return drop(lines);
  if (!worker_.joinable()) {
    try {
      worker_ = std::thread(&VoiceRunner::work, this);
    } catch (const std::system_error&) {
      // The core takes the end of its lines as "the sound failed".
      return drop(lines);
    }
  }
  joins_.push_back(lines);
  lock.unlock();
  woken_.notify_one();
}

void VoiceRunner::stop() {
  // Under the lock none of them can already be dropped.
  std::lock_guard<std::mutex> lock(mutex_);
  for (const auto& lines : joins_)
    for (const auto& line : lines) line.stop(line.end);
}

void VoiceRunner::work() {
  std::unique_lock<std::mutex> lock(mutex_);
  while (true) {
    woken_.wait(lock, [this] { return closing_ || !joins_.empty(); });
    if (joins_.empty()) return;
    const auto lines = joins_.front();
    lock.unlock();
    run_(lines);
    lock.lock();
    joins_.pop_front();
    drop(lines);
  }
}
