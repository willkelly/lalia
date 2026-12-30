#include "subtitles.h"

#include <charconv>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <set>
#include <utility>

#include "sound_tracks.h"
#include "subtitle_bitmaps.h"
#include "subtitle_packets.h"
#include "subtitle_pictures.h"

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
  PicturePackets* pictures;
  uint64_t place;
  PictureOrder order{};
  bool replay = false;
  bool ok = true;
};

void line(void* data, uint64_t start, uint64_t duration, const uint8_t* bytes,
          size_t length) {
  auto& jump = *static_cast<Jump*>(data);
  if (jump.pictures) {
    if (start <= jump.place) jump.replay = true;
    std::string packet;
    if (length && length <= PicturePackets::maximum)
      packet.assign(reinterpret_cast<const char*>(bytes), length);
    jump.pictures->add(jump.number, start, jump.order.next(start),
                       std::move(packet), true);
    return;
  }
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
    case Format::pgs: return "PGS";
    case Format::vobsub: return "VobSub";
    case Format::unknown: return "";
  }
  return "";
}

using Sample = std::shared_ptr<GstSample>;

// File names can arrive before or after the pads. Give the menu the same
// ISO 639 names and aliases that this player uses for embedded tracks.
std::string languages() {
  g_auto(GStrv) codes = gst_tag_get_language_codes();
  std::string result;
  for (auto** p = codes; p && *p; ++p) {
    const auto* english = gst_tag_get_language_name(*p);
    if (!english) continue;
    result += *p;
    for (auto* alias : {gst_tag_get_language_code_iso_639_2B(*p),
                        gst_tag_get_language_code_iso_639_2T(*p)}) {
      if (alias) {
        result += '\t';
        result += alias;
      }
    }
    result += '\t';
    result += english;
    result += '\n';
  }
  return result;
}

struct Answer {
  bool ready = false, failed = false;
  Sample sample;
};

// A separate file arrives complete, including overlapping lines with
// identical start times. It needs neither deduplication nor an index.
struct FileText {
  const Fonts& fonts;
  std::unique_ptr<Text> text;

  static bool begin(void* state, uint8_t format, const uint8_t* bytes, size_t len) {
    auto& file = *static_cast<FileText*>(state);
    if (format == 1 || format == 2) {
      file.text = Text::open(format == 1 ? Format::srt : Format::webvtt, {},
                             file.fonts);
    } else if ((format == 3 || format == 4) && len && len <= 10000000) {
      file.text = Text::script({reinterpret_cast<const char*>(bytes), len},
                               file.fonts);
    }
    return bool(file.text);
  }

  static void add(void* state, uint64_t start, uint64_t duration,
                  const uint8_t* bytes, size_t len) {
    auto& text = static_cast<FileText*>(state)->text;
    if (text && (len > Packets::maximum ||
                 !text->add({reinterpret_cast<const char*>(bytes), len},
                            start / GST_MSECOND, duration / GST_MSECOND)))
      text.reset();
  }
};
}  // namespace

