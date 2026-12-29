#pragma once

#include "player.h"
#include "subtitle_text.h"
#include "../../backend/api/film.h"

namespace subtitles {
struct Source {
  uint64_t session = 0;
  uint32_t film = 0;
  decltype(&lalia_film_subtitles) lookup = nullptr;
  std::shared_ptr<const Fonts> fonts;
};

struct Choice {
  int number = 0;
  int width = 0, height = 0;
  int size = 100;
  int64_t serial = 0;
  int lift = 0;
};

// The demuxer finds pads before preroll. After that all calls are on
// the player's context, including delivery of previously drawn pictures.
class Layer {
 public:
  Layer();
  ~Layer();
  Layer(const Layer&) = delete;
  Layer& operator=(const Layer&) = delete;

  void found(GstPad* pad, GstCaps* caps);
  bool any() const;
  void start(GstBus* bus, Source source, int64_t duration, PlayerReply reply);
  bool choose(Choice choice, PlayerScreen& screen);
  void picture(GstClockTime time, bool jump, PlayerScreen& screen);
  void deliver(PlayerScreen& screen, PlayerSystem& system, int64_t player);
  void close();

 private:
  struct State;
  std::shared_ptr<State> state;
  std::vector<std::shared_ptr<GstPad>> pads;
  PlayerReply listing;
};
}  // namespace subtitles
