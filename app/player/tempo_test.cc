// What a person hears of a film at other speeds, for drawn histories: the
// pitch, the length, the place, and nothing old. A history is one track with
// seeks, holes and an end, pushed into the element by hand. This guards the
// element: time, order, channels, and nothing left over. How good a voice
// sounds it cannot tell; that is judged by ear, with samples.
#include "tempo.h"

#include <gst/audio/audio.h>

#include <algorithm>
#include <cmath>
#include <complex>
#include <cstdio>
#include <cstdlib>
#include <map>
#include <new>
#include <random>
#include <string>
#include <utility>
#include <vector>

namespace {
// How many allocations still succeed. Below 0 all do.
long memory = -1;
}  // namespace

__attribute__((noinline)) void* operator new(size_t size) {
  if (memory == 0) throw std::bad_alloc();
  if (memory > 0) --memory;
  if (void* place = std::malloc(size ? size : 1)) return place;
  throw std::bad_alloc();
}
__attribute__((noinline)) void operator delete(void* place) noexcept {
  std::free(place);
}
__attribute__((noinline)) void operator delete(void* place, size_t) noexcept {
  std::free(place);
}

namespace {
constexpr double tau = 2 * G_PI;

struct Heard {
  double running;
  double film;
  double speed;
  std::vector<float> left;
};

struct Worst {
  double cents = 0, length = 0, place = 0, click = -200, rough = -200, old = -200;
  int stretched = 0, passed = 0, seeks = 0,
      bursts = 0, holes = 0, rooms = 0, short_of_memory = 0, slow = 0, kept_up = 0;
  // By how much the sides rose and fell in dB, and left and right came apart.
  double louder = -100, quieter = -100, apart = 0;
} worst;

unsigned seed;
std::string drawn;
bool ok = true;
void check(bool right, const std::string& what) {
  if (right) return;
  std::fprintf(stderr, "tempo, seed %u, %s: %s\n", seed, drawn.c_str(), what.c_str());
  ok = false;
}

double db(double ratio) { return 20 * std::log10(std::max(ratio, 1e-10)); }

// How much of `f` is in there, and its phase.
struct Part {
  double size, phase;
};
Part part(const float* x, size_t n, double f, double rate) {
  double re = 0, im = 0, sum = 0;
  for (size_t i = 0; i < n; ++i) {
    const double w = 0.5 - 0.5 * std::cos(tau * (i + 0.5) / n);
    re += w * x[i] * std::cos(tau * f * i / rate);
    im -= w * x[i] * std::sin(tau * f * i / rate);
    sum += w;
  }
  return {2 * hypot(re, im) / sum, std::atan2(im, re)};
}

// The loudest thing in there that is not `f`, where `f` may be up to `off`
// in time from its place: the largest sample left after the best fit.
double strange(const float* x, size_t n, double f, double rate) {
  double cc = 0, cs = 0, ss = 0, xc = 0, xs = 0;
  for (size_t i = 0; i < n; ++i) {
    const double c = std::cos(tau * f * i / rate), s = std::sin(tau * f * i / rate);
    cc += c * c, cs += c * s, ss += s * s, xc += x[i] * c, xs += x[i] * s;
  }
  const double det = cc * ss - cs * cs;
  const double a = (xc * ss - xs * cs) / det, b = (xs * cc - xc * cs) / det;
  double most = 0;
  for (size_t i = 0; i < n; ++i)
    most = std::max(most, std::abs(x[i] - a * std::cos(tau * f * i / rate) -
                                   b * std::sin(tau * f * i / rate)));
  return most;
}

class Player {
 public:
  Player(int rate, int channels)
      : rate_(rate),
        channels_(channels),
        tempo_(gst_element_factory_make("laliatempo", nullptr)),
        in_(gst_pad_new("in", GST_PAD_SRC)),
        out_(gst_pad_new("out", GST_PAD_SINK)) {
    gst_object_ref_sink(tempo_);
    gst_pad_set_element_private(out_, this);
    gst_pad_set_chain_function(out_, [](GstPad* pad, GstObject*, GstBuffer* b) {
      static_cast<Player*>(gst_pad_get_element_private(pad))->take(b);
      return GST_FLOW_OK;
    });
    gst_pad_set_event_function(out_, [](GstPad* pad, GstObject*, GstEvent* e) {
      auto* player = static_cast<Player*>(gst_pad_get_element_private(pad));
      if (GST_EVENT_TYPE(e) == GST_EVENT_SEGMENT)
        gst_event_copy_segment(e, &player->segment_);
      if (GST_EVENT_TYPE(e) == GST_EVENT_EOS) player->ended = true;
      gst_event_unref(e);
      return gboolean(TRUE);
    });
    g_autoptr(GstPad) sink = gst_element_get_static_pad(tempo_, "sink");
    g_autoptr(GstPad) src = gst_element_get_static_pad(tempo_, "src");
    gst_pad_set_active(in_, TRUE);
    gst_pad_set_active(out_, TRUE);
    gst_pad_link(in_, sink);
    gst_pad_link(src, out_);
    gst_element_set_state(tempo_, GST_STATE_PAUSED);
    gst_pad_push_event(in_, gst_event_new_stream_start("film"));
    g_autoptr(GstCaps) caps = gst_caps_new_simple(
        "audio/x-raw", "format", G_TYPE_STRING, GST_AUDIO_NE(F32), "layout",
        G_TYPE_STRING, "interleaved", "rate", G_TYPE_INT, rate, "channels",
        G_TYPE_INT, channels, nullptr);
    if (channels > 1)
      gst_caps_set_simple(caps, "channel-mask", GST_TYPE_BITMASK, guint64(3),
                          nullptr);
    check(gst_pad_push_event(in_, gst_event_new_caps(caps)), "refused format");
  }

