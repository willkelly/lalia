// Only invented process trees and samples. No COM, desktop or sound server.
#include <cstdio>
#include <cstdlib>

#include "app_sound_recording.h"

namespace {
using namespace app_sound;

void check(bool ok, const char* why) {
  if (ok) return;
  std::fprintf(stderr, "app sound: %s\n", why);
  std::exit(1);
}

constexpr Identity game{20, 200};
constexpr Identity launcher{10, 100};
constexpr Identity player{21, 210};
constexpr Identity other{30, 300};
constexpr Identity lalia{40, 400};
constexpr Identity voice{41, 410};
constexpr Identity film{42, 420};

Tree desktop() {
  Tree tree;
  tree.processes = {
      {1, {{1, 1}, 0, L"desktop", false}},
      {10, {launcher, 1, L"starts-anything", false, true}},
      {20, {game, 10, L"game", false, true}},
      {21, {player, 20, L"renderer", false, false, true, true}},
      {22, {{22, 220}, 20, L"game", false, true, true, true}},
      {30, {other, 1, L"other", false, true, true, true}},
      {40, {lalia, 1, L"renamed", true, true, true, true}},
      {41, {voice, 40, L"voice", false, false, true, true}},
      {42, {film, 41, L"film", false, true, true, true}},
  };
  return tree;
}

struct Queue {
  bool closed = false;
  void (*wake)(void*) = nullptr;
  void* data = nullptr;
  unsigned pumps = 0, rests = 0, starts = 0, stops = 0;
  std::vector<uint32_t> heard;

