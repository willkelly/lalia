#include "media_sink.h"

#include <utility>

namespace {
std::function<void()> post_route(GstBus* bus) {
  auto messages =
      std::shared_ptr<GstBus>(GST_BUS(gst_object_ref(bus)), gst_object_unref);
  return [messages] {
    gst_bus_post(messages.get(),
                 gst_message_new_application(
                     nullptr, gst_structure_new_empty("lalia-route")));
  };
}
}  // namespace

PlayerTrack::PlayerTrack(std::shared_ptr<MediaBus> bus, GstBus* messages)
    : MediaTrack(std::move(bus), post_route(messages)) {}

int PlayerTrack::write(GstAudioRingBuffer* ring, const void* data,
                       unsigned bytes) {
  // GstAudioSink calls resume only after a pause, not on first start or
  // after a stop. A pause/stop changes the state before calling discard.
  const auto running = [ring] {
    return g_atomic_int_get(&ring->state) ==
           GST_AUDIO_RING_BUFFER_STATE_STARTED;
  };
  return MediaTrack::write(running, data, bytes);
}

namespace {
struct MixedSink {
  GstAudioSink parent;
  PlayerTrack* track;
};
using MixedSinkClass = GstAudioSinkClass;
G_DEFINE_TYPE(MixedSink, mixed_sink, GST_TYPE_AUDIO_SINK)

PlayerTrack* track(GstAudioSink* sink) {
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

GstElement* PlayerTrack::sink() {
  auto* sink = static_cast<MixedSink*>(
      g_object_new(mixed_sink_get_type(), "name", "output", nullptr));
  sink->track = this;
  return GST_ELEMENT(sink);
}
