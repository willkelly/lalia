#include "app_sound.h"

#include <glib.h>
#include <pulse/pulseaudio.h>
#include <unistd.h>

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <functional>
#include <map>
#include <memory>
#include <system_error>
#include <utility>

#include "bell.h"
#include "recording.h"

#ifdef LALIA_VOICE_CHECK
// Where a stream can end while its recording opens. False: it is refused.
bool check_opening(pa_context* context, uint32_t input, const char* when);
#else
static bool check_opening(pa_context*, uint32_t, const char*) { return true; }
#endif

namespace {
constexpr pa_sample_spec format{PA_SAMPLE_FLOAT32NE, 48000, 2};
using Pair = float[2];
constexpr size_t block = 480;

std::string text(pa_proplist* list, const char* key) {
  const char* value = list ? pa_proplist_gets(list, key) : nullptr;
  return value ? value : "";
}

std::string own_program() {
  g_autofree gchar* path = g_file_read_link("/proc/self/exe", nullptr);
  return path ? path : "";
}

std::string program_of(guint64 process) {
  const std::string link = "/proc/" + std::to_string(process) + "/exe";
  g_autofree gchar* path = g_file_read_link(link.c_str(), nullptr);
  if (!path) return "";
  // An update has replaced the file while the program runs.
  if (g_str_has_suffix(path, " (deleted)")) *g_strrstr(path, " (deleted)") = 0;
  return path;
}

guint64 parent_of(guint64 process) {
  const std::string stat = "/proc/" + std::to_string(process) + "/stat";
  g_autofree gchar* line = nullptr;
  if (!g_file_get_contents(stat.c_str(), &line, nullptr, nullptr)) return 0;
  // Behind the name, which can hold anything.
  const char* end = g_strrstr(line, ")");
  char state;
  unsigned parent;
  return end && std::sscanf(end, ") %c %u", &state, &parent) == 2 ? parent : 0;
}

// The process that told the server this number and this program, or 0. One in a
// box of its own tells the number that it has in there, and the kernel knows
// which one that is out here. Two boxes can have the same number, so more than
// one that fits is none.
guint64 process_of(const std::string& number, const std::string& program) {
  if (number.empty() || program.empty()) return 0;
  g_autoptr(GDir) all = g_dir_open("/proc", 0, nullptr);
  guint64 found = 0;
  while (const gchar* name = all ? g_dir_read_name(all) : nullptr) {
    const auto process = g_ascii_strtoull(name, nullptr, 10);
    if (process == 0) continue;
    const std::string path = "/proc/" + std::string(name) + "/status";
    g_autofree gchar* status = nullptr;
    if (!g_file_get_contents(path.c_str(), &status, nullptr, nullptr)) continue;
    // From outside to inside.
    const char* line = std::strstr(status, "\nNSpid:");
    if (!line) continue;
    const std::string numbers(line + 1, std::strcspn(line + 1, "\n"));
    if (numbers.substr(numbers.find_last_of(" \t") + 1) != number) continue;
    g_autofree gchar* file = g_path_get_basename(program_of(process).c_str());
    if (program != file) continue;
    if (found) return 0;
    found = process;
  }
  return found;
}

// The process that has the window, or one that this same program has started, as
// browsers do. What another program started is not surely behind that window: a
// terminal starts anything.
bool belongs(guint64 process, guint64 window) {
  const auto program = program_of(window);
  for (int depth = 0; process > 1 && depth < 64; ++depth) {
    if (process == window) return true;
    if (program.empty() || program_of(process) != program) return false;
    process = parent_of(process);
  }
  return false;
}

// Why a stream is kept out, or null. Any Lalia that runs counts, and what it
// started, but not a browser that it opened for a link: that is no child of it.
// A second one can lie in another folder, in another version, so its file name
// counts, which the system knows. The server has the number of the process from
// the app. Without one nobody can say whose it is, so it counts as Lalia: the
// voices of friends must not go out.
const char* kept_out(const std::string& process, const std::string& program) {
  static const std::string own = own_program();
  // One in a box of its own is known only by what it tells.
  if (g_str_has_prefix(program.c_str(), "lalia")) return "calls itself Lalia";
  auto id = g_ascii_strtoull(process.c_str(), nullptr, 10);
  if (id == 0) return "names no process";
  // An app in a box of its own has other numbers, which this system may not
  // have. It is no Lalia then.
  for (int depth = 0; id > 1 && depth < 64; ++depth) {
    const char* why = depth ? "started by a Lalia" : "is a Lalia";
    if (id == static_cast<guint64>(getpid())) return why;
    const std::string folder = "/proc/" + std::to_string(id);
    g_autofree gchar* path =
        g_file_read_link((folder + "/exe").c_str(), nullptr);
    if (path) {
      g_autofree gchar* file = g_path_get_basename(path);
      if (own == path || g_str_has_prefix(file, "lalia")) return why;
    }
    id = parent_of(id);
  }
  return nullptr;
}

struct Client {
  std::string name, program, process;
};

struct Input {
  SoundApp app;
  uint32_t sink;
  bool paused;
  // As the app tells it.
  std::string process;
  bool operator==(const Input& other) const {
    return app == other.app && sink == other.sink && paused == other.paused;
  }
};
using Inputs = std::map<uint32_t, Input>;

// All that the server plays. A look asks three questions, and the last one
// decides what is there.
class Look {
 public:
  using Done = std::function<void()>;
  Look(pa_context* context, Done done)
      : context_(context), done_(std::move(done)) {}

