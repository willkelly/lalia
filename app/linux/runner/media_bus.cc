#include "media_bus.h"

#include <sys/eventfd.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <cmath>
#include <cstring>

#include "engine.h"

MediaBus::MediaBus() : wake_(eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)) {}

MediaBus::~MediaBus() {
  if (wake_ >= 0) close(wake_);
}

void MediaBus::route(Route route) {
  std::vector<GstBus*> targets;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    if (route == route_) return;
    route_ = route;
    if (route == Route::Standalone) {
      eventfd_t value;
      while (eventfd_read(wake_, &value) < 0 && errno == EINTR) {
      }
    }
    for (auto* track : tracks_) {
      // Keep the clock at the *played* position until GTK pauses it.
      // If a new route overtakes that message, keep playing the queue.
      if (route == Route::Mixed) track->space_.notify_one();
      targets.push_back(GST_BUS(gst_object_ref(track->messages_)));
    }
  }
  for (auto* target : targets) {
    gst_bus_post(target, gst_message_new_application(
                             nullptr, gst_structure_new_empty("lalia-route")));
    gst_object_unref(target);
  }
}

bool MediaBus::ready() {
  eventfd_t value;
  while (eventfd_read(wake_, &value) < 0 && errno == EINTR) {
  }
  std::lock_guard<std::mutex> lock(mutex_);
  return route_ == Route::Handoff &&
         std::none_of(tracks_.begin(), tracks_.end(),
                      [](MediaTrack* t) { return t->standalone_; });
}

void MediaBus::mix(float media[480][2], unsigned playback_frames) {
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
    track->delay_ = playback_frames + 480 + lalia_voice_latency();
    track->head_ = (track->head_ + 1) % MediaTrack::blocks;
    --track->queued_;
    track->space_.notify_one();
  }
}

MediaTrack::MediaTrack(std::shared_ptr<MediaBus> bus, GstBus* messages)
    : bus_(std::move(bus)), messages_(GST_BUS(gst_object_ref(messages))) {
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
  gst_object_unref(messages_);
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
  if (bus_->route_ == MediaBus::Route::Handoff) {
    while (eventfd_write(bus_->wake_, 1) < 0 && errno == EINTR) {
    }
  }
}

int MediaTrack::write(GstAudioRingBuffer* ring, const void* data,
                      unsigned bytes) {
  if (bytes != sizeof(samples_[0])) return -1;
  std::unique_lock<std::mutex> lock(bus_->mutex_);
  // GstAudioSink calls resume only after a pause, not on first start or
  // after a stop. A pause/stop changes the state before calling discard.
  const auto running = [ring] {
    return g_atomic_int_get(&ring->state) ==
           GST_AUDIO_RING_BUFFER_STATE_STARTED;
  };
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

namespace {
struct MixedSink {
  GstAudioSink parent;
  MediaTrack* track;
};
using MixedSinkClass = GstAudioSinkClass;
G_DEFINE_TYPE(MixedSink, mixed_sink, GST_TYPE_AUDIO_SINK)

MediaTrack* track(GstAudioSink* sink) {
  return G_TYPE_CHECK_INSTANCE_CAST(sink, mixed_sink_get_type(), MixedSink)
      ->track;
}

void mixed_sink_class_init(MixedSinkClass* klass) {
  (void)mixed_sink_parent_class;
  auto* element = GST_ELEMENT_CLASS(klass);
  gst_element_class_set_static_metadata(
      element, "Lalia mixed output", "Sink/Audio", "In-call playback", "Lalia");
  static GstStaticPadTemplate input = GST_STATIC_PAD_TEMPLATE(
      "sink", GST_PAD_SINK, GST_PAD_ALWAYS,
      GST_STATIC_CAPS("audio/x-raw,format=" GST_AUDIO_NE(
          F32) ",layout=interleaved,channels=2,rate=48000"));
  gst_element_class_add_static_pad_template(element, &input);
  klass->open = klass->close = [](GstAudioSink*) -> gboolean { return TRUE; };
  klass->prepare = [](GstAudioSink*, GstAudioRingBufferSpec* spec) -> gboolean {
    spec->segsize = 480 * 2 * sizeof(float);
    spec->segtotal = 8;
    return TRUE;
  };
  klass->unprepare = [](GstAudioSink* sink) -> gboolean {
    track(sink)->discard();
    return TRUE;
  };
  klass->write = [](GstAudioSink* sink, gpointer data, guint bytes) {
    return track(sink)->write(GST_AUDIO_BASE_SINK(sink)->ringbuffer, data,
                              bytes);
  };
  klass->delay = [](GstAudioSink* sink) { return track(sink)->delay(); };
  klass->pause =
      klass->stop = [](GstAudioSink* sink) { track(sink)->discard(); };
}

void mixed_sink_init(MixedSink* sink) {
  gst_audio_base_sink_set_provide_clock(GST_AUDIO_BASE_SINK(sink), TRUE);
}
}  // namespace

GstElement* MediaTrack::sink() {
  auto* sink = static_cast<MixedSink*>(
      g_object_new(mixed_sink_get_type(), "name", "output", nullptr));
  sink->track = this;
  return GST_ELEMENT(sink);
}
