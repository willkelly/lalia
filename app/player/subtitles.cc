#include "subtitles.h"

#include <charconv>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <set>
#include <utility>

#include "sound_tracks.h"
#include "subtitle_packets.h"

namespace subtitles {
namespace {
struct Track {
  uint64_t number = 0, uid = 0;
  Format format = Format::unknown;
  std::string header;
  bool matched = false, forced = false, hearing = false, commentary = false;
  bool large = false;
};

void identify(Track& track, const char* stream) {
  const auto* suffix = stream ? strrchr(stream, '/') : nullptr;
  if (!suffix) return;
  const auto* end = suffix + strlen(suffix);
  uint64_t number, uid;
  auto first = std::from_chars(suffix + 1, end, number);
  if (first.ec != std::errc{} || first.ptr == end || *first.ptr != ':') return;
  auto last = std::from_chars(first.ptr + 1, end, uid);
  if (last.ec != std::errc{} || last.ptr != end || !number) return;
  track.number = number;
  track.uid = uid;
}

void marks(void* data, uint64_t number, uint64_t uid, bool forced,
           bool hearing, bool commentary, bool webvtt) {
  auto& tracks = *static_cast<std::vector<Track>*>(data);
  Track* match = nullptr;
  for (auto& track : tracks) {
    if (track.number != number || track.uid != uid) continue;
    if (match) return;
    match = &track;
  }
  if (!match) return;
  match->matched = true;
  match->forced = forced;
  match->hearing = hearing;
  match->commentary = commentary;
  if (webvtt) match->format = Format::webvtt;
}

struct Jump {
  Packets& packets;
  int number;
  bool ok = true;
};

void line(void* data, uint64_t start, uint64_t duration, const uint8_t* bytes,
          size_t length) {
  auto& jump = *static_cast<Jump*>(data);
  if (length > Packets::maximum) jump.ok = false;
  if (jump.ok && length)
    jump.ok = jump.packets.add({jump.number, start, duration,
                                {reinterpret_cast<const char*>(bytes), length}});
}

const char* name(Format format) {
  switch (format) {
    case Format::srt: return "SRT";
    case Format::webvtt: return "WebVTT";
    case Format::mp4: return "MP4";
    case Format::ass: return "ASS";
    case Format::ssa: return "SSA";
    case Format::unknown: return "";
  }
  return "";
}

using Sample = std::shared_ptr<GstSample>;
struct Answer {
  bool ready = false, failed = false;
  Sample sample;
};
}  // namespace

// Only exchange work under the lock. No decoding, drawing, store access,
// channel calls or texture uploads while holding it. The worker owns
// neither a player nor a screen and can outlive both.
struct Layer::State {
  std::mutex mutex;
  std::condition_variable wake;
  bool closed = false, dirty = false, posted = false;
  Choice choice;
  uint64_t time = GST_CLOCK_TIME_NONE;
  uint64_t generation = 0;
  Packets packets;
  std::set<int> overflow;
  Answer answer;
  PlayerMap metadata;
  std::shared_ptr<GstBus> bus;

  // Constructed before the thread starts; used only there afterwards.
  Source source;
  int64_t duration = 0;
  std::vector<Track> tracks;

  void changed() {
    dirty = true;
    wake.notify_one();
  }

  void notify() {
    {
      std::lock_guard lock(mutex);
      if (closed || posted) return;
      posted = true;
    }
    gst_bus_post(bus.get(), gst_message_new_application(
        nullptr, gst_structure_new_empty("lalia-subtitles")));
  }

  void result(uint64_t current, int64_t serial, Answer next) {
    {
      std::lock_guard lock(mutex);
      if (closed || generation != current || choice.serial != serial ||
          answer.failed) return;
      answer = std::move(next);
    }
    notify();
  }

  struct Probe {
    std::weak_ptr<State> state;
    int number;
    bool escaped;
    Markup markup;

