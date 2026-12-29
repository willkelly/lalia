#pragma once

#include <algorithm>
#include <deque>
#include <iterator>
#include <map>
#include <mutex>
#include <string_view>

#include "subtitle_text.h"

namespace subtitles {
// One per pad. matroskademux escapes plain text only until the first
// markup, even across a flushing seek. Indexed blocks are already raw.
class Markup {
 public:
  std::string original(std::string_view bytes) {
    // g_markup_escape_text always escapes literal '<', so even entities
    // before a tag in the first marked-up packet must be left alone.
    seen = seen || bytes.find('<') != std::string_view::npos;
    if (seen) return std::string(bytes);
    std::string result;
    result.reserve(bytes.size());
    while (!bytes.empty()) {
      if (bytes.front() == '&') {
        if (replace(bytes, "&amp;", '&', result) ||
            replace(bytes, "&lt;", '<', result) ||
            replace(bytes, "&gt;", '>', result) ||
            replace(bytes, "&apos;", '\'', result) ||
            replace(bytes, "&quot;", '"', result))
          continue;
      }
      result.push_back(bytes.front());
      bytes.remove_prefix(1);
    }
    return result;
  }

 private:
  bool seen = false;
  static bool replace(std::string_view& bytes, std::string_view entity,
                      char value, std::string& result) {
    if (bytes.substr(0, entity.size()) != entity) return false;
    result.push_back(value);
    bytes.remove_prefix(entity.size());
    return true;
  }
};

struct Packet {
  int track;
  uint64_t start, duration;
  std::string bytes;
};

// A single store for demuxed and indexed lines, including those waiting
// to be drawn. Hold its lock for one packet at a time, never for libass.
class Packets {
 public:
  static constexpr size_t limit = 16 << 20;
  static constexpr size_t maximum = 64 << 10;

  bool header(size_t size) {
    std::lock_guard lock(mutex);
    if (size > limit - total) return false;
    total += size;
    return true;
  }

  void protect(int number) {
    std::lock_guard lock(mutex);
    chosen = number;
  }

  bool add(Packet packet) {
    if (packet.bytes.empty() || packet.start == GST_CLOCK_TIME_NONE) return true;
    const auto size = packet.bytes.size();
    if (size > maximum) return false;
    // Destroy evicted tracks after unlocking.
    std::vector<Track> discarded;
    std::lock_guard lock(mutex);
    auto& track = tracks[packet.track];
    auto at = track.lines.find(packet.start);
    if (at != track.lines.end()) {
      auto duplicate = at->second.find(packet.bytes);
      if (duplicate != at->second.end()) {
        if (duplicate->second == GST_CLOCK_TIME_NONE &&
            packet.duration != GST_CLOCK_TIME_NONE) {
          duplicate->second = packet.duration;
          ++track.revision;
        }
        return true;
      }
    }
    while (size > limit - total || count >= 100000) {
      auto victim = tracks.end();
      for (auto it = tracks.begin(); it != tracks.end(); ++it)
        if (it->first != chosen && it->second.bytes &&
            (victim == tracks.end() || it->second.bytes > victim->second.bytes))
          victim = it;
      if (victim == tracks.end()) return packet.track != chosen;
      total -= victim->second.bytes;
      count -= victim->second.order.size();
      const auto revision = victim->second.revision + 1;
      discarded.push_back(std::move(victim->second));
      victim->second = {};
      victim->second.revision = revision;
      if (victim->first == packet.track) at = track.lines.end();
    }
    if (at == track.lines.end()) {
      at = track.lines.try_emplace(packet.start).first;
      // This start now supplies the end of an earlier open-ended line.
      if (at != track.lines.begin())
        for (const auto& item : std::prev(at)->second)
          if (item.second == GST_CLOCK_TIME_NONE) {
            ++track.revision;
            break;
          }
    }
    auto line = at->second.emplace(std::move(packet.bytes), packet.duration);
    track.order.emplace_back(packet.start, line.first);
    ++count;
    total += size;
    track.bytes += size;
    return true;
  }

  // From here on, only the drawing thread.
  void reset() { text.reset(); }
  bool rebuilt() const { return fresh; }

  Text* select(int number, Format format, const std::string& header,
               const Fonts& fonts, int64_t end_ms) {
    std::unique_lock lock(mutex);
    auto& track = tracks[number];
    const auto through = track.order.size();
    fresh = !text || selected != number || revision != track.revision;
    if (fresh) {
      selected = number;
      revision = track.revision;
      read = 0;
      lock.unlock();
      reset();
      text = Text::open(format, header, fonts);
      if (!text) return nullptr;
      lock.lock();
    }
    while (read < through && revision == track.revision) {
      auto [when, line] = track.order[read++];
      const auto start = int64_t(when / GST_MSECOND);
      if (start >= end_ms) continue;
      int64_t length = end_ms - start;
      if (line->second == GST_CLOCK_TIME_NONE) {
        auto next = track.lines.upper_bound(when);
        if (next != track.lines.end())
          length = std::min(length, int64_t(next->first / GST_MSECOND) - start);
      } else {
        length = std::min(length, int64_t(line->second / GST_MSECOND));
      }
      if (length <= 0) continue;
      auto bytes = line->first;
      lock.unlock();
      if (!text->add(bytes, start, length)) {
        reset();
        return nullptr;
      }
      lock.lock();
    }
    return text.get();
  }

 private:
  using Lines = std::map<std::string, uint64_t>;
  struct Track {
    std::map<uint64_t, Lines> lines;
    std::deque<std::pair<uint64_t, Lines::iterator>> order;
    size_t bytes = 0, revision = 0;
  };
  std::mutex mutex;
  std::map<int, Track> tracks;
  int chosen = 0;
  size_t count = 0, total = 0;
  bool fresh = false;
  size_t read = 0, revision = 0;
  int selected = 0;
  std::unique_ptr<Text> text;
};
}  // namespace subtitles
