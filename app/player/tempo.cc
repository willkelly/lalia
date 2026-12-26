#include "tempo.h"

#include <gst/audio/audio.h>
#include <rubberband/RubberBandStretcher.h>

#include <algorithm>
#include <cmath>
#include <exception>
#include <memory>
#include <vector>

namespace {
using RubberBand::RubberBandStretcher;

// Smaller holes and overlaps are rounding of the container.
constexpr GstClockTime hole = 40 * GST_MSECOND;
// So far behind, the sound has holes that a pause of the computer does not
// explain. In microseconds.
constexpr gint64 too_late = G_USEC_PER_SEC;
// The speeds that it was tried with, and that the player offers.
constexpr double slowest = 0.25, fastest = 4;

// The one place that chooses how the sound is stretched. Left and right are
// kept together, else a stereo film loses its middle.
constexpr RubberBandStretcher::Options engine =
    RubberBandStretcher::OptionProcessRealTime |
    RubberBandStretcher::OptionEngineFiner |
    RubberBandStretcher::OptionThreadingNever |
    RubberBandStretcher::OptionChannelsTogether;

// Interleaved samples.
using Sound = std::vector<float>;

class Stretch {
 public:
  Stretch(const GstAudioInfo& info, double speed)
      : channels_(GST_AUDIO_INFO_CHANNELS(&info)),
        planes_(channels_, std::vector<float>(block)),
        band_(GST_AUDIO_INFO_RATE(&info), channels_, engine, 1 / speed) {
    band_.setMaxProcessSize(block);
    // The delay is what comes out before the first real sample, if exactly
    // this much silence went in before it.
    const size_t pad = band_.getPreferredStartPad();
    early_ = band_.getStartDelay();
    put(Sound(pad * channels_).data(), pad, false);
  }

  void put(const float* samples, size_t frames, bool last) {
    do {
      const size_t n = std::min(frames, block);
      for (size_t i = 0; i < n; ++i)
        for (size_t ch = 0; ch < channels_; ++ch)
          planes_[ch][i] = samples[i * channels_ + ch];
      samples += n * channels_;
      frames -= n;
      auto planes = pointers();
      band_.process(planes.data(), n, last && !frames);
      take();
    } while (frames);
  }

  Sound out;

 private:
  static constexpr size_t block = 1024;

  std::vector<float*> pointers() {
    std::vector<float*> planes;
    for (auto& plane : planes_) planes.push_back(plane.data());
    return planes;
  }

  void take() {
    int ready;
    while ((ready = band_.available()) > 0) {
      auto planes = pointers();
      const size_t n = band_.retrieve(planes.data(),
                                      std::min<size_t>(ready, block));
      const size_t skip = std::min(early_, n);
      early_ -= skip;
      for (size_t i = skip; i < n; ++i)
        for (size_t ch = 0; ch < channels_; ++ch) out.push_back(planes_[ch][i]);
    }
  }

  const size_t channels_;
  std::vector<std::vector<float>> planes_;
  RubberBandStretcher band_;
  size_t early_;
};

// The sound from one place of the film on, at one speed.
struct Piece {
  GstClockTime film = 0;
  GstClockTime running = 0;
  // Given out since then.
  int64_t frames = 0;
};
}  // namespace

struct LaliaTempo {
  GstElement parent;
  GstPad* sink;
  GstPad* src;
  // It belongs to the streaming thread.
  struct Track {
    GstAudioInfo info;
    GstSegment segment;
    guint32 seqnum = 0;
    bool open = false;
    // From the first buffer after a segment on.
    bool begun = false;
    Piece piece;
    // Where the next sample belongs, by counting from the last hole.
    GstClockTime counted_from = 0;
    int64_t counted = 0;
    std::unique_ptr<Stretch> stretch;
    // How long the work took beyond what it made, since it last kept up.
    gint64 behind = 0;
    bool told = false;
  }* track;
};

struct LaliaTempoClass {
  GstElementClass parent;
};