  // Never two at once. The number of the look that will know what is true
  // from now on.
  uint64_t ask() {
    if (runs_) {
      again_ = true;
      return started_ + 1;
    }
    runs_ = true;
    ++started_;
    clients_.clear();
    monitors_.clear();
    inputs_.clear();
    failed_ = !issued(pa_context_get_client_info_list(context_, client, this)) ||
              !issued(pa_context_get_sink_info_list(context_, sink, this)) ||
              !issued(pa_context_get_sink_input_info_list(context_, input, this));
    return started_;
  }

  bool failed() const { return failed_; }
  uint64_t number() const { return started_; }
  // Those of no Lalia.
  const Inputs& inputs() const { return inputs_; }
  std::string monitor(uint32_t sink) const {
    const auto found = monitors_.find(sink);
    return found == monitors_.end() ? "" : found->second;
  }

 private:
  static bool issued(pa_operation* op) {
    if (op) pa_operation_unref(op);
    return op != nullptr;
  }

  static void client(pa_context*, const pa_client_info* info, int end,
                     void* data) {
    auto& self = *static_cast<Look*>(data);
    if (end < 0) self.failed_ = true;
    if (end || !info) return;
    auto name = text(info->proplist, PA_PROP_APPLICATION_NAME);
    if (name.empty() && info->name) name = info->name;
    self.clients_[info->index] = {
        name, text(info->proplist, PA_PROP_APPLICATION_PROCESS_BINARY),
        text(info->proplist, PA_PROP_APPLICATION_PROCESS_ID)};
  }

  static void sink(pa_context*, const pa_sink_info* info, int end, void* data) {
    auto& self = *static_cast<Look*>(data);
    if (end < 0) self.failed_ = true;
    if (!end && info && info->monitor_source_name)
      self.monitors_[info->index] = info->monitor_source_name;
  }

  static void input(pa_context*, const pa_sink_input_info* info, int end,
                    void* data) {
    auto& self = *static_cast<Look*>(data);
    if (end) return self.finish(end < 0);
    if (!info) return;
    Client from{text(info->proplist, PA_PROP_APPLICATION_NAME),
                text(info->proplist, PA_PROP_APPLICATION_PROCESS_BINARY),
                text(info->proplist, PA_PROP_APPLICATION_PROCESS_ID)};
    const auto found = self.clients_.find(info->client);
    if (found != self.clients_.end()) {
      const auto& client = found->second;
      if (from.name.empty()) from.name = client.name;
      if (from.program.empty()) from.program = client.program;
      if (from.process.empty()) from.process = client.process;
    }
    if (from.name.empty()) from.name = from.program;
    if (const char* why = kept_out(from.process, from.program)) {
      g_debug("stream %u of %s, process %s, is not shared: %s", info->index,
              from.program.c_str(), from.process.c_str(), why);
      return;
    }
    self.inputs_[info->index] = {
        {from.name, from.program}, info->sink, info->corked != 0,
        from.process};
  }

