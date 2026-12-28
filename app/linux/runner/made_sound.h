#pragma once

#include <cstdint>
#include <deque>
#include <functional>
#include <map>
#include <optional>
#include <random>
#include <string>
#include <vector>

#include "sound.h"

// Ends the check and names the history, so that it can be played again.
[[noreturn]] void wrong(const std::string& what);

// Drawn the same way on every system, unlike the standard's distributions.
class Draw {
 public:
  explicit Draw(uint32_t seed) : source_(seed) {}
  // From 0 to MOST.
  int64_t up_to(int64_t most) {
    return static_cast<int64_t>(source_() % static_cast<uint64_t>(most + 1));
  }
  bool one_in(int64_t n) { return up_to(n - 1) == 0; }

 private:
  std::mt19937 source_;
};

// A sound system that does not exist, with a clock of its own. Time goes on
// only while the worker waits, so a history is the same each time and on
// every computer. It is strict: a call that a real system need not allow ends
// the check, and a sleeping worker is only woken by what the port promises.
class MadeSound final : public SoundSystem {
 public:
  struct Stream {
    enum class State { kClosed, kOpening, kReady, kFailed };
    State state = State::kClosed;
    SoundStream::Why why = SoundStream::Why::kBroken;
    std::string asked;
    uint32_t index = kNoDevice;
    std::string name;
    int64_t opens = 0, wakes = 0, times = 0, latency = 0;
    bool lost = false, runs = false, broke = false;
  };

  // OTHERS act after each millisecond.
  MadeSound(Draw& draw, std::function<void()> others);

  // The two-worker trial uses a common real clock and no random delays.
  // Only the talker can borrow a real output. Input is always made here.
  struct Trial {
    SoundSystem* output = nullptr;
    std::function<void()> wait, wake;
    std::function<float(int64_t)> sample;
    std::function<void(const float (&)[480][2])> hear;
  };
  Trial* trial = nullptr;

  int64_t now() const { return now_; }

  // The devices as they are. The worker is told a little later.
  const VoiceSystem& world() const { return world_; }
  uint32_t add(bool speaker, VoiceDevice device, bool refuses);
  void remove(bool speaker, uint32_t index);
  // The same device with another number of channels.
  void reshape(bool speaker, uint32_t index);
  void standard(bool speaker, const std::string& name);
  bool refuses(uint32_t index) const { return refusing_.at(index); }

  // What goes wrong.
  void cut();
  void lose(bool speaker);
  void deny() {
    microphone_.at.why = SoundStream::Why::kRefused;
    lose(false);
  }
  void stall(int64_t us) { stall_ = us; }
  void hole() { microphone_.hole = true; }
  void burst(int64_t blocks) { microphone_.burst = blocks; }
  void run_dry() { speaker_.dry = true; }
  // The speaker stays open but accepts and plays nothing.
  bool frozen = false;
  // A microphone 200 ppm slow, delivering three samples then 512 at a time.
  bool slow_input = false;

  const Stream& plays() const { return speaker_.at; }
  const Stream& records() const { return microphone_.at; }
  bool listens() const { return microphone_.listens; }
  uint64_t recorded() const { return recorded_; }
  uint64_t written() const { return speaker_.written; }
  uint64_t turns() const { return turns_; }
  // The whole way of a sound that is written now.
  int64_t speaker_delay() const;
  // The first sample that was recorded after the last flush.
  int64_t oldest() const { return microphone_.oldest; }
  static int64_t recorded_us(int64_t sample) { return sample * 1000 / 48; }
  // A sample says when it was recorded, exactly.
  static constexpr int64_t kTurn = 1 << 23;
  static float sound_of(int64_t sample) {
    return static_cast<float>(sample % kTurn) / (1 << 24);
  }