    void take(GstPad* pad, GstBuffer* buffer) {
      const auto size = gst_buffer_get_size(buffer);
      if (!size || !GST_BUFFER_PTS_IS_VALID(buffer)) return;
      auto shared = state.lock();
      if (!shared) return;
      g_autoptr(GstEvent) event =
          gst_pad_get_sticky_event(pad, GST_EVENT_SEGMENT, 0);
      if (!event) return;
      const GstSegment* segment;
      gst_event_parse_segment(event, &segment);
      guint64 when;
      if (segment->format != GST_FORMAT_TIME ||
          gst_segment_to_stream_time_full(segment, GST_FORMAT_TIME,
                                          GST_BUFFER_PTS(buffer), &when) <= 0)
        return;
      std::string data;
      if (size <= Packets::maximum) {
        data.resize(size);
        if (gst_buffer_extract(buffer, 0, data.data(), size) != size) return;
        if (escaped) data = markup.original(data);
      }
      const bool ok = size <= Packets::maximum && shared->packets.add(
          {number, when, GST_BUFFER_DURATION(buffer), std::move(data)});
      std::lock_guard lock(shared->mutex);
      if (!ok) shared->overflow.insert(number);
      if (shared->choice.number == number) shared->changed();
    }
  };

  void describe(PlayerMap info) {
    if (source.lookup && std::any_of(tracks.begin(), tracks.end(),
                                    [](const Track& t) { return t.number; })) {
      source.lookup(source.session, source.film, 0, 0, &tracks, marks,
                    [](void*, uint64_t, uint64_t, const uint8_t*, size_t) {});
    }
    info["subtitles"] = int64_t(tracks.size());
    for (size_t i = 0; i < tracks.size(); ++i) {
      auto& t = tracks[i];
      {
        std::lock_guard lock(mutex);
        if (closed) return;
        if (overflow.count(i + 1)) t.large = true;
      }
      const auto row = "subtitle_" + std::to_string(i + 1) + "_";
      info[row + "playable"] = t.format != Format::unknown && !t.large;
      info[row + "format"] = std::string(name(t.format));
      info[row + "forced"] = t.forced;
      info[row + "hearing"] = t.hearing;
      if (t.commentary) info[row + "commentary"] = true;
      if (t.large) info[row + "large"] = true;
    }
    {
      std::lock_guard lock(mutex);
      metadata = std::move(info);
    }
    notify();
  }