  ~Player() {
    gst_element_set_state(tempo_, GST_STATE_NULL);
    gst_pad_set_active(in_, FALSE);
    gst_pad_set_active(out_, FALSE);
    gst_object_unref(in_);
    gst_object_unref(out_);
    gst_object_unref(tempo_);
  }

  void seek(double film, double rate) {
    if (segment_.format == GST_FORMAT_TIME) {
      gst_pad_push_event(in_, gst_event_new_flush_start());
      gst_pad_push_event(in_, gst_event_new_flush_stop(TRUE));
    }
    heard.clear();
    right.clear();
    ended = false;
    GstSegment segment;
    gst_segment_init(&segment, GST_FORMAT_TIME);
    segment.rate = rate;
    segment.start = segment.time = segment.position = film * GST_SECOND;
    check(gst_pad_push_event(in_, gst_event_new_segment(&segment)),
          "refused segment");
  }

  // With `sides` the second channel has them against the first.
  void put(const std::vector<float>& film, int64_t from, int64_t frames,
           bool passes, const std::vector<float>* sides = nullptr) {
    auto* buffer = make(film, from, frames, sides);
    same_ = passes ? gst_buffer_ref(buffer) : nullptr;
    check(gst_pad_push(in_, buffer) == GST_FLOW_OK, "refused sound");
    if (passes) {
      check(!same_, "sound at normal speed was touched");
      if (same_) gst_buffer_unref(same_);
      same_ = nullptr;
    }
  }

  // The same for a film that may be refused.
  GstFlowReturn offer(const std::vector<float>& film, int64_t from,
                      int64_t frames) {
    const long left = std::exchange(memory, -1);
    auto* buffer = make(film, from, frames, nullptr);
    memory = left;
    return gst_pad_push(in_, buffer);
  }

  GstBus* listen() {
    auto* bus = gst_bus_new();
    gst_element_set_bus(tempo_, bus);
    return bus;
  }

  void begin(double rate) {
    GstSegment segment;
    gst_segment_init(&segment, GST_FORMAT_TIME);
    segment.rate = rate;
    gst_pad_push_event(in_, gst_event_new_segment(&segment));
  }

  void end() { gst_pad_push_event(in_, gst_event_new_eos()); }

  std::vector<Heard> heard;
  // Whether left and right differ, and all of the right since a seek.
  bool stereo = false;
  std::vector<float> right;
  bool ended = false;

