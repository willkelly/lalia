#pragma once

#include <cstdint>
#include <optional>
#include <string>
#include <thread>
#include <vector>

// An app as the sound server names it. Two that name themselves alike are one
// here, so all streams of a browser belong together.
struct SoundApp {
  std::string name;
  // The file name of the program.
  std::string program;
  // Without a name it stands for every app but Lalia, also for those that tell
  // the server no name. None is listed so.
  bool all() const { return name.empty(); }
  bool operator==(const SoundApp& other) const {
    return name == other.name && program == other.program;
  }
  bool operator<(const SoundApp& other) const {
    return name != other.name ? name < other.name : program < other.program;
  }
};

struct ListedApp {
  SoundApp app;
  // A browser keeps the streams of its paused pages.
  bool plays;
  // Surely the app of the window that was asked for.
  bool window;
};

// Every app that has a stream now, but no Lalia. Those that play come first.
// It waits for the server. Nothing: the server is not there. `window` is the
// process that has a window, or 0.
std::optional<std::vector<ListedApp>> sound_apps(uint32_t window = 0);

// Records all streams of this app, or of all apps, until the socket is closed,
// or the server ends. Never anything else: a stream that is not surely one of
// them is not heard, and no Lalia ever is. It has a connection and a thread of
// its own, so a change of my own speaker or microphone does not touch it.
void record_app(int socket, uint64_t number, const SoundApp& app);

// One recording at a time. The socket is its own from start() on.
class AppRecorder {
 public:
  AppRecorder() = default;
  ~AppRecorder() { finish(); }
  AppRecorder(const AppRecorder&) = delete;
  AppRecorder& operator=(const AppRecorder&) = delete;
  void start(int socket, uint64_t number, SoundApp app);
  // The recording ends as soon as it sees that. Nothing in it waits.
  void finish();

 private:
  int socket_ = -1;
  std::thread thread_;
};
