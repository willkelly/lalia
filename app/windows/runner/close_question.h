#ifndef RUNNER_CLOSE_QUESTION_H_
#define RUNNER_CLOSE_QUESTION_H_

#include <cstdint>
#include <string_view>

// What Flutter asks an app before it closes, on the channel flutter/platform.
// app/test/close_window_test.dart asks Lalia the same words.
inline constexpr std::string_view kCloseQuestion =
    R"({"method":"System.requestAppExit","args":[{"type":"cancelable"}]})";
inline constexpr std::string_view kCloseAnswer = R"([{"response":"exit"}])";

// Whether the window may close without asking.
class CloseRule {
 public:
  bool may_close() const { return may_close_; }

  // Lalia has drawn its first picture, so somebody is there to answer.
  void Started() { may_close_ = false; }

  // Only a clear yes closes the window. A "cancel", an error or no answer may
  // mean that something is not saved, so the window stays, as on Linux and
  // macOS.
  void Answered(const uint8_t* reply, size_t size) {
    may_close_ = std::string_view(reinterpret_cast<const char*>(reply), size) ==
                 kCloseAnswer;
  }

 private:
  // The window is not visible before the first picture, so nobody has typed yet.
  // Another program must be able to close it then, also after a failed start.
  bool may_close_ = true;
};

#endif  // RUNNER_CLOSE_QUESTION_H_
