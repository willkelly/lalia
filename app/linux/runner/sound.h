#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>

#include "voice_devices.h"

// The sound system of this computer, as the voice worker needs it. It knows no
// rule: what is opened, and what a break means, is the worker's business.
// Only the worker's thread is here. Nothing calls back: the worker waits, and
// then asks what is so. Sound is float32 at 48 kHz, in blocks of 10 ms.

// One opening of a device after the other. What comes late for an earlier one
// never gets out of here.
class SoundStream {
 public:
  enum class Why { kBroken, kMissing, kRefused };

  // A device by its name, or null for the system's default. False if it
  // cannot even be asked for.
  virtual bool open(const char* name) = 0;
  virtual void close() = 0;
  virtual bool ready() const = 0;
  // It ended, fell asleep while it ran, or is not on the device any more that
  // it was opened on.
  virtual bool failed() const = 0;
  // Why it could not be opened. Only asked right after that.
  virtual Why why() const = 0;
  virtual bool asleep() const = 0;
  // Where it is, once it is ready.
  virtual uint32_t index() const = 0;
  virtual std::string name() const = 0;
  // Its sound has begun. Only from then on can it fall asleep or run dry.
  virtual void runs() = 0;
  // Whether sound was lost since the last question: the speaker ran dry, or
  // nobody took the microphone's.
  virtual bool broke_off() = 0;
  // Asks for new times. Until they have come, no delay is known.
  virtual bool measure() = 0;
  virtual bool measured() const = 0;
  // How long a sound that is written now waits before it is heard, or how old
  // the microphone's newest sound is when it can be read.
  virtual std::optional<int64_t> delay_us() const = 0;

 protected:
  ~SoundStream() = default;
};

class Speaker : public SoundStream {
 public:
  // How many samples it takes now. None if it is broken.
  virtual std::optional<size_t> room() = 0;
  virtual bool write(const float (&block)[480][2]) = 0;

 protected:
  ~Speaker() = default;
};

// It opens closed: it records nothing until listen.
class Microphone : public SoundStream {
 public:
  // Explicit withdrawal belongs to this opening until close. A shared
  // connection's most recent error is not evidence of withdrawal.
  virtual bool refused() const { return false; }
  // Without sound it is a hole in the recording.
  struct Piece {
    const float* sound;
    size_t samples;
  };
  // From now on, and nothing from before.
  virtual bool listen() = 0;
  // Throws away what has not been read, and what is on its way. Nothing from
  // before is given later.
  virtual bool flush() = 0;
  // Samples to read. None if it is broken.
  virtual std::optional<size_t> waiting() = 0;
  // The next of them, and the same one until next or close. None if it is
  // broken.
  virtual std::optional<Piece> piece() = 0;
  virtual bool next() = 0;

 protected:
  ~Microphone() = default;
};

class SoundSystem {
 public:
  enum class Link { kNone, kComing, kReady, kGone };
  enum class List { kReading, kCurrent, kFailed };

  virtual ~SoundSystem() = default;
  virtual bool connect() = 0;
  virtual void disconnect() = 0;
  virtual Link link() const = 0;
  virtual Speaker& speaker() = 0;
  virtual Microphone& microphone() = 0;

  // The devices, read anew by itself at each change.
  virtual List list() const = 0;
  virtual const VoiceSystem& devices() const = 0;
  // Whether they are others than at the last question.
  virtual bool changed() = 0;
  virtual void look_again() = 0;

  // Until something may be different, or not at all. False if it cannot.
  virtual bool wait(bool sleeps) = 0;
  // Same origin as the node's LinkClock::micros.
  using Clock = int64_t (*)();
  virtual Clock clock() const = 0;
#ifdef __linux__
  // Wake even an idle wait at this CLOCK_MONOTONIC time. Zero disarms.
  virtual bool deadline(int64_t us) = 0;
#endif
  // The only call for any thread: a wait ends now, or else the next one does
  // at once.
  virtual void wake() = 0;
};
