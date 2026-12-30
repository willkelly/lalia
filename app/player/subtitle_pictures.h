#pragma once

#include <algorithm>
#include <cstdint>
#include <iterator>
#include <list>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <utility>
#include <vector>

namespace subtitles {
// One per demuxed track, reset at SEGMENT; one more in each lookup.
// Equal times are common for the pieces of a PGS display set. Distinguish
// them by file order, including two pieces with exactly the same bytes.
struct PictureOrder {
  uint64_t time = UINT64_MAX;
  size_t number = 0;

  size_t next(uint64_t start) {
    if (time != start) {
      time = start;
      number = 0;
    }
    return number++;
  }
};

struct PicturePacket {
  uint64_t start;
  std::shared_ptr<const std::string> data;

  bool acquisition() const {
    const auto& bytes = *data;
    if (bytes.size() < 14 || bytes[0] != 0x16) return false;
    const auto state = static_cast<unsigned char>(bytes[10]);
    return state == 0x80 || state == 0x40;
  }
};

// The decoder consumes new packets as the film plays. Only a jump or
// a gap requires it to start over, with at most 16 packets including
// the acquisition. No decoder work or large copies under this lock.
class PicturePackets {
  using Data = std::shared_ptr<const std::string>;
  using Key = std::pair<uint64_t, size_t>;

 public:
  static constexpr size_t maximum = 4 << 20;
  static constexpr size_t per_track = 16 << 20;
  static constexpr size_t limit = 64 << 20;
  static constexpr size_t replay = 16;

  void protect(int number) {
    std::lock_guard lock(mutex);
    chosen = number;
  }

  void add(int number, uint64_t time, size_t part, std::string bytes,
           bool indexed = false) {
    if (time == UINT64_MAX) return;
    // An empty packet from the pad is damaged. An empty packet from the
    // index marks a gap: keep its position but let the pad supply the bytes.
    const bool gap = indexed && bytes.empty();
    if (bytes.size() > maximum) std::string{}.swap(bytes);
    Data data;
    if (!gap) data = std::make_shared<const std::string>(std::move(bytes));
    const auto size = data ? data->size() : 0;
    std::vector<Track> discarded;
    std::vector<Data> old;
    std::lock_guard lock(mutex);
    auto& track = tracks[number];
    const Key key{time, part};
    auto at = track.packets.lower_bound({time, 0});
    if (at != track.packets.end() && at->first.first == time) {
      // A lookup can start at the *second* acquisition at one time.
      // Its complete suffix supersedes the demuxer's numbering, even
      // when the demuxer's copy arrives later.
      auto it = track.packets.find(key);
      if (gap) {
        if (it != track.packets.end()) return;
      } else if (indexed && part == 0) {
        do {
          forget(track, at++, old);
        } while (at != track.packets.end() && at->first.first == time);
      } else if (it != track.packets.end()) {
        if (it->second.data || (!indexed && it->second.indexed)) return;
        forget(track, it, old);
      } else if (!indexed && at->second.indexed) {
        // The pad may continue a gap it just filled, but must not
        // extend an indexed suffix with its own numbering.
        if (!part) return;
        const auto previous = track.packets.find({time, part - 1});
        if (previous == track.packets.end() || !previous->second.data ||
            previous->second.indexed) return;
      }
    }
    while (size > limit - total || count >= 100000) {
      auto victim = tracks.end();
      for (auto it = tracks.begin(); it != tracks.end(); ++it) {
        if (it->first != chosen && !it->second.packets.empty() &&
            (victim == tracks.end() || it->second.bytes > victim->second.bytes))
          victim = it;
      }
      if (victim == tracks.end()) {
        if (number != chosen) return;
        break;
      }
      total -= victim->second.bytes;
      count -= victim->second.packets.size();
      discarded.push_back(std::move(victim->second));
      victim->second = {};
    }
    // Discard bytes in insertion order. Keep the position of each gap:
    // a recently looked-up acquisition can lie *before* a lost clear.
    // Count gaps too. Trim the timeline from its beginning so removing
    // a gap can never join two remaining pieces of a composition.
    if (count >= 100000) forget(track, track.packets.begin(), old);
    while (size > per_track - track.bytes)
      release(track, track.packets.at(track.saved.front()), old);
    if (key <= track.through) ++track.revision;
    auto saved = track.saved.end();
    if (data) saved = track.saved.insert(saved, key);
    track.packets.emplace(key, Item{std::move(data), saved, indexed && !gap});
    track.bytes += size;
    total += size;
    ++count;
  }

