#pragma once

#include "AudioWake.h"
#include "../../../backend/voice/recording.h"

#include <chrono>
#include <memory>
#include <mutex>
#include <system_error>
#include <thread>
#include <utility>

extern "C" {
struct LaliaPcm {
  void* data;
  // Lend initialized 48 kHz stereo frames, 0 if empty, -1 on revocation.
  intptr_t (*read)(void*, float* interleaved, size_t frames);
  // Like LaliaLine: signal only. Clearing waits out the last callback.
  void (*wakes)(void*, void (*wake)(void*), void* context);
  void (*drop)(void*);
};

// Both endpoints once, or neither. Resolve only in the already loaded core.
bool lalia_take_picked_sound(uint64_t session, uint64_t number, LaliaLine* line,
                             LaliaPcm* pcm);
}

// One worker for the window. Only the latest successful take may wait
// behind an ending recording. Sleep and drain interrupt without joining.
class PickedSound {
 public:
  ~PickedSound() {
    {
      std::lock_guard lock(mutex_);
      closing_ = true;
      interrupt();
    }
    wake_.signal();
    if (worker_.joinable()) worker_.join();
  }

  bool record(decltype(&lalia_take_picked_sound) take, uint64_t session,
              uint64_t number) {
    if (!take || !session || !number) return false;
    auto job = std::make_shared<Job>(number);
    if (!take(session, number, &job->line, &job->pcm)) return false;
    std::lock_guard lock(mutex_);
    if (!worker_.joinable()) {
      try {
        worker_ = std::thread(&PickedSound::work, this);
      } catch (const std::system_error&) {
        return false;
      }
    }
    interrupt();
    latest_ = std::move(job);
    wake_.signal();
    return true;
  }

  void stop() {
    std::lock_guard lock(mutex_);
    interrupt();
  }

 private:
  struct Job {
    explicit Job(uint64_t number) : number(number) {}
    Job(const Job&) = delete;
    Job& operator=(const Job&) = delete;
    ~Job() {
      if (!line.drop) return;  // The take failed.
      pcm.drop(pcm.data);
      line.drop(line.end);
    }

    static void signal(void* context) {
      static_cast<AudioWake*>(context)->signal();
    }

    // The recording line only carries packets towards the node. Even
    // with no PCM or pending write, a line wake can mean the end.
    bool open() const {
      uint8_t byte;
      return line.read(line.end, &byte, 1) == -1;
    }

    void run(AudioWake& wake) const {
      auto* recorder = lalia_recording_create(&line, number);
      if (!recorder) return;
      line.wakes(line.end, signal, &wake);
      pcm.wakes(pcm.data, signal, &wake);
      // Ten milliseconds per read. The core bounds the queue and drops
      // oldest frames; keep no second queue on this side.
      constexpr intptr_t frames = 480;
      float pairs[frames][2]{};
      while (open()) {
        const auto n = pcm.read(pcm.data, pairs[0], frames);
        if (n < 0 || n > frames || !open()) break;
        if (!n) {
          if (!lalia_recording_pump(recorder)) break;
          wake.wait(true);
          continue;
        }
        using namespace std::chrono;
        const auto now = steady_clock::now().time_since_epoch();
        const auto us = duration_cast<microseconds>(now).count();
        // One picked stream. PCM alone says nothing about app playback.
        if (!lalia_recording_hear(recorder, 1, pairs, static_cast<size_t>(n),
                                  static_cast<uint64_t>(us)))
          break;
      }
      pcm.wakes(pcm.data, nullptr, nullptr);
      line.wakes(line.end, nullptr, nullptr);
      // Never flush the recorder's tail into a retired selection.
      lalia_recording_destroy(recorder);
    }

    const uint64_t number;
    LaliaLine line{};
    LaliaPcm pcm{};
  };

  void interrupt() {
    if (!latest_) return;
    latest_->line.stop(latest_->line.end);
    latest_.reset();
  }

  void work() {
    for (;;) {
      std::shared_ptr<Job> job;
      {
        std::lock_guard lock(mutex_);
        if (closing_) return;
        job = latest_;
      }
      if (!job) {
        wake_.wait(true);
        continue;
      }
      job->run(wake_);
      std::lock_guard lock(mutex_);
      if (latest_ == job) latest_.reset();
    }
  }

  AudioWake wake_;
  std::mutex mutex_;
  std::shared_ptr<Job> latest_;
  bool closing_ = false;
  std::thread worker_;
};
