#pragma once

#include <functional>
#include <memory>
#include <string>

// One short sound at a time, on a thread of its own, so that a sound server
// that does not answer holds up nothing else. All calls and `told` are on the
// main thread. doc/design/notifications.md, section 4, has the states.
class Chime {
 public:
  // `library` is libpulse-simple, or a path to one. `told` gets the reason
  // why no sound came out, once until it changes, and "" when one has played
  // again.
  Chime(std::string library, std::string file,
        std::function<void(const std::string&)> told);
  ~Chime();
  Chime(const Chime&) = delete;
  Chime& operator=(const Chime&) = delete;

  void play();
  bool playing() const;
  // Why the last sound did not come out, else empty.
  const std::string& silence() const;

 private:
  struct State;
  const std::string library_;
  const std::string file_;
  const std::shared_ptr<State> state_;
};