  void finish(bool failed) {
    failed_ |= failed;
    runs_ = false;
    done_();
    if (std::exchange(again_, false)) ask();
  }

  pa_context* context_;
  Done done_;
  bool runs_ = false, again_ = false, failed_ = false;
  uint64_t started_ = 0;
  std::map<uint32_t, Client> clients_;
  std::map<uint32_t, std::string> monitors_;
  Inputs inputs_;
};

// A connection of its own. It never starts a server.
class Server {
 public:
  Server() : loop_(pa_mainloop_new()) {
    if (!loop_) return;
    context_ = pa_context_new(pa_mainloop_get_api(loop_), "Lalia");
    if (context_ && pa_context_connect(context_, nullptr,
                                       PA_CONTEXT_NOAUTOSPAWN, nullptr) < 0) {
      pa_context_unref(context_);
      context_ = nullptr;
    }
  }
  ~Server() {
    if (context_) {
      pa_context_disconnect(context_);
      pa_context_unref(context_);
    }
    if (loop_) pa_mainloop_free(loop_);
  }
  Server(const Server&) = delete;
  Server& operator=(const Server&) = delete;

  pa_context* context() const { return context_; }
  pa_mainloop* loop() const { return loop_; }
  bool good() const {
    return context_ && PA_CONTEXT_IS_GOOD(pa_context_get_state(context_));
  }
  bool ready() const {
    return context_ && pa_context_get_state(context_) == PA_CONTEXT_READY;
  }

 private:
  pa_mainloop* loop_;
  pa_context* context_ = nullptr;
};

// The recording of one stream.
struct Tap {
  Input from;
  pa_stream* stream = nullptr;
  // The look that has to find the stream after the recording was ready.
  uint64_t check = 0;
  bool runs = false;
  // It is opened again if it ran, or else when the stream has changed.
  bool lost = false;

  explicit Tap(Input input) : from(std::move(input)) {}
  ~Tap() { close(); }
  Tap(const Tap&) = delete;
  Tap& operator=(const Tap&) = delete;

  void close() {
    if (!stream) return;
    pa_stream_set_moved_callback(stream, nullptr, nullptr);
    pa_stream_disconnect(stream);
    pa_stream_unref(stream);
    stream = nullptr;
  }

  static void moved(pa_stream*, void* data) {
    // It must hear this stream or nothing.
    static_cast<Tap*>(data)->lost = true;
  }

  // PipeWire gives the sound of the whole speaker, with the voices of my
  // friends, if the stream is no longer there. So it opens paused, it may not
  // be sent anywhere else, and it runs only after a look that found the
  // stream when the recording was ready.
  bool open(pa_context* context, uint32_t input, const std::string& monitor) {
    pa_proplist* list = pa_proplist_new();
    pa_proplist_sets(list, "node.dont-fallback", "true");
    pa_proplist_sets(list, "node.dont-reconnect", "true");
    stream = pa_stream_new_with_proplist(context, "Shared app", &format,
                                         nullptr, list);
    pa_proplist_free(list);
    if (!stream || pa_stream_set_monitor_stream(stream, input) < 0)
      return false;
    pa_stream_set_moved_callback(stream, moved, this);
    const pa_buffer_attr attr{UINT32_MAX, UINT32_MAX, UINT32_MAX, UINT32_MAX,
                              block * sizeof(Pair)};
    return pa_stream_connect_record(
               stream, monitor.c_str(), &attr,
               static_cast<pa_stream_flags_t>(PA_STREAM_ADJUST_LATENCY |
                                              PA_STREAM_DONT_MOVE |
                                              PA_STREAM_START_CORKED)) >= 0;
  }

