#pragma once

#include <algorithm>
#include <array>
#include <charconv>
#include <cstdint>
#include <cstring>
#include <string>
#include <string_view>

namespace subtitles::disc {
// Check dimensions and lengths before handing any packet to libavcodec.
// Coordinates are on the disc's canvas, before pixel-aspect correction.
struct Size {
  int width = 0, height = 0;

  bool fits(int w, int h) const {
    return w > 0 && h > 0 && w <= width && h <= height;
  }
  bool accepts(Size canvas) const {
    return Size{4096, 4096}.fits(canvas.width, canvas.height) &&
        (Size{3840, 2160}.fits(canvas.width, canvas.height) ||
         fits(canvas.width, canvas.height));
  }
};

using Bytes = std::string_view;
inline int byte(Bytes data, size_t i) {
  return static_cast<unsigned char>(data[i]);
}
inline int word(Bytes data, size_t i) {
  return (byte(data, i) << 8) | byte(data, i + 1);
}

// Matroska gives us the DVD index header. Only the canvas and a list
// of sixteen RGB colours can reach the decoder. Never accept paths.
struct Dvd {
  Size canvas;
  std::string palette;
  bool stop = false;

  bool read(Bytes header, Size film) {
    canvas = film;
    bool sized = false;
    while (!header.empty()) {
      auto line = header.substr(0, header.find_first_of("\r\n"));
      header.remove_prefix(std::min(header.size(), line.size() + 1));
      if (line.substr(0, 5) == "size:") {
        if (sized) return false;
        sized = true;
        line.remove_prefix(5);
        if (!number(line, canvas.width) || line.empty() || line.front() != 'x')
          return false;
        line.remove_prefix(1);
        if (!number(line, canvas.height) || !film.accepts(canvas)) return false;
        trim(line);
        if (!line.empty()) return false;
      } else if (line.substr(0, 8) == "palette:") {
        line.remove_prefix(8);
        if (!palette.empty()) return false;
        for (int i = 0; i < 16; ++i) {
          trim(line);
          if (line.size() < 6 || line.find_first_not_of("0123456789ABCDEFabcdef") < 6)
            return false;
          palette.append(line.substr(0, 6));
          line.remove_prefix(6);
          trim(line);
          if (i < 15) {
            if (line.empty() || line.front() != ',') return false;
            line.remove_prefix(1);
            palette += ',';
          }
        }
        if (!line.empty()) return false;
      }
    }
    return film.accepts(canvas);
  }

  // Standard DVD SPU: two RLE fields, then dated command lists.
  // The last list points to itself. A missing stop means the next packet
  // replaces this one. Discard any padding beyond the declared length.
  bool prepare(Bytes packet, std::string& data) {
    if (packet.size() < 10) return false;
    const size_t length = word(packet, 0);
    if (length < 10 || length > packet.size()) return false;
    data.assign(packet.data(), length);
    const size_t first = word(data, 2);
    if (first <= 4) return false;
    bool image = false;
    stop = false;
    for (size_t pos = first; pos + 4 < data.size();) {
      const size_t next = word(data, pos + 2);
      if (next < pos || next > data.size()) return false;
      const auto end = next == pos ? data.size() : next;
      size_t i = pos + 4, out = i;
      bool area = false;
      while (i < end && byte(data, i) != 0xff) {
        const auto command = i;
        switch (byte(data, i++)) {
          case 0: case 1: break;
          case 2: stop = true; break;
          case 3: case 4: i += 2; break;
          case 5: {
            if (i + 6 > end || area) return false;
            const int x = word(data, i) >> 4, y = word(data, i + 3) >> 4;
            const int right = word(data, i + 1) & 4095;
            const int bottom = word(data, i + 4) & 4095;
            if (x > right || y >= bottom || !canvas.fits(right + 1, bottom + 1))
              return false;
            area = true;
            i += 6;
            break;
          }
          case 6:
            if (!area || image || i + 4 > end) return false;
            for (auto offset : {word(data, i), word(data, i + 2)})
              if (offset < 4 || size_t(offset) >= first) return false;
            image = true;
            i += 4;
            break;
          case 7: {
            // FFmpeg stops reading the list at CHG_COLCON. Skip just
            // this field (length includes its own two bytes), keeping
            // later commands and the offsets of all lists and pixels.
            if (i + 2 > end) return false;
            const size_t size = word(data, i);
            if (size < 2 || size > end - i) return false;
            i += size;
            continue;
          }
          default: return false;
        }
        if (i >= end) return false;
        if (out != command)
          memmove(data.data() + out, data.data() + command, i - command);
        out += i - command;
      }
      if (i >= end) return false;
      data[out] = char(0xff);
      if (pos == next) return image;
      pos = next;
    }
    return false;
  }