  LaliaLine line() {
    LaliaLine result{};
    result.end = this;
    result.read = [](void* end, uint8_t*, size_t) -> intptr_t {
      return static_cast<Queue*>(end)->closed ? 0 : -1;
    };
    result.wakes = [](void* end, void (*signal)(void*), void* event) {
      auto& self = *static_cast<Queue*>(end);
      self.wake = signal;
      self.data = event;
      if (signal) signal(event);
    };
    result.stop = [](void* end) {
      auto& self = *static_cast<Queue*>(end);
      self.closed = true;
      if (self.wake) self.wake(self.data);
    };
    return result;
  }
};

void signal(void* data) { ++*static_cast<unsigned*>(data); }

// Each source plays its own marker. A process tap sums its whole subtree,
// so selecting both a renderer and its parent would double the marker.
void render(Recording& recording, const Tree& tree) {
  for (const auto& app : recording.apps()) {
    if (!app.plays) continue;
    for (const auto& [pid, process] : tree.processes) {
      if (!process.plays) continue;
      auto p = &process;
      while (p && !(p->id == app.root)) p = tree.find(p->parent);
      if (!p) continue;
      const float sample[][2] = {{static_cast<float>(pid), 0}};
      check(recording.hear(app.root, sample, 1, 0), "authorized marker lost");
    }
  }
}

void ancestry() {
  for (const auto boundary : {"gone", "reused", "other session", "unreadable",
                              "exited child", "unreadable child"}) {
    Snapshot scan{40, 1, 1000, {}};
    scan.add(game, 10, L"game.exe", 1, false);
    scan.tree.processes.at(20).stream = true;
    const std::string_view which = boundary;
    if (which == "reused")
      scan.add({10, 500}, 1, L"lalia.exe", 1, false);
    if (which == "other session")
      scan.add(launcher, 1, L"lalia.exe", 2, false);
    if (which == "unreadable")
      scan.add({10, 0}, 1, L"launcher.exe", 1, false);
    if (which == "exited child")
      scan.add(player, 20, L"lalia.exe", 1, true);
    if (which == "unreadable child")
      scan.add({21, 0}, 20, L"renderer.exe", 1, false);
    check(scan.tree.allowed(game), boundary);
    check(scan.tree.apps().size() == 1, "eligible game missing from menu");
    check(!scan.tree.allowed({20, 199}), "stale game accepted");
    check(!scan.tree.allowed(player), "exited or unreadable child selectable");

    // A broken link above the game must never hide a Lalia below it.
    for (const auto& child :
         {Process{{40, 0}, 20, L"renamed.exe", true},
          Process{{50, 0}, 20, L"LaLiA-other.exe", true},
          Process{{51, 510}, 20, L"lalia.exe", true}}) {
      auto unsafe = scan;
      unsafe.add(child.id, child.parent, child.image, 1, false);
      check(!unsafe.tree.allowed(game), "Lalia child missed at boundary");
      check(unsafe.tree.apps().empty(), "unsafe tree offered");
    }
  }

  Snapshot scan{40, 1, 1000, {}};
  scan.add({10, 0}, 1, L"LALIA.EXE", std::nullopt, false);
  scan.add(game, 10, L"game.exe", 1, false);
  check(!scan.tree.allowed(game), "unreadable Lalia ancestor missed");
  scan.tree.processes.clear();
  scan.add(launcher, 1, L"lalia.exe", 1, false);
  scan.add(game, 10, L"game.exe", 1, false);
  check(!scan.tree.allowed(game), "live Lalia ancestor missed");
  scan.tree.processes.clear();
  scan.add(game, 10, L"game.exe", 1, false);
  scan.add({21, 0}, 20, L"renderer.exe", 1, false);
  scan.add(lalia, 21, L"renamed.exe", 1, false);
  check(!scan.tree.allowed(game), "Lalia beyond unreadable child missed");
}

void unreadable_intermediary() {
  auto tree = desktop();
  tree.processes.at(20).stream = tree.processes.at(20).plays = true;
  tree.processes.at(21).id.created = 0;
  tree.processes.at(22).parent = 21;
  Queue queue;
  unsigned wakes = 0;
  Recording recording(queue.line(), 17, signal, &wakes);
  check(recording.update(tree, std::nullopt, 1), "unreadable child stopped All");
  render(recording, tree);
  check(queue.heard == std::vector<uint32_t>{20, 21, 22, 30},
        "All apps doubled a renderer under an unreadable parent");
}

void process_started_during_read() {
  for (bool starts_lalia : {false, true}) {
    Tree tree = desktop();
    Queue queue;
    unsigned wakes = 0;
    Recording recording(queue.line(), 17, signal, &wakes);
    check(recording.update(tree, game, 1), "recording refused before race");
    int reads = 0;
    auto snapshot = [&](Snapshot& scan) {
      check(++reads <= 2, "read again without new evidence");
      scan.own = 40;
      scan.session = 1;
      scan.latest = reads == 1 ? 300 : 500;
      scan.add(game, 10, L"game.exe", 1, false);
      if (reads == 1) {
        scan.add(player, 20, L"lalia-old.exe", 1, false);
        scan.add(lalia, 1, L"old.exe", 1, false);
      } else {
        scan.add(lalia, starts_lalia ? 20 : 1, L"renamed.exe", 1, false);
        scan.tree.processes.at(20).plays = true;
      }
      return true;
    };
    check(read_tree(tree, snapshot, [] { return false; }) && reads == 2 &&
              !tree.find(21),
          "process race failed or stale parent retained");
    check(recording.update(tree, game, 2) == !starts_lalia &&
              queue.closed == starts_lalia,
          "unrelated process stopped sound or new Lalia got through");
    if (!starts_lalia) {
      render(recording, tree);
      check(queue.heard == std::vector<uint32_t>{20},
            "fresh snapshot left the recording silent");
    }
  }
  Tree tree;
  bool cancelled = false;
  auto stop = [&](Snapshot& scan) {
    check(!cancelled, "read again after cancellation");
    scan.add(game, 10, L"game.exe", 0, false);
    cancelled = true;
    return true;
  };
  check(!read_tree(tree, stop, [&] { return cancelled; }),
        "accepted a stale snapshot during cancellation");
}

void menu_names() {
  Labels labels;
  labels.add(1, L"binary.exe", L"  My Game  ");
  labels.add(2, L"Music.EXE", L"");
  labels.add(3, L"Editor.exe", L" \t");
  labels.add(4, L"utility.bin", L"");
  check(labels.name(1) == L"My Game" && labels.name(2) == L"Music" &&
            labels.name(3) == L"Editor" && labels.name(4) == L"utility.bin",
        "description or filename fallback, or PID on a unique label");
  labels.add(5, L"other.exe", L"Music");
  check(labels.name(2) == L"Music (2)" && labels.name(5) == L"Music (5)" &&
            labels.name(1) == L"My Game",
        "duplicate labels need distinct PIDs");
  const std::wstring long_description(300, L'Z');
  labels.add(6, L"example.exe", long_description);
  check(labels.name(6) == long_description, "long description truncated");
  // Even if the installation path cannot be queried, a full-length
  // filename from Toolhelp is enough for selection and the fallback label.
  const std::wstring stem(251, L'X');
  Snapshot scan{40, 1, 1000, {}};
  scan.add(game, 0, stem + L".exe", 1, false);
  check(scan.tree.allowed(game), "long executable name prevented selection");
  labels.add(game.pid, scan.tree.find(game.pid)->image, {});
  check(labels.name(game.pid) == stem, "snapshot filename truncated");
}
}  // namespace

struct LaliaRecording {
  Queue* queue;
};

extern "C" {
LaliaRecording* lalia_recording_create(const LaliaLine* line, uint64_t number) {
  check(number == 17, "wrong recording generation");
  return new LaliaRecording{static_cast<Queue*>(line->end)};
}
void lalia_recording_destroy(LaliaRecording* recording) {
  check(!recording->queue->wake, "wake outlived recorder");
  delete recording;
}
bool lalia_recording_hear(LaliaRecording* recording, uint32_t,
                          const float (*sound)[2], size_t count, uint64_t) {
  check(count == 1, "unexpected marker length");
  recording->queue->heard.push_back(static_cast<uint32_t>(sound[0][0]));
  return true;
}
bool lalia_recording_rest(LaliaRecording* recording, uint32_t, uint64_t) {
  ++recording->queue->rests;
  return true;
}
bool lalia_recording_plays(LaliaRecording* recording, bool plays) {
  ++(plays ? recording->queue->starts : recording->queue->stops);
  return true;
}
bool lalia_recording_pump(LaliaRecording* recording) {
  ++recording->queue->pumps;
  return true;
}
}