  bool failed() const {
    return lost || !stream || !PA_STREAM_IS_GOOD(pa_stream_get_state(stream));
  }
  bool ready() const { return pa_stream_get_state(stream) == PA_STREAM_READY; }
};

class Recording {
 public:
  Recording(const LaliaLine& line, uint64_t number, const SoundApp& app)
      : app_(app),
        line_(line),
        sound_(lalia_recording_create(&line_, number)),
        look_(server_.context(), [this] { settle(); }) {
    const auto wake = [](void* data) { static_cast<Bell*>(data)->ring(); };
    line_.wakes(line_.end, wake, &bell_);
  }
  ~Recording() {
    line_.wakes(line_.end, nullptr, nullptr);
    taps_.clear();
    lalia_recording_destroy(sound_);
  }

  void run() {
    if (!sound_ || !server_.context() || bell_.file() < 0) return;
    auto* api = pa_mainloop_get_api(server_.loop());
    if (!api->io_new(
            api, bell_.file(), PA_IO_EVENT_INPUT,
            [](pa_mainloop_api*, pa_io_event*, int, pa_io_event_flags_t,
               void* data) {
              auto& self = *static_cast<Recording*>(data);
              self.bell_.hear();
              // The core never writes here. Either it ended the line or
              // there may be room for the last pending packet.
              uint8_t none;
              if (self.line_.read(self.line_.end, &none, 1) >= 0 ||
                  !lalia_recording_pump(self.sound_))
                self.good_ = false;
            },
            this))
      return;
    bool begun = false;
    while (good_ && server_.good() && !look_.failed()) {
      if (server_.ready() && !std::exchange(begun, true) && !begin()) break;
      for (auto& [input, tap] : taps_) follow(input, *tap);
      if (good_ && pa_mainloop_iterate(server_.loop(), 1, nullptr) < 0) break;
    }
  }

 private:
  bool begin() {
    pa_context_set_subscribe_callback(
        server_.context(),
        [](pa_context*, pa_subscription_event_type_t, uint32_t, void* data) {
          static_cast<Recording*>(data)->look_.ask();
        },
        this);
    // PipeWire does not always tell of a stream when it has reached another
    // speaker, but it tells of the speakers.
    auto* op = pa_context_subscribe(
        server_.context(),
        static_cast<pa_subscription_mask_t>(PA_SUBSCRIPTION_MASK_SINK_INPUT |
                                            PA_SUBSCRIPTION_MASK_SINK),
        nullptr, nullptr);
    if (op) pa_operation_unref(op);
    look_.ask();
    return op != nullptr;
  }

  void follow(uint32_t input, Tap& tap) {
    if (!tap.stream) return;
    if (tap.failed()) {
      tap.close();
      tap.lost = true;
      rest(input);
      // It may only have moved to another speaker.
      look_.ask();
      return;
    }
    if (!tap.ready()) return;
    if (!tap.check) {
      check_opening(server_.context(), input, "ready");
      tap.check = look_.ask();
    }
    if (tap.runs) read(input, tap);
  }

