#ifndef RUNNER_TALK_PORTAL_H_
#define RUNNER_TALK_PORTAL_H_

#include <cstdint>
#include <functional>
#include <memory>
#include <string>

// One desktop shortcut for the view. All calls and callbacks on the GTK
// thread. Neither a grant nor a loss is a key press.
class TalkPortal {
 public:
  using Answer = std::function<void(const char* error, const char* trigger)>;
  using Preferred = std::function<std::string(int)>;
  using Event = std::function<void(int64_t generation, const char* kind,
                                   int64_t micros, const char* reason,
                                   const char* trigger)>;

  static bool matches(const std::string& actual, const std::string& preferred);
  static int key_for(const std::string& actual, const Preferred& resolve);

  explicit TalkPortal(Event event);
  ~TalkPortal();
  TalkPortal(const TalkPortal&) = delete;
  TalkPortal& operator=(const TalkPortal&) = delete;

  // Empty preferred means this key cannot safely be requested. An empty
  // restore means explicit setup; otherwise require the saved description.
  // Only an explicit change opens the desktop's configuration window.
  void bind(int64_t generation, int key, Preferred preferred, std::string restore,
            Answer answer, bool configure = false);
  void keymap_changed();
  void unbind(int64_t generation);
  void lose(const char* reason);

 private:
  struct Session;
  struct Handoff;
  Event event_;
  int64_t last_ = 0;
  std::shared_ptr<Handoff> handoff_;
  std::shared_ptr<Session> session_;
};

#endif  // RUNNER_TALK_PORTAL_H_
