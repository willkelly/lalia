#pragma once

#include "../../../backend/voice/recording.h"
#include "app_sound_tree.h"

namespace app_sound {

// One thread owns the recorder. The channel owns the line and the event,
// which must exist already when wakes() calls back during registration.
class Recording {
 public:
  Recording(const LaliaLine& line, uint64_t number, void (*wake)(void*),
            void* event)
      : line_(line), sound_(lalia_recording_create(&line_, number)) {
    line_.wakes(line_.end, wake, event);
  }
  Recording(const Recording&) = delete;
  Recording& operator=(const Recording&) = delete;
  ~Recording() {
    line_.wakes(line_.end, nullptr, nullptr);
    lalia_recording_destroy(sound_);
    line_.stop(line_.end);
  }

  bool open() const {
    uint8_t byte;
    return sound_ && line_.read(line_.end, &byte, 1) == -1;
  }

  bool pump() { return open() && lalia_recording_pump(sound_); }

  const std::vector<App>& apps() const { return apps_; }

  bool hear(Identity root, const float (*pairs)[2], size_t count,
            uint64_t now) {
    return active(apps_, root) && open() &&
           lalia_recording_hear(sound_, root.pid, pairs, count, now);
  }

  // Null means the person explicitly chose All apps. Check the original
  // trees before updating them, so a Lalia started by the chosen program
  // ends sound even if the new list would simply leave that tap out.
  bool update(const Tree& tree, std::optional<Identity> choice, uint64_t now) {
    if (refresh(tree, choice, now)) return true;
    line_.stop(line_.end);
    return false;
  }

 private:
  bool refresh(const Tree& tree, std::optional<Identity> choice, uint64_t now) {
    if (!open()) return false;
    if (choice && !tree.allowed(*choice)) return false;
    for (const auto& old : apps_) {
      const auto* root = tree.find(old.root.pid);
      if (root && !tree.allowed(old.root)) return false;
    }
    const auto next = choice
                          ? std::vector<App>{{*choice, tree.playing(*choice)}}
                          : tree.apps(/*disjoint=*/true);
    for (const auto& old : apps_) {
      if (old.plays && !active(next, old.root) &&
          !lalia_recording_rest(sound_, old.root.pid, now))
        return false;
    }
    bool plays = false;
    for (const auto& app : next) plays |= app.plays;
    if (plays != plays_ && !lalia_recording_plays(sound_, plays)) return false;
    plays_ = plays;
    apps_ = next;
    return true;
  }

  static bool active(const std::vector<App>& apps, Identity id) {
    for (const auto& app : apps)
      if (app.root == id) return app.plays;
    return false;
  }

  const LaliaLine line_;
  LaliaRecording* sound_;
  std::vector<App> apps_;
  bool plays_ = false;
};

}  // namespace app_sound