  void run() {
    uint64_t previous = 0;
    int64_t serial = 0;
    bool visible = false;
    for (;;) {
      std::unique_lock lock(mutex);
      wake.wait(lock, [&] { return dirty || closed; });
      if (closed) return;
      dirty = false;
      auto request = choice;
      const bool large = overflow.count(request.number);
      const auto place = time;
      const auto current = generation;
      lock.unlock();

      const bool jump = previous != current;
      if (jump) {
        packets.reset();
        visible = false;
      }
      if (!request.number || !request.width || !GST_CLOCK_TIME_IS_VALID(place))
        continue;
      previous = current;
      auto& track = tracks[request.number - 1];
      if (large) track.large = true;
      if (jump && track.matched && !track.large) {
        Jump input{packets, request.number};
        source.lookup(source.session, source.film, track.number, place, &input,
                      [](void*, uint64_t, uint64_t, bool, bool, bool, bool) {},
                      line);
        if (!input.ok) track.large = true;
        lock.lock();
        if (closed) return;
        if (current != generation) continue;
        lock.unlock();
      }
      auto* text = track.large || !source.fonts ? nullptr :
          packets.select(request.number, track.format, track.header,
                         *source.fonts, duration);
      GstSample* sample = nullptr;
      bool change = false;
      // A newer request can have withdrawn an undelivered answer even
      // when libass sees exactly the same picture. Keep the index lookup.
      const bool refresh = !jump && serial != request.serial;
      serial = request.serial;
      if (!text || !text->draw(request.width, request.height, request.size,
                               place / GST_MSECOND, change, sample,
                               request.lift, refresh)) {
        result(current, request.serial, {true, true, {}});
      } else if (change || (packets.rebuilt() && visible)) {
        if (sample || visible || refresh)
          result(current, request.serial,
                 {true, false, sample ? Sample(sample, gst_sample_unref)
                                      : Sample{}});
        visible = sample != nullptr;
      }
    }
  }
};

Layer::Layer() : state(std::make_shared<State>()) {}
Layer::~Layer() { close(); }

void Layer::found(GstPad* pad, GstCaps* caps) {
  if (pads.size() >= 100) return;
  const auto* fields = gst_caps_get_structure(caps, 0);
  const char* type = gst_structure_get_name(fields);
  if (!g_str_has_prefix(GST_PAD_NAME(pad), "subtitle_") &&
      !g_str_has_prefix(type, "text/") && !g_str_has_prefix(type, "subpicture/"))
    return;
  Track track;
  g_autofree char* stream = gst_pad_get_stream_id(pad);
  identify(track, stream);
  if (g_str_equal(type, "application/x-ass")) track.format = Format::ass;
  if (g_str_equal(type, "application/x-ssa")) track.format = Format::ssa;
  if (g_str_equal(type, "text/x-raw")) {
    g_autoptr(GstElement) parent = gst_pad_get_parent_element(pad);
    auto* factory = parent ? gst_element_get_factory(parent) : nullptr;
    track.format = factory && g_str_equal(gst_plugin_feature_get_name(factory),
                                          "qtdemux") ? Format::mp4 : Format::srt;
  }
  if (track.format == Format::ass || track.format == Format::ssa) {
    const auto* value = gst_structure_get_value(fields, "codec_data");
    if (value && GST_VALUE_HOLDS_BUFFER(value)) {
      auto* buffer = gst_value_get_buffer(value);
      auto size = gst_buffer_get_size(buffer);
      if (size > (1 << 20) || !state->packets.header(size)) {
        track.large = true;
      } else {
        track.header.resize(size);
        if (gst_buffer_extract(buffer, 0, track.header.data(), size) != size)
          track.large = true;
      }
    }
  }
  pads.emplace_back(GST_PAD(gst_object_ref(pad)), gst_object_unref);
  const bool escaped = track.format == Format::srt &&
      g_strcmp0(gst_structure_get_string(fields, "format"), "pango-markup") == 0;
  const bool collect = !track.large && (track.format != Format::unknown ||
      g_str_equal(type, "application/x-subtitle-unknown"));
  state->tracks.push_back(std::move(track));
  using Probe = State::Probe;
  const auto types = GstPadProbeType(GST_PAD_PROBE_TYPE_BUFFER |
                                    GST_PAD_PROBE_TYPE_BUFFER_LIST);
  gst_pad_add_probe(pad, types,
      [](GstPad* pad, GstPadProbeInfo* info, gpointer data) {
        auto* probe = static_cast<Probe*>(data);
        if (probe && GST_PAD_PROBE_INFO_TYPE(info) & GST_PAD_PROBE_TYPE_BUFFER)
          probe->take(pad, GST_PAD_PROBE_INFO_BUFFER(info));
        else if (probe) {
          auto* list = GST_PAD_PROBE_INFO_BUFFER_LIST(info);
          for (guint i = 0; i < gst_buffer_list_length(list); ++i)
            probe->take(pad, gst_buffer_list_get(list, i));
        }
        return GST_PAD_PROBE_DROP;
      },
      collect ? new Probe{state, int(pads.size()), escaped, {}} : nullptr,
      [](gpointer data) { delete static_cast<Probe*>(data); });
}

bool Layer::any() const { return !pads.empty(); }

void Layer::start(GstBus* bus, Source source, int64_t duration, PlayerReply reply) {
  if (!any()) return reply(nullptr, {{"subtitles", int64_t{0}}});
  if (state->bus) return reply("busy", {});
  listing = std::move(reply);
  state->bus.reset(GST_BUS(gst_object_ref(bus)), gst_object_unref);
  state->source = std::move(source);
  state->duration = duration;
  PlayerMap info;
  for (size_t i = 0; i < pads.size(); ++i) {
    auto* pad = pads[i].get();
    g_autoptr(GstCaps) caps = gst_pad_get_current_caps(pad);
    if (!caps) continue;
    SoundTrack tags(i + 1, true, pad, caps);
    auto row = "subtitle_" + std::to_string(i + 1) + "_";
    info[row + "default"] = tags.preferred;
    info[row + "commentary"] = tags.commentary;
    if (!tags.language.empty()) info[row + "language"] = tags.language;
    if (!tags.name.empty()) info[row + "name"] = tags.name;
    if (!tags.title.empty()) info[row + "title"] = tags.title;
  }
  using Job = std::function<void()>;
  auto* job = new Job([work = state, info = std::move(info)]() mutable {
    work->describe(std::move(info));
    work->run();
  });
  GThread* thread = g_thread_try_new("subtitles", [](gpointer data) -> gpointer {
    std::unique_ptr<Job> job(static_cast<Job*>(data));
    (*job)();
    return nullptr;
  }, job, nullptr);
  if (thread) {
    g_thread_unref(thread);
  } else {
    delete job;
    std::exchange(listing, {})("unavailable", {});
  }
}

bool Layer::choose(Choice next, PlayerScreen& screen) {
  if (!state->bus || listing || next.number < 0 || next.number > int(pads.size()))
    return false;
  bool clear;
  {
    std::lock_guard lock(state->mutex);
    const auto& old = state->choice;
    if (next.serial <= old.serial) return true;
    clear = next.number != old.number || bool(next.width) != bool(old.width);
    if (clear) {
      state->packets.protect(next.number);
      ++state->generation;
    }
    state->answer = {};
    state->choice = next;
    state->changed();
  }
  if (clear) screen.subtitle(nullptr, {});
  return true;
}

void Layer::picture(GstClockTime time, bool jump, PlayerScreen& screen) {
  const bool clear = jump || !GST_CLOCK_TIME_IS_VALID(time);
  {
    std::lock_guard lock(state->mutex);
    state->time = time;
    if (clear) {
      ++state->generation;
      state->answer = {};
    }
    if (state->choice.number) state->changed();
  }
  if (clear) screen.subtitle(nullptr, {});
}

void Layer::deliver(PlayerScreen& screen, PlayerSystem& system, int64_t player) {
  std::unique_lock lock(state->mutex);
  state->posted = false;
  auto metadata = std::move(state->metadata);
  auto answer = std::exchange(state->answer, {});
  auto current = state->generation;
  auto serial = state->choice.serial;
  lock.unlock();
  if (listing && !metadata.empty()) {
    metadata["subtitle_texture"] = screen.subtitle_id();
    std::exchange(listing, {})(nullptr, std::move(metadata));
    return;
  }
  if (!answer.ready) return;
  auto failed = [weak = std::weak_ptr<State>(state), current, serial] {
    if (auto s = weak.lock()) s->result(current, serial, {true, true, {}});
  };
  if (answer.failed || !screen.subtitle(answer.sample.get(), failed)) {
    screen.subtitle(nullptr, {});
    {
      std::lock_guard guard(state->mutex);
      ++state->generation;
      state->choice.number = 0;
      state->packets.protect(0);
      state->answer = {};
      state->changed();
    }
    system.tell({{"event", std::string("subtitle_failed")},
                 {"player", player}, {"serial", serial}});
  }
}

void Layer::close() {
  {
    std::lock_guard lock(state->mutex);
    state->closed = true;
    state->changed();
  }
  if (listing) std::exchange(listing, {})("closed", {});
}
}  // namespace subtitles