G_DEFINE_TYPE(LaliaTempo, lalia_tempo, GST_TYPE_ELEMENT)

namespace {
constexpr char caps[] = "audio/x-raw,format=" GST_AUDIO_NE(
    F32) ",layout=interleaved,rate=[1,MAX],channels=[1,MAX]";

LaliaTempo* self(gpointer object) {
  return reinterpret_cast<LaliaTempo*>(object);
}

size_t channels(const LaliaTempo::Track& t) {
  return GST_AUDIO_INFO_CHANNELS(&t.info);
}

GstClockTime time_of(const LaliaTempo::Track& t, int64_t frames) {
  return gst_util_uint64_scale_int_round(frames, GST_SECOND,
                                         GST_AUDIO_INFO_RATE(&t.info));
}

int64_t frames_in(const LaliaTempo::Track& t, GstClockTime time) {
  return gst_util_uint64_scale_int_round(time, GST_AUDIO_INFO_RATE(&t.info),
                                         GST_SECOND);
}

GstClockTime next_film(const LaliaTempo::Track& t) {
  return t.counted_from + time_of(t, t.counted);
}

bool plain(const LaliaTempo::Track& t) {
  return std::abs(t.segment.rate - 1) < 1e-6;
}

// When a place of the film is heard, whatever was heard before it.
GstClockTime running_at(const LaliaTempo::Track& t, GstClockTime film) {
  const auto since = film - std::min(film, t.piece.film);
  return t.piece.running + GstClockTime(since / t.segment.rate);
}

// From `film` on, which is heard at `running`, all sound is stretched.
bool begin_piece(LaliaTempo* tempo, GstClockTime film, GstClockTime running) {
  auto& t = *tempo->track;
  film = std::max<GstClockTime>(film, t.segment.start);
  t.piece = {film, running, 0};
  GstSegment next = t.segment;
  next.rate = 1;
  next.applied_rate = t.segment.applied_rate * t.segment.rate;
  next.start = next.position = film;
  next.time = gst_segment_to_stream_time(&t.segment, GST_FORMAT_TIME, film);
  next.base = running;
  next.offset = 0;
  // Its end is where the samples end.
  next.stop = GST_CLOCK_TIME_NONE;
  auto* event = gst_event_new_segment(&next);
  gst_event_set_seqnum(event, t.seqnum);
  return gst_pad_push_event(tempo->src, event);
}

GstFlowReturn send(LaliaTempo* tempo, const float* samples, size_t frames) {
  if (!frames) return GST_FLOW_OK;
  auto& t = *tempo->track;
  const gsize bytes = frames * channels(t) * sizeof(float);
  auto* buffer = gst_buffer_new_allocate(nullptr, bytes, nullptr);
  gst_buffer_fill(buffer, 0, samples, bytes);
  GST_BUFFER_PTS(buffer) = t.piece.film + time_of(t, t.piece.frames);
  t.piece.frames += frames;
  GST_BUFFER_DURATION(buffer) =
      t.piece.film + time_of(t, t.piece.frames) - GST_BUFFER_PTS(buffer);
  return gst_pad_push(tempo->src, buffer);
}

GstFlowReturn send_ready(LaliaTempo* tempo) {
  auto& t = *tempo->track;
  Sound ready;
  ready.swap(t.stretch->out);
  return send(tempo, ready.data(), ready.size() / channels(t));
}

void clear(LaliaTempo::Track& t) {
  t.stretch.reset();
  t.begun = false;
}

// Memory can run out while a stretcher is made or fed. The player hears an
// error then: no exception may pass through GStreamer's own frames.
GstFlowReturn failed(LaliaTempo* tempo) {
  clear(*tempo->track);
  GST_ELEMENT_ERROR(tempo, LIBRARY, FAILED, (nullptr),
                    ("The sound cannot be stretched"));
  return GST_FLOW_ERROR;
}

// The work since `from` made this much sound.
void keep_account(LaliaTempo* tempo, gint64 from, size_t frames) {
  auto& t = *tempo->track;
  const gint64 made = GST_TIME_AS_USECONDS(time_of(t, frames));
  t.behind = std::max<gint64>(0, t.behind + tempo_now() - from - made);
  if (t.told || t.behind < too_late) return;
  t.told = true;
  gst_element_post_message(
      &tempo->parent,
      gst_message_new_application(GST_OBJECT(tempo),
                                  gst_structure_new_empty("lalia-slow")));
}

// What is still in the stretcher, no longer than the film has it.
GstFlowReturn finish(LaliaTempo* tempo) try {
  auto& t = *tempo->track;
  auto result = GST_FLOW_OK;
  if (t.stretch) {
    t.stretch->put(nullptr, 0, true);
    const auto film = next_film(t) - std::min(t.piece.film, next_film(t));
    const auto length = llround(frames_in(t, film) / t.segment.rate);
    const size_t left = std::max<int64_t>(0, length - t.piece.frames);
    auto& out = t.stretch->out;
    out.resize(std::min(out.size(), left * channels(t)));
    result = send_ready(tempo);
  }
  clear(t);
  return result;
} catch (const std::exception&) {
  return failed(tempo);
}

GstFlowReturn hear(LaliaTempo* tempo, const float* samples, size_t frames) try {
  auto& t = *tempo->track;
  const auto from = tempo_now();
  if (!t.stretch) t.stretch = std::make_unique<Stretch>(t.info, t.segment.rate);
  t.stretch->put(samples, frames, false);
  keep_account(tempo, from, t.stretch->out.size() / channels(t));
  t.counted += frames;
  return send_ready(tempo);
} catch (const std::exception&) {
  return failed(tempo);
}

GstFlowReturn chain(GstPad*, GstObject* parent, GstBuffer* buffer) {
  auto* tempo = self(parent);
  auto& t = *tempo->track;
  if (!t.open || !GST_AUDIO_INFO_IS_VALID(&t.info)) {
    gst_buffer_unref(buffer);
    return GST_FLOW_NOT_NEGOTIATED;
  }
  // At normal speed the sound stays as it is.
  if (plain(t)) return gst_pad_push(tempo->src, buffer);
  buffer = gst_audio_buffer_clip(buffer, &t.segment,
                                 GST_AUDIO_INFO_RATE(&t.info),
                                 GST_AUDIO_INFO_BPF(&t.info));
  if (!buffer) return GST_FLOW_OK;
  GstClockTime at = GST_BUFFER_PTS(buffer);
  if (!GST_CLOCK_TIME_IS_VALID(at))
    at = t.begun ? next_film(t) : t.segment.start;
  const auto expected = next_film(t);
  if (!t.begun ||
      std::max(at, expected) - std::min(at, expected) >= hole) {
    const auto running = running_at(t, at);
    const auto result = finish(tempo);
    if (result != GST_FLOW_OK || !begin_piece(tempo, at, running)) {
      gst_buffer_unref(buffer);
      return result == GST_FLOW_OK ? GST_FLOW_ERROR : result;
    }
    t.counted_from = at;
    t.counted = 0;
    t.begun = true;
  }
  GstMapInfo map;
  if (!gst_buffer_map(buffer, &map, GST_MAP_READ)) {
    gst_buffer_unref(buffer);
    return GST_FLOW_ERROR;
  }
  const auto result =
      hear(tempo, reinterpret_cast<const float*>(map.data),
           map.size / GST_AUDIO_INFO_BPF(&t.info));
  gst_buffer_unmap(buffer, &map);
  gst_buffer_unref(buffer);
  return result;
}

gboolean event(GstPad* pad, GstObject* parent, GstEvent* event) {
  auto* tempo = self(parent);
  auto& t = *tempo->track;
  switch (GST_EVENT_TYPE(event)) {
    case GST_EVENT_CAPS: {
      finish(tempo);
      GstCaps* caps;
      gst_event_parse_caps(event, &caps);
      if (!gst_audio_info_from_caps(&t.info, caps)) {
        gst_event_unref(event);
        return FALSE;
      }
      break;
    }
    case GST_EVENT_SEGMENT: {
      finish(tempo);
      gst_event_copy_segment(event, &t.segment);
      t.seqnum = gst_event_get_seqnum(event);
      if (t.segment.format != GST_FORMAT_TIME ||
          t.segment.rate < slowest || t.segment.rate > fastest) {
        // GStreamer keeps the segment, but no sound gets through.
        t.open = false;
        gst_event_unref(event);
        return FALSE;
      }
      t.open = true;
      const auto running = gst_segment_to_running_time(
          &t.segment, GST_FORMAT_TIME, t.segment.start);
      if (!plain(t)) {
        gst_event_unref(event);
        return begin_piece(tempo, t.segment.start, running);
      }
      break;
    }
    case GST_EVENT_FLUSH_STOP:
      clear(t);
      t.open = false;
      t.behind = 0;
      t.told = false;
      break;
    case GST_EVENT_EOS:
      finish(tempo);
      break;
    case GST_EVENT_GAP:
      if (t.open && !plain(t)) {
        GstClockTime at, length;
        gst_event_parse_gap(event, &at, &length);
        at = std::max(at, t.piece.film);
        const auto running = running_at(t, at);
        finish(tempo);
        gst_event_unref(event);
        if (!begin_piece(tempo, at, running)) return FALSE;
        if (GST_CLOCK_TIME_IS_VALID(length)) length /= t.segment.rate;
        return gst_pad_push_event(tempo->src, gst_event_new_gap(at, length));
      }
      break;
    default:
      break;
  }
  return gst_pad_event_default(pad, parent, event);
}
}  // namespace