// Use the same clock for the index, decoder and renderer. Before zero
// even a subtitle starting at zero is too early to show.
GstClockTime Choice::at(GstClockTime picture) const {
  if (!GST_CLOCK_TIME_IS_VALID(picture)) return GST_CLOCK_TIME_NONE;
  if (offset_ms >= 0) {
    const GstClockTime delay = offset_ms * GST_MSECOND;
    return picture < delay ? GST_CLOCK_TIME_NONE : picture - delay;
  }
  const GstClockTime advance = -offset_ms * GST_MSECOND;
  return picture >= GST_CLOCK_TIME_NONE - advance ? GST_CLOCK_TIME_NONE
                                                  : picture + advance;
}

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
  PicturePackets pictures;
  std::set<int> overflow;
  Answer answer;
  PlayerMap metadata;
  std::shared_ptr<GstBus> bus;

  // Constructed before the thread starts; used only there afterwards.
  Source source;
  int64_t duration = 0;
  std::vector<Track> tracks;
  PicturePackets::Cursor cursor;
  std::unique_ptr<Bitmaps> decoder;
  uint64_t dvd_start = 0, dvd_next = 0;

  static void picture(void* data, uint64_t start, uint64_t next,
                      const uint8_t* header, size_t length,
                      const uint8_t* packet, size_t bytes) {
    auto& s = *static_cast<State*>(data);
    if (length > (64 << 10) || bytes > UINT16_MAX) return;
    auto bitmap = Bitmaps::open(Format::vobsub,
        {reinterpret_cast<const char*>(header), length},
        s.source.width, s.source.height);
    if (!bitmap || (bytes && !bitmap->add(
            {reinterpret_cast<const char*>(packet), bytes}, start))) return;
    s.dvd_start = start;
    s.dvd_next = next;
    if (bytes) s.decoder = std::move(bitmap);
  }

  bool draw_dvd(const Choice& request, uint64_t place, bool refresh,
                bool& change, GstSample*& sample) {
    if (place < dvd_start || place >= dvd_next) {
      decoder.reset();
      dvd_next = 0;
      if (!source.dvd || !source.dvd(source.session, request.opening,
              request.revision, request.stream, place, this, picture) ||
          place < dvd_start || place >= dvd_next) return false;
      refresh = true;
    }
    if (!decoder) {
      change = refresh;
      return true;
    }
    return decoder->draw(request, place, refresh, change, sample);
  }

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
    bool escaped, picture;
    Markup markup{};
    PictureOrder order{};
    guint32 sequence = GST_SEQNUM_INVALID;

    void take(GstPad* pad, GstBuffer* buffer) {
      const auto size = gst_buffer_get_size(buffer);
      if ((!size && !picture) || !GST_BUFFER_PTS_IS_VALID(buffer)) return;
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
      if (size && size <= (picture ? PicturePackets::maximum : Packets::maximum)) {
        data.resize(size);
        if (gst_buffer_extract(buffer, 0, data.data(), size) != size) return;
        if (escaped) data = markup.original(data);
      }
      bool ok = true;
      if (picture) {
        if (sequence != gst_event_get_seqnum(event)) {
          sequence = gst_event_get_seqnum(event);
          order = {};
        }
        shared->pictures.add(number, when, order.next(when), std::move(data));
      } else {
        ok = size <= Packets::maximum && shared->packets.add(
            {number, when, GST_BUFFER_DURATION(buffer), std::move(data)});
      }
      std::lock_guard lock(shared->mutex);
      if (!ok) shared->overflow.insert(number);
      if (shared->choice.number == number) shared->changed();
    }
  };

  void describe(PlayerMap info) {
    if (source.lookup && std::any_of(tracks.begin(), tracks.end(),
                                    [](const Track& t) { return t.number; })) {
      source.lookup(source.session, source.film, 0, 0, 0, &tracks, marks,
                    [](void*, uint64_t, uint64_t, const uint8_t*, size_t) {});
    }
    info["subtitles"] = int64_t(tracks.size());
    if (source.file) info["subtitle_languages"] = languages();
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

  bool draw(const Track& track, const Choice& request, uint64_t current,
            uint64_t place, bool refresh, bool& change, GstSample*& sample) {
    if (track.large) return false;
    if (!bitmap(track.format)) {
      if (!source.fonts) return false;
      auto* text = packets.select(request.number, track.format, track.header,
                                  *source.fonts, duration);
      return text && text->draw(request.width, request.height, request.size,
                                place / GST_MSECOND, change, sample,
                                request.lift, refresh);
    }
    for (;;) {
      auto batch = pictures.take(request.number, place, track.format == Format::pgs,
                                 cursor);
      if (batch.reset) {
        change = change || decoder != nullptr;
        decoder.reset();
      }
      for (const auto& packet : batch.packets) {
        if (!decoder)
          decoder = Bitmaps::open(track.format, track.header, source.width,
                                  source.height);
        if (!decoder || !decoder->add(*packet.data, packet.start)) return false;
      }
      if (!batch.more) break;
      std::lock_guard lock(mutex);
      if (closed || current != generation) return true;
    }
    // A jump outside the available history also has a definite answer:
    // the requested surface is empty until a new acquisition arrives.
    if (!decoder) {
      change = change || refresh;
      return true;
    }
    return decoder->draw(request, place, refresh, change, sample);
  }

  void run() {
    uint64_t previous = 0;
    int64_t serial = 0;
    bool visible = false;
    std::unique_ptr<Text> separate;
    uint32_t opening = 0, revision = 0;
    for (;;) {
      std::unique_lock lock(mutex);
      wake.wait(lock, [&] { return dirty || closed; });
      if (closed) return;
      dirty = false;
      auto request = choice;
      const bool large = overflow.count(request.number);
      const auto picture = time;
      const auto place = request.at(picture);
      const auto current = generation;
      lock.unlock();

      const bool jump = previous != current;
      if (jump) {
        packets.reset();
        cursor = {};
        decoder.reset();
        dvd_next = 0;
        visible = false;
      }
      if (opening != request.opening || revision != request.revision) {
        separate.reset();
        opening = request.opening;
        revision = request.revision;
      }
      if (!request.active() || !request.width || !GST_CLOCK_TIME_IS_VALID(place))
        continue;
      previous = current;
      if (opening) {
        if (request.stream < 0 && !separate && source.file && source.fonts) {
          FileText file{*source.fonts, {}};
          if (source.file(source.session, opening, revision, &file,
                          FileText::begin, FileText::add))
            separate = std::move(file.text);
        }
        GstSample* sample = nullptr;
        bool change = false;
        const bool refresh = jump || serial != request.serial;
        serial = request.serial;
        const bool ok = request.stream >= 0
            ? draw_dvd(request, place, refresh, change, sample)
            : separate && separate->draw(request.width, request.height,
                request.size, place / GST_MSECOND, change, sample,
                request.lift, refresh);
        if (!ok) {
          result(current, request.serial, {true, true, {}});
        } else if (change) {
          result(current, request.serial,
                 {true, false, sample ? Sample(sample, gst_sample_unref)
                                      : Sample{}});
        }
        continue;
      }
      auto& track = tracks[request.number - 1];
      if (large) track.large = true;
      if (jump && track.matched && !track.large) {
        // The demuxer resumes at the picture and may skip packets that
        // start between the delayed subtitle clock and that picture.
        Jump input{packets, request.number,
                   bitmap(track.format) ? &pictures : nullptr, place};
        const bool indexed = source.lookup(
            source.session, source.film, track.number, place,
            std::max(place, picture), &input,
            [](void*, uint64_t, uint64_t, bool, bool, bool, bool) {}, line);
        if (indexed && input.pictures && !input.replay)
          cursor.earliest = place + 1;
        if (!input.ok) track.large = true;
        lock.lock();
        if (closed) return;
        if (current != generation) continue;
        lock.unlock();
      }
      GstSample* sample = nullptr;
      bool change = false;
      // A newer request can have withdrawn an undelivered answer even
      // when libass sees exactly the same picture. Keep the index lookup.
      const bool refresh = jump ? bitmap(track.format) : serial != request.serial;
      serial = request.serial;
      if (!draw(track, request, current, place, refresh, change, sample)) {
        result(current, request.serial, {true, true, {}});
      } else if (change || (!bitmap(track.format) && packets.rebuilt() && visible)) {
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
  if (g_str_equal(type, "subpicture/x-pgs")) track.format = Format::pgs;
  if (g_str_equal(type, "subpicture/x-dvd")) track.format = Format::vobsub;
  if (g_str_equal(type, "text/x-raw")) {
    g_autoptr(GstElement) parent = gst_pad_get_parent_element(pad);
    auto* factory = parent ? gst_element_get_factory(parent) : nullptr;
    track.format = factory && g_str_equal(gst_plugin_feature_get_name(factory),
                                          "qtdemux") ? Format::mp4 : Format::srt;
  }
  if (track.format == Format::ass || track.format == Format::ssa ||
      track.format == Format::vobsub) {
    const auto* value = gst_structure_get_value(fields, "codec_data");
    if (value && GST_VALUE_HOLDS_BUFFER(value)) {
      auto* buffer = gst_value_get_buffer(value);
      auto size = gst_buffer_get_size(buffer);
      if (track.format == Format::vobsub
              ? size > (64 << 10)
              : size > (1 << 20) || !state->packets.header(size)) {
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
  const bool picture = bitmap(track.format);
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
      collect ? new Probe{state, int(pads.size()), escaped, picture} : nullptr,
      [](gpointer data) { delete static_cast<Probe*>(data); });
}

bool Layer::available(const Source& source) const {
  return source.session || !pads.empty();
}

void Layer::start(GstBus* bus, Source source, int64_t duration, PlayerReply reply) {
  if (state->bus) return reply("busy", {});
  if (!available(source))
    return reply(nullptr, {{"subtitles", int64_t(0)}, {"subtitle_texture", int64_t(-1)}});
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
  if (!state->bus || listing || next.number < 0 || next.number > int(pads.size()) ||
      bool(next.opening) != bool(next.revision) || (next.opening && next.number))
    return false;
  bool clear;
  {
    std::lock_guard lock(state->mutex);
    const auto& old = state->choice;
    if (next.serial <= old.serial) return true;
    clear = next.number != old.number || next.offset_ms != old.offset_ms ||
            next.stream != old.stream ||
            bool(next.width) != bool(old.width) ||
            next.opening != old.opening || next.revision != old.revision;
    if (clear) {
      state->packets.protect(next.number);
      state->pictures.protect(next.number);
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
  bool clear = jump || !GST_CLOCK_TIME_IS_VALID(time);
  {
    std::lock_guard lock(state->mutex);
    // A picture can step back across zero even without a seek.
    if (state->choice.active() && !GST_CLOCK_TIME_IS_VALID(state->choice.at(time)) &&
        GST_CLOCK_TIME_IS_VALID(state->choice.at(state->time)))
      clear = true;
    state->time = time;
    if (clear) {
      ++state->generation;
      state->answer = {};
    }
    if (state->choice.active()) state->changed();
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
      state->choice.opening = state->choice.revision = 0;
      state->packets.protect(0);
      state->pictures.protect(0);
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