 private:
  static void trim(Bytes& line) {
    line.remove_prefix(std::min(line.size(), line.find_first_not_of(" \t")));
  }
  static bool number(Bytes& line, int& value) {
    trim(line);
    auto n = std::from_chars(line.data(), line.data() + line.size(), value);
    if (n.ec != std::errc{}) return false;
    line.remove_prefix(n.ptr - line.data());
    return true;
  }
};

// A presentation, its palette and object fragments, then END. Across
// display sets a palette update can reuse the previous objects. Match
// the decoder's limits: eight palettes, 64 objects and two on screen.
struct Pgs {
  Size canvas;
  struct Reference {
    int id, x, y;
    int left, top, width, height;
  };
  std::array<Reference, 2> refs{};
  int count = 0;
  bool pending = false, acquisition = false;

  bool valid(Bytes packet, Size film) {
    if (packet.empty()) return false;
    acquisition = false;
    const auto first = packet.data();
    while (!packet.empty()) {
      if (packet.size() < 3) return false;
      const bool start = packet.data() == first;
      const int kind = byte(packet, 0);
      const size_t length = word(packet, 1);
      packet.remove_prefix(3);
      if (length > packet.size()) return false;
      const auto data = packet.substr(0, length);
      packet.remove_prefix(length);
      if (kind == 0x16) {
        if (!start || !presentation(data, film)) return false;
        pending = true;
      } else if (!pending) {
        return false;
      } else if (kind == 0x14) {
        if (length < 2 || length > 2 + 256 * 5 || (length - 2) % 5 ||
            byte(data, 0) >= 8) return false;
        palettes[byte(data, 0)] = true;
      } else if (kind == 0x15) {
        if (!object(data)) return false;
      } else if (kind == 0x80) {
        if (length || !packet.empty() || !complete()) return false;
        pending = false;
      } else if (kind != 0x17) {
        return false;
      }
    }
    return true;
  }

 private:
  struct Object {
    int id = -1, version = 0, remaining = 0, reserved = 0;
    Size size;
  };
  std::array<Object, 64> objects{};
  std::array<bool, 8> palettes{};
  int palette = 0, reserved = 0;

  bool presentation(Bytes data, Size film) {
    if (data.size() < 11) return false;
    const int state = byte(data, 7);
    if (state == 0x80 || state == 0x40) {
      *this = {};
      acquisition = true;
    } else if (state || pending || !canvas.width) {
      return false;
    }
    canvas = {word(data, 0), word(data, 2)};
    count = byte(data, 10);
    palette = byte(data, 9);
    if (!film.accepts(canvas) || count > 2 || palette >= 8) return false;
    data.remove_prefix(11);
    for (int i = 0; i < count; ++i) {
      if (data.size() < 8) return false;
      auto& r = refs[i];
      r = {word(data, 0), word(data, 4), word(data, 6), 0, 0, 0, 0};
      const bool crop = byte(data, 3) & 0x80;
      data.remove_prefix(8);
      if (crop) {
        if (data.size() < 8) return false;
        r.left = word(data, 0);
        r.top = word(data, 2);
        r.width = word(data, 4);
        r.height = word(data, 6);
        if (!r.width || !r.height) return false;
        data.remove_prefix(8);
      }
    }
    return data.empty();
  }

  Object* find(int id) {
    for (auto& item : objects)
      if (item.id == id) return &item;
    return nullptr;
  }

  bool object(Bytes data) {
    if (data.size() <= 4) return false;
    const int id = word(data, 0), version = byte(data, 2);
    const int flags = byte(data, 3);
    auto* item = find(id);
    data.remove_prefix(4);
    if (flags & 0x80) {
      if (data.size() <= 7) return false;
      if (!item) item = find(-1);
      if (!item || item->remaining) return false;
      item->id = id;
      item->version = version;
      item->size = {word(data, 3), word(data, 5)};
      item->remaining = (byte(data, 0) << 16) + word(data, 1) - 4;
      if (!canvas.fits(item->size.width, item->size.height) ||
          item->remaining <= 0) return false;
      // FFmpeg keeps each object's largest allocation for this epoch.
      if (item->remaining > item->reserved) {
        reserved += item->remaining - item->reserved;
        item->reserved = item->remaining;
        if (reserved > (16 << 20)) return false;
      }
      data.remove_prefix(7);
    }
    if (!item || item->version != version ||
        data.size() > size_t(item->remaining)) return false;
    item->remaining -= int(data.size());
    return bool(flags & 0x40) == (item->remaining == 0);
  }

  bool complete() {
    if (count && !palettes[palette]) return false;
    int left = canvas.width * canvas.height;
    for (int i = 0; i < count; ++i) {
      auto& r = refs[i];
      auto* item = find(r.id);
      if (!item || item->remaining) return false;
      if (!r.width) {
        r.width = item->size.width;
        r.height = item->size.height;
      }
      if (!item->size.fits(r.left + r.width, r.top + r.height) ||
          !canvas.fits(r.x + r.width, r.y + r.height)) return false;
      left -= item->size.width * item->size.height;
      if (left < 0) return false;
    }
    return true;
  }
};
}  // namespace subtitles::disc
