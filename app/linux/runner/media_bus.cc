#include "media_bus.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <utility>

MediaBus::MediaBus(std::function<void()> wake) : wake_(std::move(wake)) {}

void MediaBus::route(Route route) {
  std::vector<std::function<void()>> targets;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    if (route == route_) return;
    route_ = route;
    for (auto* track : tracks_) {
      // Keep the clock at the *played* position until the player pauses it.
      // If a new route overtakes that message, keep playing the queue.
      if (route == Route::Mixed) track->space_.notify_one();
      if (track->post_) targets.push_back(track->post_);
    }
  }
  for (const auto& post : targets) post();
}

bool MediaBus::ready() {
  std::lock_guard<std::mutex> lock(mutex_);
  return route_ == Route::Handoff &&
         std::none_of(tracks_.begin(), tracks_.end(),
                      [](MediaTrack* t) { return t->standalone_; });
}

void MediaBus::mix(float media[480][2], unsigned later) {
  std::lock_guard<std::mutex> lock(mutex_);
  for (auto* track : tracks_) {
    if (!track->queued_) {
      track->delay_ = track->delay_ > 480 ? track->delay_ - 480 : 0;
      continue;
    }
    const auto& samples = track->samples_[track->head_];
    for (unsigned i = 0; i < 480; ++i) {
      for (unsigned ch = 0; ch < 2; ++ch) {
        const auto sample = samples[i][ch];
        if (std::isfinite(sample)) media[i][ch] += sample;
      }
    }
    track->delay_ = later + 480;
    track->head_ = (track->head_ + 1) % MediaTrack::blocks;
    --track->queued_;
    track->space_.notify_one();
  }
}

MediaTrack::MediaTrack(std::shared_ptr<MediaBus> bus,
                       std::function<void()> post)
    : bus_(std::move(bus)), post_(std::move(post)) {
  std::lock_guard<std::mutex> lock(bus_->mutex_);
  bus_->tracks_.push_back(this);
}

MediaTrack::~MediaTrack() {
  stopped();
  {
    std::lock_guard<std::mutex> lock(bus_->mutex_);
    auto& tracks = bus_->tracks_;
    tracks.erase(std::find(tracks.begin(), tracks.end(), this));
  }
}

bool MediaTrack::mixed() {
  std::lock_guard<std::mutex> lock(bus_->mutex_);
  return bus_->route_ != MediaBus::Route::Standalone;
}

MediaTrack::Start MediaTrack::start(bool mixed) {
  std::lock_guard<std::mutex> lock(bus_->mutex_);
  if (bus_->route_ == MediaBus::Route::Handoff) return Start::Wait;
  if (mixed != (bus_->route_ == MediaBus::Route::Mixed)) return Start::Reroute;
  standalone_ = !mixed;
  return Start::Permitted;
}

void MediaTrack::stopped() {
  std::lock_guard<std::mutex> lock(bus_->mutex_);
  if (!standalone_) return;
  standalone_ = false;
  if (bus_->route_ == MediaBus::Route::Handoff && bus_->wake_) bus_->wake_();
}

int MediaTrack::write(const std::function<bool()>& running, const void* data,
                      unsigned bytes) {
  if (bytes != sizeof(samples_[0])) return -1;
  std::unique_lock<std::mutex> lock(bus_->mutex_);
  space_.wait(lock, [&] {
    return !running() ||
           (bus_->route_ == MediaBus::Route::Mixed && queued_ < blocks);
  });
  // The reset consumed the whole segment. Returning zero lets the ring
  // retry these stale samples if it resumes before rechecking its state.
  if (!running()) return bytes;
  std::memcpy(samples_[(head_ + queued_) % blocks], data, bytes);
  ++queued_;
  return bytes;
}

unsigned MediaTrack::delay() {
  std::lock_guard<std::mutex> lock(bus_->mutex_);
  return queued_ * 480 + delay_;
}

void MediaTrack::discard() {
  std::lock_guard<std::mutex> lock(bus_->mutex_);
  queued_ = delay_ = 0;
  space_.notify_one();
}