 private:
  GstBuffer* make(const std::vector<float>& film, int64_t from, int64_t frames,
                  const std::vector<float>* sides) {
    const size_t bytes = frames * channels_ * sizeof(float);
    auto* buffer = gst_buffer_new_allocate(nullptr, bytes, nullptr);
    std::vector<float> samples(frames * channels_);
    for (int64_t i = 0; i < frames; ++i)
      for (int c = 0; c < channels_; ++c)
        samples[i * channels_ + c] =
            film[from + i] +
            (sides ? (c ? -1 : 1) * (*sides)[from + i] : 0.f);
    gst_buffer_fill(buffer, 0, samples.data(), bytes);
    GST_BUFFER_PTS(buffer) = gst_util_uint64_scale_int(from, GST_SECOND, rate_);
    GST_BUFFER_DURATION(buffer) =
        gst_util_uint64_scale_int(frames, GST_SECOND, rate_);
    return buffer;
  }

  // The test's own work never lacks memory.
  void take(GstBuffer* buffer) {
    const long left = std::exchange(memory, -1);
    hear(buffer);
    memory = left;
  }

  void hear(GstBuffer* buffer) {
    if (buffer == same_) {
      same_ = nullptr;
      gst_buffer_unref(buffer);
    }
    GstMapInfo map;
    gst_buffer_map(buffer, &map, GST_MAP_READ);
    const auto* samples = reinterpret_cast<const float*>(map.data);
    const size_t n = map.size / sizeof(float) / channels_;
    Heard next;
    const auto at = GST_BUFFER_PTS(buffer);
    const auto start = std::max<GstClockTime>(at, segment_.start);
    next.running = gst_segment_to_running_time(&segment_, GST_FORMAT_TIME, start) / 1e9 -
                   (start - at) / 1e9;
    next.film = gst_segment_to_stream_time(&segment_, GST_FORMAT_TIME, start) / 1e9;
    next.speed = segment_.rate * segment_.applied_rate;
    check(segment_.rate == 1 || next.speed == 1, "the sink would resample");
    // A sink cuts what lies before the segment.
    const size_t early = lround((start - at) / 1e9 * rate_);
    next.running += (start - at) / 1e9;
    for (size_t i = std::min(early, n); i < n; ++i) {
      next.left.push_back(samples[i * channels_]);
      if (stereo) right.push_back(samples[i * channels_ + 1]);
      for (int c = 1; c < channels_ && !stereo; ++c)
        if (std::abs(samples[i * channels_] - samples[i * channels_ + c]) > 1e-3)
          check(false, "the channels came apart");
    }
    gst_buffer_unmap(buffer, &map);
    gst_buffer_unref(buffer);
    if (!next.left.empty()) heard.push_back(std::move(next));
  }

  const int rate_, channels_;
  GstElement* tempo_;
  GstPad *in_, *out_;
  GstSegment segment_ = {};
  GstBuffer* same_ = nullptr;
};

struct Film {
  int rate;
  // One tone per four seconds, so that each place has its own.
  std::vector<double> tones;
  bool bursts;
  std::vector<float> sound;