  // After each look.
  void settle() {
    if (look_.failed()) return;
    Inputs now;
    for (const auto& [input, info] : look_.inputs())
      if (app_.all() || info.app == app_) now.emplace(input, info);
    for (auto it = taps_.begin(); it != taps_.end();) {
      const auto found = now.find(it->first);
      // A new pause is no new stream.
      // One between two speakers keeps its recording until it is there.
      const bool same =
          found != now.end() &&
          (found->second.sink == it->second->from.sink ||
           look_.monitor(found->second.sink).empty());
      const auto& tap = *it->second;
      if (same &&
          !(tap.lost && (tap.runs || !(found->second == tap.from)))) {
        ++it;
        continue;
      }
      rest(it->first);
      it = taps_.erase(it);
    }
    for (const auto& [input, info] : now) {
      const auto monitor = look_.monitor(info.sink);
      const auto found = taps_.find(input);
      // PipeWire 1.4 cannot open the recording of a paused stream. One that
      // runs stays, and has the first sound after the pause.
      if (monitor.empty() || (found == taps_.end() && info.paused)) continue;
      auto& tap = taps_[input];
      if (!tap) {
        tap = std::make_unique<Tap>(info);
        tap->lost = !check_opening(server_.context(), input, "before") ||
                    !tap->open(server_.context(), input, monitor);
        if (tap->lost) tap->close();
        continue;
      }
      if (info.paused && !tap->from.paused) rest(input);
      tap->from.paused = info.paused;
      if (!tap->runs && !tap->failed() && tap->check &&
          tap->check <= look_.number()) {
        check_opening(server_.context(), input, "sure");
        auto* op = pa_stream_cork(tap->stream, 0, nullptr, nullptr);
        if (op) pa_operation_unref(op);
        tap->runs = op != nullptr;
      }
    }
    bool plays = false;
    for (const auto& item : taps_)
      plays |= !item.second->from.paused && !item.second->lost;
    if (std::exchange(plays_, plays) != plays)
      good_ = good_ && lalia_recording_plays(sound_, plays_);
  }

  void read(uint32_t input, Tap& tap) {
    const void* data;
    size_t size;
    static const Pair silence[block]{};
    while (good_ && pa_stream_readable_size(tap.stream) > 0) {
      if (pa_stream_peek(tap.stream, &data, &size) < 0) {
        tap.lost = true;
        return;
      }
      if (!size) return;
      const auto* sound = static_cast<const Pair*>(data);
      // Without data it is a hole.
      for (size_t left = size / sizeof(Pair); good_ && left > 0;) {
        const size_t count = sound ? left : std::min(left, block);
        good_ = lalia_recording_hear(sound_, input, sound ? sound : silence,
                                     count, g_get_monotonic_time());
        left -= count;
      }
      pa_stream_drop(tap.stream);
    }
  }

  void rest(uint32_t input) {
    good_ = good_ && lalia_recording_rest(sound_, input, g_get_monotonic_time());
  }

  const SoundApp app_;
  const LaliaLine line_;
  Bell bell_;
  Server server_;
  LaliaRecording* sound_;
  Look look_;
  std::map<uint32_t, std::unique_ptr<Tap>> taps_;
  bool plays_ = false;
  bool good_ = true;
};
}  // namespace

std::optional<std::vector<ListedApp>> sound_apps(uint32_t window) {
  Server server;
  bool done = false;
  Look look(server.context(), [&] { done = true; });
  bool begun = false;
  while (server.good() && !done && !look.failed()) {
    if (server.ready() && !std::exchange(begun, true)) look.ask();
    if (pa_mainloop_iterate(server.loop(), 1, nullptr) < 0) break;
  }
  if (!done || look.failed()) return std::nullopt;
  struct Found {
    bool plays = false, window = false;
  };
  std::map<SoundApp, Found> found;
  for (const auto& [_, input] : look.inputs())
    // Without a name nobody could choose it.
    if (!input.app.all()) {
      auto& app = found[input.app];
      app.plays |= !input.paused;
      app.window |= window &&
          belongs(process_of(input.process, input.app.program), window);
    }
  std::vector<ListedApp> apps;
  for (const auto& [app, it] : found)
    apps.push_back({app, it.plays, it.window});
  std::stable_partition(apps.begin(), apps.end(),
                        [](const ListedApp& it) { return it.plays; });
  return apps;
}

void record_app(const LaliaLine& line, uint64_t number, const SoundApp& app) {
  Recording(line, number, app).run();
}

void AppRecorder::start(const LaliaLine& line, uint64_t number, SoundApp app) {
  finish();
  line_ = line;
  try {
    thread_ = std::thread([line, number, app = std::move(app)] {
      record_app(line, number, app);
      // The core learns of it now, and not when the next one starts.
      line.stop(line.end);
    });
  } catch (const std::system_error&) {
    finish();
  }
}

void AppRecorder::finish() {
  if (!line_) return;
  line_->stop(line_->end);
  if (thread_.joinable()) thread_.join();
  line_->drop(line_->end);
  line_.reset();
}