  bool connect() override;
  void disconnect() override;
  Link link() const override { return link_; }
  Speaker& speaker() override {
    if (trial && trial->output) return trial->output->speaker();
    return speaker_;
  }
  Microphone& microphone() override { return microphone_; }
  List list() const override {
    return known_ && !reading_ ? List::kCurrent : List::kReading;
  }
  const VoiceSystem& devices() const override { return list_; }
  bool changed() override { return std::exchange(changed_, false); }
  void look_again() override { read(); }
  bool wait(bool sleeps) override;
  Clock clock() const override { return read_clock; }
  Clock read_clock = []() -> int64_t { return -1; };
#ifdef __linux__
  bool deadline(int64_t us) override {
    due = us;
    return true;
  }
  int64_t due = 0;
  bool idle = false;
#endif
  void wake() override {
    if (trial) return trial->wake();
    woken_ = true;
  }

 private:
  template <class Kind>
  class Made : public Kind {
   public:
    explicit Made(MadeSound& all) : all_(all) {}
    bool open(const char* name) override;
    void close() override { at = {}; }
    bool ready() const override { return at.state == Stream::State::kReady; }
    bool failed() const override {
      return at.lost || at.state == Stream::State::kFailed;
    }
    SoundStream::Why why() const override { return at.why; }
    bool asleep() const override {
      used("asleep");
      return all_.now_ < at.wakes;
    }
    uint32_t index() const override { return at.index; }
    std::string name() const override { return at.name; }
    void runs() override {
      used("runs");
      at.runs = true;
    }
    bool broke_off() override { return std::exchange(at.broke, false); }
    bool measure() override;
    bool measured() const override { return all_.now_ >= at.times; }

    Stream at;

   protected:
    void used(const char* call) const {
      if (!ready()) wrong(std::string("the stream is not open: ") + call);
    }
    MadeSound& all_;
  };

  class MadeSpeaker final : public Made<Speaker> {
   public:
    using Made::Made;
    void close() override;
    std::optional<int64_t> delay_us() const override;
    std::optional<size_t> room() override;
    bool write(const float (&block)[480][2]) override;

    int64_t held = 0;
    bool plays = false, dry = false;
    uint64_t written = 0;
  };

  class MadeMicrophone final : public Made<Microphone> {
   public:
    using Made::Made;
    bool refused() const override { return at.why == Why::kRefused; }
    void close() override;
    std::optional<int64_t> delay_us() const override;
    bool listen() override;
    bool flush() override;
    std::optional<size_t> waiting() override;
    std::optional<Piece> piece() override;
    bool next() override;

    struct Part {
      int64_t first;
      size_t samples;
      bool hole;
    };
    std::deque<Part> parts;
    std::vector<float> sound;
    bool listens = false, lent = false, hole = false;
    int64_t recorded = 0, oldest = 0, burst = 1;
  };

  uint64_t recorded_ = 0;
  int64_t sample() const { return now_ * 48 / 1000; }
  int64_t input_sample() const {
    return slow_input ? now_ * 48 * 4999 / 5000000 : sample();
  }
  void read();
  void step(int64_t us);
  void opens(Stream& at, const VoiceDevices& all, const std::string& standard);
  void play(int64_t us);
  void record();

  // The speaker holds 60 ms and begins when 50 are there. The microphone keeps
  // 120 ms that nobody takes.
  static constexpr int64_t kHeld = 6 * 480, kBegins = 5 * 480, kKept = 12 * 480;

  Draw& draw_;
  std::function<void()> others_;
  // Not 0, so that nothing seems to have happened "at the beginning".
  int64_t now_ = 1000000, stall_ = 0;
  uint32_t last_ = 0;
  VoiceSystem world_, list_;
  std::map<uint32_t, bool> refusing_;
  Link link_ = Link::kNone;
  int64_t links_ = 0, lists_ = 0;
  bool known_ = false, reading_ = false, dirty_ = false, changed_ = false;
  bool woken_ = false;
  uint64_t turns_ = 0;
  MadeSpeaker speaker_{*this};
  MadeMicrophone microphone_{*this};
};