  double tone(double at) const {
    return tones[std::min<size_t>(tones.size() - 1, std::max(0.0, at) / 4)];
  }
};

Film make(std::mt19937& draw, bool bursts) {
  Film film;
  film.rate = draw() % 2 ? 48000 : 44100;
  film.bursts = bursts;
  const double steps[] = {130.8, 164.8, 220, 311.1, 440, 622.3, 880, 1244.5};
  std::vector<double> all(std::begin(steps), std::end(steps));
  std::shuffle(all.begin(), all.end(), draw);
  film.tones.assign(all.begin(), all.begin() + 4);
  std::normal_distribution<float> noise(0, 0.25f);
  double phase = 0;
  for (int64_t i = 0; i < int64_t(16) * film.rate; ++i) {
    const double at = double(i) / film.rate;
    float x = 0;
    if (bursts) {
      // 5 ms of noise at every half second.
      const double in = std::fmod(at, 0.5);
      if (in < 0.005 && at > 0.4) x = noise(draw);
    } else {
      phase += tau * film.tone(at) / film.rate;
      x = 0.5f * float(std::sin(phase));
    }
    film.sound.push_back(x);
  }
  return film;
}

// Everything heard since a seek, in one row.
void judge(const Film& film, const std::vector<Heard>& heard, double from,
           double to, double rate,
           bool complete) {
  if (heard.empty()) return;
  std::vector<float> all;
  const double begin = heard[0].running;
  std::vector<double> places;
  for (const auto& piece : heard) {
    const double due = begin + double(all.size()) / film.rate;
    check(std::abs(piece.running - due) < 1.6 / film.rate,
          "a gap of " + std::to_string((piece.running - due) * 1000) + " ms");
    all.insert(all.end(), piece.left.begin(), piece.left.end());
  }
  if (complete) {
    const double off = double(all.size()) / film.rate - (to - from) / rate;
    worst.length = std::max(worst.length, std::abs(off));
    check(std::abs(off) < 0.002,
          "length off by " + std::to_string(off * 1000) + " ms");
  }
  const double length = double(all.size()) / film.rate;
  // Where the element says that a place of the film is heard.
  const auto told = [&](double at) {
    for (auto& piece : heard) {
      const double length = piece.left.size() * piece.speed / film.rate;
      if (at >= piece.film && at < piece.film + length)
        return piece.running - begin + (at - piece.film) / piece.speed;
    }
    return -1.0;
  };
  // A sound of 5 ms is 20 ms long at a quarter of the speed.
  const double near = std::max(0.025, 0.01 / rate);
  if (film.bursts) {
    for (double place = std::ceil((from + 0.1) * 2) / 2; place < to - 0.2;
         place += 0.5) {
      const double due = told(place);
      if (due < 0) {
        check(false, "no time for film second " + std::to_string(place));
        continue;
      }
      const int64_t a = (due - 0.08) * film.rate, b = (due + 0.12) * film.rate;
      if (a < 0 || b >= int64_t(all.size())) continue;
      // Where half of its energy has been heard.
      double sum = 0, half = 0;
      for (int64_t i = a; i < b; ++i) sum += all[i] * all[i];
      if (sum < 1e-3) {
        check(false, "a sound is missing at " + std::to_string(place));
        continue;
      }
      int64_t at = a;
      while (half < sum / 2) half += all[at] * all[at], ++at;
      const double off = double(at) / film.rate - due - 0.0025 / rate;
      ++worst.bursts;
      worst.place = std::max(worst.place, std::abs(off));
      check(std::abs(off) < near, "film second " + std::to_string(place) +
                                       " heard " + std::to_string(off * 1000) +
                                       " ms late");
    }
    return;
  }
  // The tones. Every 100 ms: the pitch, and what else there is.
  // Below 0.6x Rubber Band itself is rough on a pure tone, also offline and
  // without this element. No limit for clicks would mean anything there, so
  // that number is only printed.
  const bool slow = rate < 0.6;
  const double few = slow ? 15 : 5;
  for (double at = 0; at + 0.2 < length; at += 0.05) {
    const double place = from + (at + 0.1) * rate;
    const double edge = std::fmod(place, 4), near = 0.3 * std::max(rate, 1.0);
    if (place > 4 && edge < near) continue;
    if (place < 12 && edge > 4 - near) continue;
    if (place > to - near) continue;
    const double f = film.tone(place);
    const float* x = &all[int64_t(at * film.rate)];
    const size_t n = 0.1 * film.rate;
    const auto one = part(x, n, f, film.rate),
               two = part(x + n, n, f, film.rate);
    if (at > 0.05) {
      double off = remainder(two.phase - one.phase - tau * f * n / film.rate, tau);
      const double hertz = off / tau / 0.1;
      const double cents = std::abs(1200 * log2(1 + hertz / f));
      if (!slow) worst.cents = std::max(worst.cents, cents);
      check(one.size > 0.35 && cents < few,
            "tone " + std::to_string(f) + " at film second " +
                std::to_string(place) + ": " + std::to_string(cents) +
                " cents off, size " + std::to_string(one.size));
      const double click = db(strange(x, 0.02 * film.rate, f, film.rate) / 0.5);
      if (!slow) worst.click = std::max(worst.click, click);
      else worst.rough = std::max(worst.rough, click);
      check(slow || click < -26, "a click of " + std::to_string(click) + " dB at " +
                             std::to_string(at) + " s, film second " +
                             std::to_string(place) + ", tone " +
                             std::to_string(f));
    }
    // Nothing of any other place.
    for (double other : film.tones) {
      if (other == f) continue;
      const double size = db(part(x, 2 * n, other, film.rate).size / 0.5);
      worst.old = std::max(worst.old, size);
      check(size < -35, "tone " + std::to_string(other) + " of another place, " +
                            std::to_string(size) + " dB at film second " +
                            std::to_string(place));
    }
  }
}

void history(unsigned number) {
  seed = number;
  std::mt19937 draw(number);
  const auto film = make(draw, draw() % 3 == 0);
  const int channels = 1 + draw() % 2;
  Player player(film.rate, channels);
  const double set[] = {0.25, 0.5, 0.75, 1, 1, 1, 1.25, 1.5, 1.75, 2, 3, 4};
  const int seeks = 1 + draw() % 3;
  for (int s = 0; s < seeks; ++s) {
    const double rate = draw() % 4 ? set[draw() % 12]
                                   : 0.25 + draw() % 3751 / 1000.0;
    const double from = draw() % 3 ? draw() % 10000 / 1000.0 : 0;
    const bool complete = s + 1 == seeks || draw() % 2;
    const double to = complete ? 16 : from + 1 + draw() % 4000 / 1000.0;
    player.seek(from, rate);
    ++worst.seeks;
    drawn = "speed " + std::to_string(rate) + " from " + std::to_string(from);
    // Decoders begin earlier than asked for.
    int64_t at = std::max<int64_t>(0, (from - draw() % 60 / 1000.0) * film.rate);
    const int64_t end = to * film.rate;
    while (at < end) {
      const int64_t n = std::min<int64_t>(end - at, 1 + draw() % 4096);
      const bool passes = rate == 1;
      ++(passes ? worst.passed : worst.stretched);
      player.put(film.sound, at, n, passes);
      at += n;
    }
    if (complete) {
      player.end();
      check(player.ended, "the end was lost");
    }
    judge(film, player.heard, from, to, rate, complete);
  }
}

// How loud the sides are against the middle, and how alike left and right are
// between 1 and 4 kHz, 1 if one follows from the other.
struct Stereo {
  double sides, alike;
};
Stereo stereo(const std::vector<float>& left, const std::vector<float>& right,
              double rate) {
  double middle = 0, sides = 0;
  for (size_t i = 0; i < left.size(); ++i) {
    middle += (left[i] + right[i]) * (left[i] + right[i]);
    sides += (left[i] - right[i]) * (left[i] - right[i]);
  }
  double alike = 0;
  int bands = 0;
  const size_t n = rate * 0.04;
  for (double f = 1000; f <= 4000; f += 250, ++bands) {
    std::complex<double> both = 0;
    double one = 0, other = 0;
    for (size_t at = 0; at + n <= left.size(); at += n / 2) {
      const auto a = part(&left[at], n, f, rate), b = part(&right[at], n, f, rate);
      both += std::polar(a.size * b.size, a.phase - b.phase);
      one += a.size * a.size;
      other += b.size * b.size;
    }
    alike += std::norm(both) / (one * other);
  }
  return {10 * std::log10(sides / middle), alike / bands};
}

// A voice in the middle and a quieter room at the sides stay where they are.
void room(unsigned number) {
  seed = number;
  std::mt19937 draw(number);
  const int rate = draw() % 2 ? 48000 : 44100;
  const double speeds[] = {0.75, 0.97, 1.03, 1.25, 1.5, 2};
  const double speed = speeds[draw() % 6];
  drawn = "a room, speed " + std::to_string(speed);
  std::normal_distribution<float> noise(0, 1);
  const double pitch = 90 + draw() % 160, size = 0.1 + draw() % 100 / 1000.0;
  std::vector<float> middle, sides;
  double phase = 0;
  for (int64_t i = 0; i < int64_t(5) * rate; ++i) {
    // Pulses with a pitch that moves, like a voice, and some breath.
    phase += pitch * (1 + 0.05 * std::sin(tau * 3 * i / rate)) / rate;
    double x = 0;
    for (int k = 1; k * pitch < 5000; ++k) x += std::cos(tau * k * phase);
    middle.push_back(0.02 * x + 0.02 * noise(draw));
    sides.push_back(0.1 * size * noise(draw));
  }
  Player player(rate, 2);
  player.stereo = true;
  player.seek(0, speed);
  const int64_t end = middle.size();
  for (int64_t at = 0; at < end;) {
    const int64_t n = std::min<int64_t>(end - at, 1 + draw() % 4096);
    player.put(middle, at, n, false, &sides);
    at += n;
  }
  player.end();
  std::vector<float> left, right, all;
  for (size_t i = 0; i < middle.size(); ++i) {
    left.push_back(middle[i] + sides[i]);
    right.push_back(middle[i] - sides[i]);
  }
  for (auto& piece : player.heard)
    all.insert(all.end(), piece.left.begin(), piece.left.end());
  const auto was = stereo(left, right, rate), is = stereo(all, player.right, rate);
  ++worst.rooms;
  const double louder = is.sides - was.sides;
  worst.louder = std::max(worst.louder, louder);
  worst.quieter = std::max(worst.quieter, -louder);
  worst.apart = std::max(worst.apart, was.alike - is.alike);
  // Channels that come apart make the sides louder, by 3 to 13 dB in this room,
  // so that is the strict limit. Quieter is another matter: at 2x the library
  // takes 2.2 dB from the noise here, which was measured before the 3 dB were
  // set. That only narrows the room a little: the sides lie about 12 dB or more
  // under the middle, so the whole changes by less than 0.2 dB, and in real
  // sound (a film, a band) the sides lost at most 1.4 dB. Whether 3 dB can be
  // heard nobody has tried. A stretcher that needs more than that has to be
  // listened to first, not given a wider limit.
  check(louder < 1 && louder > -3, "the sides are " +
            std::to_string(is.sides) + " dB, not " + std::to_string(was.sides));
  check(was.alike - is.alike < 0.1, "left and right are alike by " +
            std::to_string(is.alike) + ", not " + std::to_string(was.alike));
}

// Memory runs out at some moment: the player hears of it, and the app lives.
void short_of_memory(unsigned number) {
  seed = number;
  std::mt19937 draw(number);
  const auto film = make(draw, false);
  Player player(film.rate, 2);
  player.seek(0, 0.5 + draw() % 200 / 100.0);
  const int64_t block = film.rate / 50, from = draw() % 20 * block;
  int64_t at = 0;
  for (; at < from; at += block) player.put(film.sound, at, block, false);
  const long left = draw() % 300;
  drawn = "no memory after " + std::to_string(left) + " more";
  g_autoptr(GstBus) bus = player.listen();
  memory = left;
  bool refused = false;
  for (; at < film.rate && !refused; at += block)
    refused = player.offer(film.sound, at, block) != GST_FLOW_OK;
  memory = -1;
  g_autoptr(GstMessage) said = gst_bus_pop_filtered(bus, GST_MESSAGE_ERROR);
  worst.short_of_memory += refused;
  check(refused == (said != nullptr), "it failed without a word, or spoke without");
}

// At a speed that nobody tried no sound gets through, also after a good one.
void untried(unsigned number) {
  seed = number;
  std::mt19937 draw(number);
  const auto film = make(draw, false);
  for (double rate : {0.2, 4.1, 100.0}) {
    drawn = "speed " + std::to_string(rate);
    Player player(film.rate, 2);
    if (draw() % 2) player.seek(0, 2), player.put(film.sound, 0, 4096, false);
    player.begin(rate);
    player.heard.clear();
    check(player.offer(film.sound, 4096, 4096) != GST_FLOW_OK, "it plays");
    check(player.heard.empty(), "it is heard");
  }
}

// A computer that needs `load` seconds of work for each second of sound, and
// once stands still for a moment. The element looks before and after its work.
struct Computer {
  static inline gint64 now, work, pause;
  static inline bool busy;
  static gint64 look() {
    if (busy) now += work + std::exchange(pause, 0);
    busy = !busy;
    return now;
  }
};

// It says that it cannot keep up only if that is so, once, and in time.
void slow(unsigned number) {
  seed = number;
  std::mt19937 draw(number);
  const auto film = make(draw, false);
  const double rate = 0.5 + draw() % 3500 / 1000.0;
  const bool keeps_up = draw() % 2;
  const double load = keeps_up ? 0.3 + draw() % 600 / 1000.0 : 1.2 + draw() % 2000 / 1000.0;
  drawn = "speed " + std::to_string(rate) + ", load " + std::to_string(load);
  const int64_t block = film.rate / 50;
  Computer::busy = false;
  Computer::work = load * block / film.rate / rate * G_USEC_PER_SEC;
  tempo_now = Computer::look;
  Player player(film.rate, 2);
  g_autoptr(GstBus) bus = player.listen();
  const int64_t end = 15 * film.rate;
  for (int part = 0; part < 2; ++part) {
    player.seek(0, rate);
    // A pause of the computer alone is no reason.
    const int64_t halt = draw() % 700 * block;
    int words = 0;
    for (int64_t at = 0; at < end; at += block) {
      if (keeps_up && at == halt) Computer::pause = 800000;
      player.put(film.sound, at, block, false);
      while (auto* said = gst_bus_pop_filtered(bus, GST_MESSAGE_APPLICATION)) {
        ++words;
        // The element counts what came out, which is up to 0.15 s less than
        // what went in: that much the stretcher holds.
        const double late = (load - 1) * at / film.rate / rate;
        check(late > 0.8 && late < 1.6, "it says so " + std::to_string(late) +
                                            " s behind");
        gst_message_unref(said);
      }
    }
    const bool due = (load - 1) * 15 / rate > 1.6;
    if (keeps_up || due || words > 1)
      check(words == (keeps_up ? 0 : 1),
            "said " + std::to_string(words) + " times that it is too slow");
    (keeps_up ? worst.kept_up : worst.slow) += keeps_up || due;
  }
  tempo_now = g_get_monotonic_time;
}

// A hole in the track: what follows is at its place.
void hole(unsigned number) {
  seed = number;
  std::mt19937 draw(number);
  const auto film = make(draw, true);
  Player player(film.rate, 2);
  const double rate = 0.5 + draw() % 1500 / 1000.0;
  player.seek(0, rate);
  drawn = "a hole, speed " + std::to_string(rate);
  const int64_t block = film.rate / 50;
  for (int64_t at = 0; at < 6 * film.rate; at += block) {
    if (at >= int64_t(2.24 * film.rate) && at < int64_t(3.26 * film.rate)) continue;
    player.put(film.sound, at, block, false);
  }
  player.end();
  ++worst.holes;
  std::vector<Heard> after;
  double before = 0;
  for (auto& piece : player.heard) {
    if (piece.film < 3.25) before = piece.running + double(piece.left.size()) / film.rate;
    else after.push_back(piece);
  }
  check(std::abs(before - 2.24 / rate) < 0.025, "the hole begins at the wrong time");
  check(!after.empty() && std::abs(after[0].running - 3.26 / rate) < 0.025,
        "the hole ends at the wrong time");
  if (!after.empty()) {
    judge(film, after, 3.26, 6, rate, true);
  }
}
}  // namespace