static void lalia_tempo_init(LaliaTempo* tempo) {
  tempo->track = new LaliaTempo::Track;
  gst_audio_info_init(&tempo->track->info);
  auto* type = GST_ELEMENT_GET_CLASS(tempo);
  tempo->sink = gst_pad_new_from_template(
      gst_element_class_get_pad_template(type, "sink"), "sink");
  tempo->src = gst_pad_new_from_template(
      gst_element_class_get_pad_template(type, "src"), "src");
  gst_pad_set_chain_function(tempo->sink, chain);
  gst_pad_set_event_function(tempo->sink, event);
  for (auto* pad : {tempo->sink, tempo->src}) {
    GST_PAD_SET_PROXY_CAPS(pad);
    gst_element_add_pad(&tempo->parent, pad);
  }
}

static void lalia_tempo_class_init(LaliaTempoClass* type) {
  auto* object = G_OBJECT_CLASS(type);
  auto* element = GST_ELEMENT_CLASS(type);
  object->finalize = [](GObject* object) {
    delete self(object)->track;
    G_OBJECT_CLASS(lalia_tempo_parent_class)->finalize(object);
  };
  element->change_state = [](GstElement* element, GstStateChange change) {
    const auto result = GST_ELEMENT_CLASS(lalia_tempo_parent_class)
                            ->change_state(element, change);
    // The pads are stopped now.
    if (change == GST_STATE_CHANGE_PAUSED_TO_READY) {
      clear(*self(element)->track);
      self(element)->track->open = false;
    }
    return result;
  };
  gst_element_class_set_static_metadata(
      element, "Speed without a change of pitch", "Filter/Effect/Audio",
      "Gives a track the speed of its segment", "Lalia");
  g_autoptr(GstCaps) known = gst_caps_from_string(caps);
  gst_element_class_add_pad_template(
      element,
      gst_pad_template_new("sink", GST_PAD_SINK, GST_PAD_ALWAYS, known));
  gst_element_class_add_pad_template(
      element, gst_pad_template_new("src", GST_PAD_SRC, GST_PAD_ALWAYS, known));
}

gint64 (*tempo_now)() = g_get_monotonic_time;

bool tempo_register() {
  static const bool known = gst_element_register(
      nullptr, "laliatempo", GST_RANK_NONE, lalia_tempo_get_type());
  return known;
}
