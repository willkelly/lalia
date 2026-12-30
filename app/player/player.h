#pragma once

#include <gst/gst.h>

#include <functional>
#include <map>
#include <memory>
#include <string>
#include <variant>

class MediaBus;
namespace subtitles {
struct Source;
}
namespace video {
struct FilmFrames;
}

// Owned for one open. Only the streaming thread receives after the probe.
// A flush can send a cancellation while a receive waits. Closing interrupts
// either operation; the transport lives until the last pipeline user leaves.
class FilmStream {
 public:
  virtual ~FilmStream() = default;
  // Three transport headers, each after a four-byte arrival timestamp.
  static constexpr guint packet = 192;
  guint8 header[2 * packet + 8]{};
  guint32 header_size = sizeof(header);

  // Blu-ray transport packets have a four-byte arrival timestamp before
  // each sync byte. Require a valid adaptation-field control at every sync.
  static bool m2ts(const guint8* bytes, size_t size) {
    if (size < sizeof(header)) return false;
    for (size_t i = 4; i < sizeof(header); i += packet)
      if (bytes[i] != 0x47 || !(bytes[i + 3] & 0x30)) return false;
    return true;
  }

  // Read the header asynchronously. Return the source attached to the
  // player's context (owned by that context), or null on failure. Destroying
  // the source before completion cancels the callback.
  virtual GSource* probe(std::function<void(bool)> done) = 0;
  virtual bool request(guint64 offset, guint32 length) = 0;
  virtual bool receive_exact(guint8* out, guint32 length) = 0;
  virtual void interrupt() = 0;
};

// The player of films, the same on every system: what may be played, how it
// seeks and what it reports. It speaks the maps of `player_channel.dart`.
// Everything here belongs to one thread, whose GLib main loop is its
// thread-default context.
// Whatever a map may hold beside these is `monostate`.
using PlayerValue = std::variant<std::monostate, bool, int64_t, std::string>;
using PlayerMap = std::map<std::string, PlayerValue>;
// Null and the answer, or why it was refused. Then the answer may have the
// "format" that cannot be played or the number of a failed "sound" track.
using PlayerReply = std::function<void(const char* refused, PlayerMap answer)>;

// The pictures of one film in the window.
class PlayerScreen {
 public:
  virtual ~PlayerScreen() = default;
#ifdef __linux__
  // Set before the first picture. The texture can ask for software RGBA.
  std::shared_ptr<video::FilmFrames> frames;
#endif
  // The texture. Asked once.
  virtual int64_t id() = 0;
  // Borrowed raw video (RGBA on Windows, native decoder output elsewhere).
  // Null shows nothing. False if it cannot be shown.
  virtual bool show(GstSample* sample) = 0;
  // A separate transparent overlay. A late upload failure is delivered
  // to the opening and choice that submitted it, even while paused.
  virtual int64_t subtitle_id() { return -1; }
  virtual bool subtitle(GstSample*, std::function<void()>) { return false; }
  // For the checks: which picture is seen, and since when.
  virtual void evidence(PlayerMap&) {}
};

// What a system brings.
class PlayerSystem {
 public:
  virtual ~PlayerSystem() = default;
  // Null if there cannot be one. There are never more than two at once.
  virtual std::unique_ptr<PlayerScreen> screen() = 0;
  virtual bool tell(PlayerMap event) = 0;
  // While a film is open, the system says before it sleeps (`Players::sleep`).
  virtual void hold(bool on) = 0;
  // Null if it is gone.
  virtual std::unique_ptr<FilmStream> take(int64_t session, int64_t film) = 0;
  virtual void subtitle_source(subtitles::Source&) {}
};

struct Players;
// `system` lives longer.
std::unique_ptr<Players, void (*)(Players*)> make_players(
    PlayerSystem& system, std::shared_ptr<MediaBus> audio);
bool knows_method(const std::string& method);
void call_players(Players& players, const std::string& method,
                  const PlayerMap& args, PlayerReply reply);
// Nothing plays while nobody listens.
void listen_to_players(Players& players, bool on);
void sleep_players(Players& players);

// Once. Packaged plug-ins need the folder of the program.
bool init_player(const char* folder);
bool media_available();
