#ifndef LALIA_VOICE_RUNNER_H
#define LALIA_VOICE_RUNNER_H

#include <array>
#include <condition_variable>
#include <deque>
#include <functional>
#include <mutex>
#include <thread>

#include "line.h"

// Controls and packets.
using VoiceLines = std::array<LaliaLine, 2>;

// Runs voice over the two lines of each join, one join after the other. The
// lines are its own from start() on, and each is dropped once.
class VoiceRunner {
 public:
  using Run = std::function<void(const VoiceLines& lines)>;
  explicit VoiceRunner(Run run);
  ~VoiceRunner();
  VoiceRunner(const VoiceRunner&) = delete;
  VoiceRunner& operator=(const VoiceRunner&) = delete;

  // Never waits: the join before may still be ending.
  void start(const VoiceLines& lines);
  // Ends every join so far, without waiting for it.
  void stop();
  // The same, and waits until all have ended. A later one is only dropped.
  void finish();

 private:
  void work();

  Run run_;
  std::mutex mutex_;
  std::condition_variable woken_;
  // The first one runs; it leaves before its lines are dropped.
  std::deque<VoiceLines> joins_;
  bool closing_ = false;
  std::thread worker_;
};

#endif
