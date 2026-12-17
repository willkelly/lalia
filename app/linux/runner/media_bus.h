#pragma once

#include <gst/audio/gstaudiosink.h>

#include <condition_variable>
#include <memory>
#include <mutex>
#include <vector>

class MediaTrack;

// One per view. Only the processing worker changes the desired route
// and consumes samples. Player starts and stops are serialized by GTK.
class MediaBus {
 public:
  MediaBus();
  ~MediaBus();
  int wake_fd() const { return wake_; }
  enum class Route { Standalone, Handoff, Mixed };
  void route(Route route);
  bool ready();
  void mix(float media[480][2], unsigned playback_frames);

 private:
  friend class MediaTrack;
  int wake_;
  std::mutex mutex_;
  std::vector<MediaTrack*> tracks_;
  Route route_ = Route::Standalone;
};

// Lives as long as the pipeline, including any asynchronous teardown.
class MediaTrack {
 public:
  MediaTrack(std::shared_ptr<MediaBus> bus, GstBus* messages);
  ~MediaTrack();
  bool mixed();
  enum class Start { Permitted, Wait, Reroute };
  Start start(bool mixed);
  void stopped();
  GstElement* sink();

  // GstAudioSink's device thread writes here. Only this thread may wait.
  int write(GstAudioRingBuffer* ring, const void* data, unsigned bytes);
  unsigned delay();
  void discard();

 private:
  friend class MediaBus;
  std::shared_ptr<MediaBus> bus_;
  GstBus* messages_;
  std::condition_variable space_;
  bool standalone_ = false;
  // The server may ask for its entire 40 ms target in one wake.
  static constexpr unsigned blocks = 4;
  float samples_[blocks][480][2]{};
  unsigned head_ = 0;
  unsigned queued_ = 0;
  unsigned delay_ = 0;
};
