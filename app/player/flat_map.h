#pragma once

#include <cstdint>
#include <cstring>
#include <optional>
#include <string>
#include <vector>

#include "player.h"

// A PlayerMap in Flutter's standard message codec, on systems that are all
// little endian. Values inside other values are not supported.
class FlatMap {
 public:
  static std::vector<uint8_t> write(const PlayerMap& map) {
    std::vector<uint8_t> out{kMap};
    size(out, map.size());
    for (const auto& [name, value] : map) {
      text(out, name);
      if (const auto* flag = std::get_if<bool>(&value)) {
        out.push_back(*flag ? kTrue : kFalse);
      } else if (const auto* number = std::get_if<int64_t>(&value)) {
        out.push_back(kInt64);
        raw(out, *number);
      } else if (const auto* words = std::get_if<std::string>(&value)) {
        text(out, *words);
      } else {
        out.push_back(kNull);
      }
    }
    return out;
  }

  // Nothing if it is not such a map.
  static std::optional<PlayerMap> read(const uint8_t* bytes, size_t size) {
    FlatMap in{bytes, bytes + size};
    PlayerMap map;
    if (in.byte() != kMap) return {};
    for (auto left = in.size(); in.good_ && left > 0; --left) {
      if (in.byte() != kText) return {};
      const auto name = in.text();
      auto& value = map[name];
      switch (in.byte()) {
        case kNull:
          break;
        case kTrue:
          value = true;
          break;
        case kFalse:
          value = false;
          break;
        case kInt32:
          value = int64_t(in.raw<int32_t>());
          break;
        case kInt64:
          value = in.raw<int64_t>();
          break;
        case kText:
          value = in.text();
          break;
        default:
          return {};
      }
    }
    if (!in.good_ || in.at_ != in.end_) return {};
    return map;
  }

 private:
  enum : uint8_t {
    kNull = 0,
    kTrue = 1,
    kFalse = 2,
    kInt32 = 3,
    kInt64 = 4,
    kText = 7,
    kMap = 13,
    kNothing = 0xff,
  };

  FlatMap(const uint8_t* at, const uint8_t* end) : at_(at), end_(end) {}

  template <typename T>
  static void raw(std::vector<uint8_t>& out, T value) {
    const auto old = out.size();
    out.resize(old + sizeof(T));
    std::memcpy(out.data() + old, &value, sizeof(T));
  }
  static void size(std::vector<uint8_t>& out, size_t size) {
    if (size < 254) return out.push_back(uint8_t(size));
    out.push_back(255);
    raw(out, uint32_t(size));
  }
  static void text(std::vector<uint8_t>& out, const std::string& text) {
    out.push_back(kText);
    size(out, text.size());
    out.insert(out.end(), text.begin(), text.end());
  }

  template <typename T>
  T raw() {
    T value{};
    if (size_t(end_ - at_) < sizeof(T)) {
      good_ = false;
      at_ = end_;
      return value;
    }
    std::memcpy(&value, at_, sizeof(T));
    at_ += sizeof(T);
    return value;
  }
  uint8_t byte() { return at_ == end_ ? (good_ = false, kNothing) : *at_++; }
  size_t size() {
    const auto first = byte();
    return first == 254 ? raw<uint16_t>() : first == 255 ? raw<uint32_t>() : first;
  }
  std::string text() {
    const auto length = size();
    if (size_t(end_ - at_) < length) {
      good_ = false;
      return {};
    }
    const std::string text(reinterpret_cast<const char*>(at_), length);
    at_ += length;
    return text;
  }

  const uint8_t* at_;
  const uint8_t* end_;
  bool good_ = true;
};
