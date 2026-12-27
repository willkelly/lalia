#include "voice_runner.h"

#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <memory>
#include <mutex>
#include <random>
#include <vector>

namespace {
void check(bool ok, const char* message) {
  if (ok) return;
  std::fprintf(stderr, "voice runner: %s\n", message);
  std::exit(1);
}

std::mutex mutex;
std::condition_variable news;

// A line that carries nothing. Any lock is `mutex`.
struct Line {
  // FAILS: the sound of its join, which nobody has ended.
  bool ended = false, runs = false, fails = false;
  int dropped = 0;

  LaliaLine give() {
    LaliaLine line{};
    line.end = this;
    line.stop = [](void* end) {
      std::lock_guard<std::mutex> lock(mutex);
      auto& self = *static_cast<Line*>(end);
      check(!self.dropped, "a dropped line was used");
      self.ended = true;
      news.notify_all();
    };
    line.drop = [](void* end) {
      std::lock_guard<std::mutex> lock(mutex);
      auto& self = *static_cast<Line*>(end);
      check(!self.runs, "a line was dropped while its join ran");
      check(++self.dropped == 1, "a line was dropped twice");
      self.ended = true;
      news.notify_all();
    };
    return line;
  }
};

struct Join {
  Line control, media;
};
// They outlive the runner, as the core's side does.
using Joins = std::vector<std::unique_ptr<Join>>;

Join& join(VoiceRunner& runner, Joins& all) {
  auto& one = *all.emplace_back(std::make_unique<Join>());
  runner.start({one.control.give(), one.media.give()});
  return one;
}

bool ended(const Join& join) {
  std::lock_guard<std::mutex> lock(mutex);
  return join.control.ended && join.media.ended;
}

bool dropped(const Join& join) {
  std::lock_guard<std::mutex> lock(mutex);
  return join.control.dropped == 1 && join.media.dropped == 1;
}

// Like voice_run: ends when a line does, or by itself.
void run(const VoiceLines& lines) {
  auto& control = *static_cast<Line*>(lines[0].end);
  auto& media = *static_cast<Line*>(lines[1].end);
  std::unique_lock<std::mutex> lock(mutex);
  control.runs = media.runs = true;
  news.wait(lock,
            [&] { return control.ended || media.ended || control.fails; });
  control.runs = media.runs = false;
  control.ended = media.ended = true;
  news.notify_all();
}

// Joins, leaves, closing of the app and failing sound in any order.
void history(unsigned seed) {
  std::mt19937 draw(seed);
  int running = 0, ran = 0;
  Joins all;
  {
    VoiceRunner runner([&](const VoiceLines& lines) {
      check(++running == 1, "two joins ran at once");
      run(lines);
      ++ran;
      --running;
    });
    std::vector<Join*> live;
    const auto leave = [&](bool fails) {
      if (live.empty()) return;
      auto& one = *live.front();
      live.erase(live.begin());
      std::unique_lock<std::mutex> lock(mutex);
      (fails ? one.control.fails : one.control.ended) = true;
      news.notify_all();
      // Then the core learns of the failure.
      if (fails)
        news.wait(lock, [&] { return one.control.ended && one.media.ended; });
    };
    for (int n = draw() % 30; n > 0; --n) {
      switch (draw() % 5) {
        case 0:
        case 1:
          live.push_back(&join(runner, all));
          break;
        case 2:
          leave(false);
          break;
        case 3:
          leave(true);
          break;
        case 4:
          runner.stop();
          for (const auto* one : live)
            check(ended(*one), "stop ends every join");
          live.clear();
          break;
      }
    }
    if (draw() % 2) runner.stop();
  }
  // Some were still in voice when the app closed.
  for (const auto& one : all)
    check(ended(*one) && dropped(*one), "closing ends and drops every join");
  check(ran == static_cast<int>(all.size()), "every join ran once");
}

// Closing waits for the worker, and so for ever if stop() leaves out a join
// that has not begun. This says so before any history can wait.
void stop_reaches_all() {
  Joins all;
  VoiceRunner runner(run);
  for (int i = 0; i < 3; ++i) join(runner, all);
  runner.stop();
  for (const auto& one : all)
    check(ended(*one), "stop ends the join that runs and all that wait");
}

// The process may end after finish() without a destructor.
void finish_waits() {
  Joins all;
  bool written = false;
  VoiceRunner runner([&](const VoiceLines& lines) {
    run(lines);
    written = true;
  });
  join(runner, all);
  runner.finish();
  check(written, "finish waits for the end of a join");
  check(dropped(join(runner, all)), "a join after the end is dropped");
  runner.finish();
}
}  // namespace

int main() {
  finish_waits();
  stop_reaches_all();
  for (unsigned seed = 0; seed < 3000; ++seed) history(seed);
  std::puts("voice runner: ok");
  std::puts("# pass 1");
}