int main() {
  ancestry();
  unreadable_intermediary();
  process_started_during_read();
  menu_names();
  auto tree = desktop();
  check(matches(game, 20, game) && !matches({}, 20, game) &&
            !matches(game, 30, game) && !matches(game, 20, {20, 201}),
        "window owner was inferred from PID");
  tree.processes.at(10).stream = tree.processes.at(10).plays = true;
  check(tree.allowed(launcher) && tree.allowed(game),
        "visible child disqualified a launcher");
  bool offers_game = false, offers_launcher = false;
  for (const auto& app : tree.apps()) {
    if (app.root == game) offers_game = true;
    if (app.root == launcher) offers_launcher = true;
  }
  check(offers_game && offers_launcher, "narrower choice missing from menu");
  for (auto choice : {launcher, game, Identity{}}) {
    Queue queue;
    unsigned wakes = 0;
    Recording recording(queue.line(), 17, signal, &wakes);
    check(recording.update(tree, choice ? std::optional{choice} : std::nullopt, 1),
          "eligible tree refused");
    render(recording, tree);
    auto expected = std::vector<uint32_t>{21, 22};
    if (!(choice == game)) expected.insert(expected.begin(), 10);
    if (!choice) expected.push_back(30);
    check(queue.heard == expected, "wrong scope or duplicate child audio");
  }
  check(!tree.allowed(lalia) && !tree.allowed(voice) && !tree.allowed(film),
        "Lalia tree eligible");
  tree.processes.at(40).parent = 20;
  check(!tree.allowed(launcher) && !tree.allowed(game) && tree.allowed(other),
        "Lalia ancestor eligible or unrelated root refused");
  tree = desktop();
  check(tree.owns(*tree.find(20), 21) && tree.owns(*tree.find(20), 22) &&
            !tree.owns(*tree.find(20), 30) && !tree.owns(*tree.find(20), 99),
        "child or hosted app owner misidentified");
  tree.processes.at(20).host = true;
  check(!tree.allowed(game), "ambiguous host");

  for (const bool all : {false, true}) {
    const auto choice = all ? std::optional<Identity>{} : game;
    for (int change = 0; change != 5; ++change) {
      tree = desktop();
      Queue queue;
      unsigned wakes = 0;
      {
        Recording recording(queue.line(), 17, signal, &wakes);
        check(wakes == 1 && recording.pump() && queue.pumps == 1,
              "initial wake or quiet pump lost");
        check(recording.update(tree, choice, 1), "initial tree refused");
        render(recording, tree);
        auto expected = std::vector<uint32_t>{21, 22};
        if (all) expected.push_back(30);
        check(queue.heard == expected, "missing, duplicate or unrelated sound");
        tree.processes.at(21).plays = tree.processes.at(22).plays = false;
        check(recording.update(tree, choice, 2) && queue.rests == 1 &&
                  queue.stops == (all ? 0u : 1u),
              "pause or other app activity");
        tree = desktop();
        check(recording.update(tree, choice, 3), "resume after device change");
        if (change == 0) {
          tree.processes.emplace(
              50, Process{{50, 500}, 20, L"new program", false, true, true, true});
          check(recording.update(tree, choice, 4) && recording.open(),
                "visible program stopped the chosen sound");
          queue.heard.clear();
          render(recording, tree);
          expected.insert(expected.begin() + 2, 50);
          check(queue.heard == expected, "new program missing or doubled");
          continue;
        } else if (change == 1) {
          tree.processes.at(40).parent = 20;
          tree.processes.at(40).window = false;
        } else if (change == 2) {
          tree.processes.at(20).id.created++;
        } else if (change == 3) {
          tree.processes.erase(20);
          if (all) {
            check(recording.update(tree, choice, 4), "other roots lost");
            // The parent is gone. All apps still includes the live renderers.
            queue.heard.clear();
            render(recording, tree);
            check(queue.heard == std::vector<uint32_t>{21, 22, 30},
                  "lost an orphan renderer or another app");
            continue;
          }
        } else {
          auto line = queue.line();
          line.stop(line.end);
          check(wakes == 2 && !recording.pump(), "quiet closure lost");
        }
        check(!recording.update(tree, choice, 4) && queue.closed,
              "unsafe change kept recording");
        const float marker[][2] = {{99, 0}};
        check(!recording.hear(game, marker, 1, 5) && queue.heard == expected,
              "sample escaped after rejection");
      }
      check(queue.closed && !queue.wake, "recording did not close");
    }
  }
  std::puts(
      "app sound: process identity, child renders, exclusion and closure");
}
