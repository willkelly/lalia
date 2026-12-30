// Link with library.cc, player.cc, tempo.cc, media_bus.cc and media_sink.cc,
// defining LALIA_PLAYER_LIBRARY_CHECK. No files, window, plugins or devices.
#ifndef LALIA_PLAYER_LIBRARY_CHECK
#error This fake core is only for the synthetic player check.
#endif

#include "library.h"

#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <mutex>
#include <thread>

#include "../linux/runner/media_bus.h"
#include "flat_map.h"
#include "stream_input.h"
#include "memory_film.h"

namespace {

void check(bool good, const char* what) {
  if (good) return;
  std::fprintf(stderr, "FAILED: %s\n", what);
  std::abort();
}

constexpr int64_t session = (int64_t{1} << 40) + 17;
std::mutex mutex;
std::condition_variable changed;
std::deque<PlayerMap> messages;
const auto window = std::this_thread::get_id();
std::thread::id control;

// A separate endpoint per film. A blocked receive can stay inside the
// callback even after the interrupt, until the check lets it return.
struct Film {
  bool taken = false;
  bool waiting = false;
  bool stopped = false;
  bool released = false;
  bool held = false;
  bool woke = false;
  bool cancelled = false;
  bool fail_request = false;
  bool fail_read = false;
  uint64_t offset = 0;
  uint32_t length = 0;
  int cancels = 0;

  void blocked() {
    std::unique_lock<std::mutex> lock(mutex);
    changed.wait(lock, [&] { return waiting || released; });
    check(waiting && !released, "the receive actually blocked");
  }

  void let_read_return() {
    std::unique_lock<std::mutex> lock(mutex);
    check(stopped && waiting && !released, "interrupt before returning the read");
    changed.wait(lock, [&] { return woke; });
    held = false;
    changed.notify_all();
  }

  void answer_cancel() {
    std::lock_guard<std::mutex> lock(mutex);
    check(cancels == 1 && cancelled && waiting && !stopped,
          "one cancellation, same film");
    held = false;
    changed.notify_all();
  }

  void wait_for_release() {
    std::unique_lock<std::mutex> lock(mutex);
    changed.wait(lock, [&] { return released; });
  }
};

Film films[10];

bool request(void* state, uint64_t offset, uint32_t length) {
  auto& film = *static_cast<Film*>(state);
  std::lock_guard<std::mutex> lock(mutex);
  check(!film.released && !film.stopped, "request on a live endpoint");
  if (film.fail_request) return false;
  if (!length) {
    check(!offset && film.waiting, "cancel a pending question");
    ++film.cancels;
    film.cancelled = true;
  } else {
    check(!film.length, "drain before asking again");
    film.offset = offset;
    film.length = length;
  }
  return true;
}

bool receive(void* state, uint8_t* out, uint32_t length) {
  auto& film = *static_cast<Film*>(state);
  std::unique_lock<std::mutex> lock(mutex);
  check(std::this_thread::get_id() != control &&
            std::this_thread::get_id() != window,
        "receive off both control threads");
  check(!film.waiting && !film.released && length == film.length,
        "one matching receive");
  film.waiting = true;
  changed.notify_all();
  changed.wait(lock, [&] { return !film.held || film.stopped; });
  if (film.stopped) {
    film.woke = true;
    changed.notify_all();
    changed.wait(lock, [&] { return !film.held; });
  }
  film.waiting = false;
  film.length = 0;
  if (film.stopped || film.fail_read) return false;
  std::memset(out, film.cancelled ? 0 : 42, length);
  film.cancelled = false;
  return true;
}

void interrupt(void* state) {
  std::lock_guard<std::mutex> lock(mutex);
  auto& film = *static_cast<Film*>(state);
  check(!film.stopped && !film.released, "one terminal interrupt");
  film.stopped = true;
  changed.notify_all();
}

void release(void* state) {
  std::lock_guard<std::mutex> lock(mutex);
  auto& film = *static_cast<Film*>(state);
  check(film.stopped && !film.waiting && !film.released,
        "release once after the final receive");
  film.released = true;
  changed.notify_all();
}

}  // namespace

extern "C" LaliaFilmStream lalia_take_film_stream(uint64_t owner,
                                                  uint32_t number) {
  std::lock_guard<std::mutex> lock(mutex);
  check(owner == session && number > 0 && number < 10, "session and film");
  auto& film = films[number];
  if (film.taken) return {};
  film.taken = true;
  if (number < 8) {
    if (control == std::thread::id{}) control = std::this_thread::get_id();
    check(control == std::this_thread::get_id() && control != window,
          "one control thread");
  }
  return {&film, request, receive, interrupt, release};
}