  struct Cursor {
    // Some packets are indexed but their acquisition is out of reach.
    // Do not revive an unrelated, older cached picture after this jump.
    uint64_t earliest = 0;
    size_t revision = 0;
    Key key{};
    std::weak_ptr<const std::string> last;
  };
  struct Batch {
    bool reset = false;
    std::vector<PicturePacket> packets;
    bool more = false;
  };

  Batch take(int number, uint64_t place, bool pgs, Cursor& cursor) {
    Batch batch;
    auto& packets = batch.packets;
    packets.reserve(replay);
    std::lock_guard lock(mutex);
    auto& track = tracks[number];
    auto end = track.packets.upper_bound({place, SIZE_MAX});
    // A late packet after the last one is still normal play. Only
    // insertion into a sequence already seen requires starting over.
    track.through = end == track.packets.begin() ? Key{} : std::prev(end)->first;
    if (cursor.revision == track.revision && cursor.key.first <= place) {
      auto at = track.packets.find(cursor.key);
      if (at != track.packets.end() && at->second.data &&
          at->second.data == cursor.last.lock()) {
        if (++at == end) return batch;
        if (pgs) {
          // Normal play may pass many updates between two video frames.
          // Continue the decoder in small batches. No jump limit here.
          for (; at != end && packets.size() < replay; ++at) {
            const auto& [key, item] = *at;
            if (!item.data || item.data->empty() ||
                (key.second && cursor.key != Key{key.first, key.second - 1})) {
              cursor.last.reset();
              return {true, {}, true};
            }
            packets.push_back({key.first, item.data});
            cursor.key = key;
            cursor.last = item.data;
          }
          batch.more = at != end;
          return batch;
        }
      }
    }
    while (end != track.packets.begin()) {
      const auto& [key, item] = *--end;
      if (key.first < cursor.earliest) break;
      const auto& data = item.data;
      if (packets.empty()) cursor = {cursor.earliest, track.revision, key, data};
      if (!data || data->empty() || packets.size() == replay) break;
      packets.push_back({key.first, data});
      if (!pgs || packets.back().acquisition()) {
        std::reverse(packets.begin(), packets.end());
        batch.reset = true;
        return batch;
      }
      if (key.second && (end == track.packets.begin() ||
          std::prev(end)->first != Key{key.first, key.second - 1})) break;
    }
    cursor.last.reset();
    return {true, {}};
  }

 private:
  struct Item {
    Data data;
    std::list<Key>::iterator saved;
    bool indexed;
  };
  struct Track {
    std::map<Key, Item> packets;
    std::list<Key> saved;
    size_t bytes = 0, revision = 0;
    Key through{};
  };
  void release(Track& track, Item& item, std::vector<Data>& old) {
    track.saved.erase(item.saved);
    total -= item.data->size();
    track.bytes -= item.data->size();
    old.push_back(std::move(item.data));
  }
  void forget(Track& track, std::map<Key, Item>::iterator it,
              std::vector<Data>& old) {
    if (it->second.data) release(track, it->second, old);
    --count;
    track.packets.erase(it);
  }
  std::mutex mutex;
  std::map<int, Track> tracks;
  size_t total = 0, count = 0;
  int chosen = 0;
};
}  // namespace subtitles