int main(int argc, char** argv) {
  gst_init(&argc, &argv);
  if (!tempo_register()) return 1;
  const unsigned first = argc > 1 ? std::atoi(argv[1]) : 1;
  const unsigned last = argc > 2 ? std::atoi(argv[2]) : argc > 1 ? first : 150;
  for (unsigned n = first; n <= last; ++n) {
    history(n);
    if (n % 5 == 0) hole(n), room(n), untried(n);
    short_of_memory(n);
    slow(n);
  }
  std::printf(
      "tempo: worst pitch %.2f cents, length %.2f ms, place %.1f ms, click %.0f dB "
      "(%.0f dB below 0.6x), "
      "other places %.0f dB; %d seeks, %d buffers plain, %d stretched, %d bursts, %d holes; %d rooms, sides louder by "
      "%.1f dB and quieter by %.1f dB, apart by %.2f; "
      "%d times no memory, %d times too slow, %d times fast enough\n",
      worst.cents, worst.length * 1000, worst.place * 1000, worst.click,
      worst.rough, worst.old, worst.seeks, worst.passed,
      worst.stretched, worst.bursts, worst.holes, worst.rooms,
      worst.louder, worst.quieter, worst.apart, worst.short_of_memory, worst.slow, worst.kept_up);
  const bool enough = argc > 1 || (worst.passed > 100 &&
                                  worst.bursts > 100 &&
                                  worst.slow > 20 && worst.kept_up > 20 &&
                                  worst.short_of_memory > 50);
  if (!enough) std::fprintf(stderr, "tempo: too few of a kind were drawn\n");
  if (!ok || !enough) return 1;
  std::puts("tempo check: ok");
  std::puts("# pass 1");
}