namespace {

bool post(const uint8_t* bytes, size_t size) {
  auto answer = FlatMap::read(bytes, size);
  std::lock_guard<std::mutex> lock(mutex);
  check(answer && std::this_thread::get_id() == control, "reply on control loop");
  messages.push_back(std::move(*answer));
  changed.notify_all();
  return true;
}

void call(const char* method, int64_t number, int64_t player,
          int64_t film = 0, int64_t size = 12) {
  auto bytes = FlatMap::write(
      {{"method", std::string(method)}, {"call", number}, {"player", player},
       {"revision", int64_t{0}}, {"session", session}, {"film", film},
       {"size", size}});
  lalia_player_call(bytes.data(), bytes.size());
}

void expect(int64_t number, const char* refused = nullptr) {
  std::unique_lock<std::mutex> lock(mutex);
  changed.wait(lock, [] { return !messages.empty(); });
  auto message = std::move(messages.front());
  messages.pop_front();
  check(message["call"] == PlayerValue(number), "ordered reply");
  if (refused)
    check(message["refused"] == PlayerValue(std::string(refused)), refused);
  else
    check(!message.count("refused"), "success");
}

void openings() {
  films[1].held = true;
  call("open", 1, 1, 1);
  films[1].blocked();
  call("open", 2, 2, 1);
  expect(2, "unreadable");  // Cannot take twice.
  call("close", 3, 1);
  expect(1, "closed");
  expect(3);
  films[1].let_read_return();
  films[1].wait_for_release();

  films[2].held = films[3].held = true;
  call("open", 4, 1, 2);
  call("open", 5, 2, 3);
  films[2].blocked();
  films[3].blocked();
  const auto sleep =
      FlatMap::write({{"method", std::string("sleep")}, {"call", int64_t{0}}});
  lalia_player_call(sleep.data(), sleep.size());
  call("open", 6, 1, 4, 11);
  expect(4, "asleep");
  expect(5, "asleep");
  expect(6, "unsupported");
  films[2].let_read_return();
  films[3].let_read_return();

  films[5].fail_request = true;
  films[6].fail_read = true;
  call("open", 7, 1, 5);
  expect(7, "unreadable");
  call("open", 8, 1, 6);
  expect(8, "unreadable");
  call("open", 9, 1, 7);
  expect(9, "unsupported");  // A complete but unknown header.
  call("close", 10, 1);
  expect(10);
  call("open", 11, 1, (int64_t{1} << 32) + 8);
  expect(11, "unreadable");
  for (int i = 2; i <= 7; ++i) films[i].wait_for_release();
  std::lock_guard<std::mutex> lock(mutex);
  check(messages.empty(), "no late replies");
}

void probe() {
  g_autoptr(GMainContext) context = g_main_context_new();
  g_main_context_push_thread_default(context);
  auto film = MemoryFilm::take(lalia_take_film_stream, session, 9);
  bool answered = false;
  auto* source = film->probe([&](bool ok) {
    check(ok && !answered && g_main_context_is_owner(context), "probe callback");
    for (auto byte : film->header) check(byte == 42, "complete header");
    answered = true;
  });
  check(source && g_source_get_context(source) == context, "probe context");
  while (!answered) g_main_context_iteration(context, TRUE);
  film->interrupt();
  film.reset();
  g_main_context_pop_thread_default(context);
  films[9].wait_for_release();
  check(!films[9].offset, "probe at zero");
}

void pulls() {
  auto& film = films[8];
  film.held = true;
  StreamInput input(MemoryFilm::take(lalia_take_film_stream, session, 8), 4096);
  g_autoptr(GstAppSrc) src =
      GST_APP_SRC(g_object_new(GST_TYPE_APP_SRC, nullptr));
  input.attach(src);
  g_autoptr(GstPad) pad = gst_element_get_static_pad(GST_ELEMENT(src), "src");
  check(gst_pad_activate_mode(pad, GST_PAD_MODE_PULL, TRUE), "activate");
  std::thread first([&] {
    g_autoptr(GstBuffer) buffer = nullptr;
    check(gst_pad_get_range(pad, 103, 42, &buffer) == GST_FLOW_FLUSHING &&
              !buffer,
          "discard the entire cancelled answer");
  });
  film.blocked();
  gst_pad_send_event(pad, gst_event_new_flush_start());
  gst_pad_send_event(pad, gst_event_new_flush_start());
  film.answer_cancel();
  first.join();
  check(film.offset == 103, "original offset");
  gst_pad_send_event(pad, gst_event_new_flush_stop(TRUE));
  std::thread next([&] {
    g_autoptr(GstBuffer) buffer = nullptr;
    check(gst_pad_get_range(pad, 5, 3, &buffer) == GST_FLOW_OK &&
              gst_buffer_memcmp(buffer, 0, "***", 3) == 0 && film.offset == 5,
          "the next question gets its own bytes");
  });
  next.join();
  film.held = true;
  std::thread last([&] {
    g_autoptr(GstBuffer) buffer = nullptr;
    check(gst_pad_get_range(pad, 42, 17, &buffer) != GST_FLOW_OK && !buffer,
          "no bytes after close");
  });
  film.blocked();
  input.interrupt();
  film.let_read_return();
  last.join();
  check(!film.released, "pipeline still owns the stream");
  check(gst_pad_activate_mode(pad, GST_PAD_MODE_PULL, FALSE), "deactivate");
}

}  // namespace

std::unique_ptr<PlayerScreen> make_film_screen() {
  std::abort();  // No probe in this check supplies a playable film.
}

int main() {
  g_setenv("GST_PLUGIN_PATH_1_0", "", TRUE);
  g_setenv("GST_PLUGIN_SYSTEM_PATH_1_0", "", TRUE);
  static MediaBus bus([] {});
  const auto take = lalia_take_film_stream;
  check(!lalia_player_start_windows(post, nullptr, ".", &bus, nullptr),
        "missing take");
  check(!lalia_player_start_windows(post, take, ".", nullptr, nullptr),
        "missing bus");
  check(lalia_player_start_windows(post, take, ".", &bus, nullptr), "start");
  check(!lalia_player_start_windows(post, take, ".", &bus, nullptr),
        "only one loop");
  openings();
  probe();
  pulls();
  check(films[8].released, "return the stream after the last pull");
  std::puts("PASS: blocked close, sleep, probe, flush, reuse and release");
  std::fflush(stdout);
  std::_Exit(0);  // The runner keeps the control loop until process exit.
}
