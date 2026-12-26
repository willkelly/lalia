#ifndef LALIA_VOICE_RUNNER_H
#define LALIA_VOICE_RUNNER_H

#include <condition_variable>
#include <deque>
#include <functional>
#include <mutex>
#include <thread>
#include <utility>

// Runs voice over the two sockets of each join, one join after the other.
// The sockets are its own from start() on, and each is closed once.
class VoiceRunner {
 public:
  using Run = std::function<void(int control, int media)>;
  explicit VoiceRunner(Run run);
  ~VoiceRunner();
  VoiceRunner(const VoiceRunner&) = delete;
  VoiceRunner& operator=(const VoiceRunner&) = delete;

  // Never waits: the join before may still be ending.
  void start(int control, int media);
  // Ends every join so far, without waiting for it.
  void stop();
  // The same, and waits until all have ended. A later one is only closed.
  void finish();

 private:
  using Sockets = std::pair<int, int>;
  void work();

  Run run_;
  std::mutex mutex_;
  std::condition_variable woken_;
  // The first one runs; it leaves when its sockets are closed.
  std::deque<Sockets> joins_;
  bool closing_ = false;
  std::thread worker_;
};

#endif
