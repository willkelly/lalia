#pragma once

#include "player.h"
#include "subtitle_text.h"
#include "../../backend/api/film.h"

namespace subtitles {
struct Source {
  uint64_t session = 0;
  uint32_t film = 0;
  decltype(&lalia_film_subtitles_through) lookup = nullptr;
  std::shared_ptr<const Fonts> fonts;
  int width = 0, height = 0;  // Film pixels before aspect correction.
  decltype(&lalia_subtitle_file) file = nullptr;
  decltype(&lalia_subtitle_dvd) dvd = nullptr;
};

struct Choice {
  int number = 0;
  int width = 0, height = 0;
  int size = 100;
  int64_t serial = 0;
  int lift = 0;
  uint32_t opening = 0, revision = 0;
  int offset_ms = 0;  // Positive means later.
  int stream = -1;  // VobSub substream 0..31, or -1 for text and pads.
  bool active() const { return number || opening; }
  GstClockTime at(GstClockTime picture) const;
};

// The demuxer finds pads before preroll. After that all calls are on
// the player's context, including delivery of previously drawn pictures.
// The default is a damaged desktop installation without the renderer.
class Overlay {
 public:
  virtual ~Overlay() = default;
  virtual void found(GstPad*, GstCaps*) {}
  virtual bool available(const Source&) const { return false; }
  virtual void start(GstBus*, Source, int64_t, PlayerReply reply) {
    reply(nullptr, {{"subtitles", int64_t(0)}, {"subtitle_texture", int64_t(-1)}});
  }
  virtual bool choose(Choice, PlayerScreen&) { return false; }
  virtual void picture(GstClockTime, bool, PlayerScreen&) {}
  virtual void deliver(PlayerScreen&, PlayerSystem&, int64_t) {}
  virtual void close() {}
};

class Layer final : public Overlay {
 public:
  Layer();
  ~Layer() override;
  Layer(const Layer&) = delete;
  Layer& operator=(const Layer&) = delete;

  void found(GstPad* pad, GstCaps* caps) override;
  bool available(const Source& source) const override;
  void start(GstBus* bus, Source source, int64_t duration, PlayerReply reply) override;
  bool choose(Choice choice, PlayerScreen& screen) override;
  void picture(GstClockTime time, bool jump, PlayerScreen& screen) override;
  void deliver(PlayerScreen& screen, PlayerSystem& system, int64_t player) override;
  void close() override;

 private:
  struct State;
  std::shared_ptr<State> state;
  std::vector<std::shared_ptr<GstPad>> pads;
  PlayerReply listing;
};
}  // namespace subtitles
