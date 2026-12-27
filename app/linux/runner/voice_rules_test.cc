// The rules of the sound worker, against a sound system that does not exist.
// In drawn histories devices come, go, refuse, change their form and lose
// sound, the computer stands still, and the person chooses, presses and
// leaves. Then all is calm for a while, and the worker must have come to the
// one right state. No sound system, no clock and no second thread is used, so
// a history is the same on every computer.

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <memory>
#include <vector>

#include "../../../backend/voice/apm.h"
#include "made_sound.h"
#include "media_bus.h"
#include "voice_devices.h"
#include "voice_worker.h"

namespace {
constexpr int64_t kMs = 1000, kSecond = 1000 * kMs;
constexpr size_t kBlock = LALIA_VOICE_SAMPLES;

uint32_t seed;
std::map<std::string, int> seen;

void check(bool right, const std::string& what) {
  if (!right) wrong(what);
}

struct History;
History* history = nullptr;

// The node's side of the notes between it and the worker.
class Core {
 public:
  Core(LaliaLine control, LaliaLine media) : control_(control), media_(media) {
    say(1, "");
  }
  ~Core() {
    control_.drop(control_.end);
    media_.drop(media_.end);
  }

  void hang_up() {
    control_.stop(control_.end);
    media_.stop(media_.end);
  }

  // As `node/src/voice/worker.rs` does it.
  void press(char way) {
    hush();
    request_ = ++last_request_;
    say(2, number(request_) + way);
  }
  void hush() {
    if (request_) say(3, number(request_) + '\0');
    request_ = 0;
    runs_ = opened_ = false;
  }

  void work() {
    receive(control_, notes_);
    receive(media_, packets_);
    while (take(notes_)) note();
    while (take(packets_)) {
      check(tag_ == 33 && body_.size() == 92, "a packet of another kind");
      const auto of = number_at(0);
      check(!withdrawn || of != withdrawn, "packet from a refused microphone");
      check(of <= last_request_, "a packet of a press that never was");
      if (of != request_) continue;
      check(runs_, "a packet of a microphone that does not run");
      const auto at = number_at(8) >> 32;
      check(!sequence_ || at > *sequence_, "a packet came twice");
      sequence_ = at;
      ++packets;
    }
  }

  bool live() const { return live_; }
  bool closed() const { return closed_; }
  uint64_t request() const { return request_; }
  // Whether the worker may record now.
  bool opened() const { return opened_; }
  bool runs() const { return runs_; }
  // How the last press ended, or -1.
  int ended() const { return ended_; }
  uint64_t packets = 0;
  uint64_t withdrawn = 0;
  int refusals = 0;

 private:
  static std::string number(uint64_t value) {
    std::string bytes;
    for (int i = 56; i >= 0; i -= 8) bytes += static_cast<char>(value >> i);
    return bytes;
  }
  uint64_t number_at(size_t at) const {
    uint64_t value = 0;
    for (size_t i = at; i < at + 8; ++i)
      value = value << 8 | static_cast<uint8_t>(body_.at(i));
    return value;
  }

  void say(char tag, const std::string& body);

  static void receive(const LaliaLine& line, std::string& bytes) {
    uint8_t some[4096];
    intptr_t count;
    while ((count = line.read(line.end, some, sizeof(some))) > 0)
      bytes.append(reinterpret_cast<const char*>(some),
                   static_cast<size_t>(count));
  }

  bool take(std::string& bytes) {
    if (bytes.size() < 11) return false;
    const auto length = static_cast<size_t>(
        static_cast<uint8_t>(bytes[0]) << 8 | static_cast<uint8_t>(bytes[1]));
    if (bytes.size() < length + 2) return false;
    tag_ = bytes[2];
    body_ = bytes.substr(3, 8);
    check(number_at(0) == 1, "an answer about another call");
    body_ = bytes.substr(11, length - 9);
    bytes.erase(0, length + 2);
    return true;
  }

  void note() {
    switch (tag_) {
      case 16:
        check(!live_, "the speaker was ready twice");
        check(number_at(0) == (back_ ? loss_ : 0),
              "ready for another loss than the last");
        live_ = true;
        ++seen["speaker ready"];
        break;
      case 17:
        if (withdrawn && number_at(0) == withdrawn && body_[8] == 4) ++refusals;
        if (number_at(0) != request_) break;
        microphone(body_[8]);
        break;
      case 18:
        check(number_at(0) == loss_ + 1, "a loss was counted wrong");
        ++loss_;
        live_ = runs_ = opened_ = false;
        // The core asks for the microphone anew, and then for the speaker.
        if (request_) press(1);
        say(8, number(loss_) + number(++back_));
        ++seen[body_[8] ? "chosen anew" : "speaker lost"];
        break;
      case 19:
        closed_ = true;
        ++seen["no speaker, call ended"];
        break;
      case 20:
        break;
      default:
        wrong("a note that the worker cannot say");
    }
  }

  void microphone(int state) {
    if (state == 1) {
      check(!opened_, "the microphone was ready twice");
      opened_ = true;
      say(3, number(request_) + '\1');
    } else if (state == 2) {
      check(opened_ && !runs_, "a microphone runs that was not opened");
      runs_ = true;
      sequence_.reset();
      ended_ = -1;
      ++seen["microphone runs"];
    } else {
      request_ = 0;
      runs_ = opened_ = false;
      ended_ = state;
      constexpr const char* names[] = {"microphone failed", "", "",
                                       "microphone missing",
                                       "microphone refused"};
      ++seen[names[state]];
    }
  }

  const LaliaLine control_, media_;
  std::string notes_, packets_, body_;
  char tag_ = 0;
  uint64_t request_ = 0, last_request_ = 0, loss_ = 0, back_ = 0;
  std::optional<uint64_t> sequence_;
  bool live_ = false, closed_ = false, opened_ = false, runs_ = false;
  int ended_ = -1;
};

struct Known {
  const char *output, *input, *label;
  bool headset;
};
constexpr Known kinds[] = {{"card", "card.mic", "Card", false},
                           {"usb", "usb.mic", "Desk", false},
                           {"bt", "bt.mic", "Headset", true},
                           {"tv", nullptr, "TV", false}};

// A film of the app's player. It plays by itself until a call wants the
// speaker, needs a moment to stop, and then goes on within the call.
class Film {
 public:
  explicit Film(std::shared_ptr<MediaBus> bus)
      : track_(std::move(bus), nullptr) {}

  void step(int64_t now, Draw& draw) {
    if (now < at_) return;
    at_ = now + draw.up_to(60) * kMs;
    if (plays_ && track_.mixed() != mixed_) {
      track_.stopped();
      plays_ = false;
    } else if (!plays_) {
      mixed_ = track_.mixed();
      plays_ = track_.start(mixed_) == MediaTrack::Start::Permitted;
    }
  }
  bool alone() const { return plays_ && !mixed_; }
  bool mixed() const { return plays_ && mixed_; }
  bool can_start_alone() {
    return track_.start(false) == MediaTrack::Start::Permitted;
  }

 private:
  MediaTrack track_;
  bool plays_ = false, mixed_ = false;
  int64_t at_ = 0;
};

struct History {
  explicit History(uint32_t seed, bool denial = false)
      : draw(seed), sound(draw, [this, denial] {
          if (denial)
            withdrawal();
          else
            step();
        }) {
    if (denial) {
      sound.add(true, {"card", "", "Card", true, false}, false);
      sound.add(false, {"mic", "", "Microphone", false, false}, false);
      return;
    }
    panel->choose({draw.one_in(2), draw.one_in(2), draw.one_in(2), true});
    for (const auto& kind : kinds)
      if (&kind == kinds || draw.one_in(2)) plug(kind);
    sound.standard(true, "card");
    if (!draw.one_in(4)) sound.standard(false, "card.mic");
  }

  void run() {
    LaliaLine control[2], media[2];
    lalia_line_pair(control);
    lalia_line_pair(media);
    core = std::make_unique<Core>(control[0], media[0]);
    calm_from = sound.now() + kSecond + draw.up_to(6) * kSecond;
    voice_run({control[1], media[1]}, bus, panel, sound);
    control[1].drop(control[1].end);
    media[1].drop(media[1].end);
    check(ended, "the worker ended by itself");
    check(film.can_start_alone(), "the call kept the film");
    check(closed(sound.plays()) && closed(sound.records()) &&
              sound.link() == SoundSystem::Link::kNone,
          "something stayed open after the call");
  }

  static bool closed(const MadeSound::Stream& at) {
    return at.state == MadeSound::Stream::State::kClosed;
  }

  // Withdraw access during a press, while a device refresh is pending.
  // The same speaker keeps playing and a fresh press can send again.
  void withdrawal() {
    check(!ended && sound.now() < 6 * kSecond, "refusal or retry stalled");
    core->work();
    check(!core->closed(), "refusal ended the call");
    if (!core->live()) return;
    if (!pressed) {
      pressed = true;
      core->press(1);
    } else if (!written && core->packets >= 2) {
      written = sound.written();
      packets = core->packets;
      core->withdrawn = core->request();
      sound.look_again();
      sound.deny();
    } else if (written && !counting) {
      check(core->packets == packets, "capture continued after refusal");
      if (core->request()) return;
      check(core->ended() == 4, "late refusal lost its reason");
      check(closed(sound.records()), "refused microphone stayed open");
      if (sound.written() >= written + 20) {
        counting = true;
        core->press(1);
      }
    } else if (counting && core->packets > packets) {
      check(core->refusals == 1, "refusal did not end exactly one request");
      check(seen["speaker ready"] == 1, "refusal restarted playout");
      check(sound.listens() && core->runs(),
            "retry did not open the microphone");
      ++seen["late refusal and fresh press"];
      leave();
    }
  }

  void plug(const Known& kind) {
    const bool refuses = draw.one_in(6);
    if (!find(sound.world().outputs, kind.output)) {
      sound.add(true,
                {kind.output, "", kind.label, true, false, "", kind.headset},
                refuses && kind.output != std::string("card"));
      sound.add(
          false,
          {kind.output + std::string(".monitor"), "", kind.label, true, true},
          false);
    }
    if (kind.input && !find(sound.world().inputs, kind.input))
      sound.add(false,
                {kind.input, "", kind.label, false, false, "", kind.headset},
                refuses);
  }

  static std::optional<uint32_t> find(const VoiceDevices& all,
                                      const std::string& name) {
    for (const auto& [index, device] : all)
      if (device.name == name) return index;
    return {};
  }

  // One of them, or none.
  std::optional<uint32_t> any(const VoiceDevices& all, bool monitors) {
    std::vector<uint32_t> of;
    for (const auto& [index, device] : all)
      if (monitors || !device.monitor) of.push_back(index);
    if (of.empty()) return {};
    return of[static_cast<size_t>(
        draw.up_to(static_cast<int64_t>(of.size()) - 1))];
  }

  void step() {
    check(!ended, "the worker slept through the end of the call");
    const auto now = sound.now();
    if (sound.written() != last_write) {
      check(!film.alone(), "voice wrote while the film had the speaker");
      last_write = sound.written();
    }
    // The node has its own work to do, so it answers a little later.
    if (now >= core_at) {
      core_at = now + draw.up_to(calm() ? 2 : 20) * kMs;
      core->work();
      if (core->closed()) return no_speaker();
    }
    film.step(now, draw);
    if (now < storm_at) return;
    storm_at = now + 10 * kMs;
    if (!calm()) {
      if (draw.one_in(20)) happens();
      return;
    }
    if (now >= calm_from + 1500 * kMs && !std::exchange(pressed, true) &&
        wants && !core->request())
      core->press(static_cast<char>(draw.up_to(2)));
    if (now >= calm_from + 4 * kSecond && !counting) {
      counting = true;
      written = sound.written();
      packets = core->packets;
      turns = sound.turns();
    }
    if (now >= calm_from + 5 * kSecond) rests();
  }

  bool calm() const { return sound.now() >= calm_from; }

  void happens() {
    const auto& world = sound.world();
    const bool speaker = draw.one_in(2);
    const auto& all = speaker ? world.outputs : world.inputs;
    switch (draw.up_to(15)) {
      case 0:
      case 1:
        if (const auto one = any(all, false))
          sound.standard(speaker, all.at(*one).name);
        break;
      case 2:
        if (draw.one_in(3)) sound.standard(speaker, "");
        break;
      case 3:
      case 4:
        if (const auto one = any(all, true)) sound.remove(speaker, *one);
        break;
      case 5:
      case 6:
        plug(kinds[draw.up_to(3)]);
        break;
      case 7:
        if (const auto one = any(all, true)) sound.reshape(speaker, *one);
        break;
      case 8:
        // Without another list a speaker that breaks while it is opened is
        // not tried again, so only an open one breaks.
        if (!speaker || core->live()) sound.lose(speaker);
        break;
      case 9:
        if (draw.one_in(4)) sound.cut();
        break;
      case 10:
        sound.stall(draw.up_to(400) * kMs);
        break;
      case 11:
        sound.hole();
        sound.burst(1 + draw.up_to(13));
        break;
      case 12:
        sound.run_dry();
        break;
      case 13:
        chooses();
        break;
      case 14:
        panel->choose({draw.one_in(2), draw.one_in(2), draw.one_in(2), true});
        break;
      default:
        wants = !draw.one_in(3);
        if (wants)
          core->press(static_cast<char>(draw.up_to(2)));
        else
          core->hush();
    }
  }

  void chooses() {
    const auto menu = panel->read();
    if (!menu.generation || menu.read_failed) return;
    const auto one = [&](const VoiceDevices& all, uint32_t before) {
      if (draw.one_in(3)) return before;
      return any(all, false).value_or(kNoDevice);
    };
    const auto output = one(menu.outputs, menu.output);
    const auto input = one(menu.inputs, menu.input);
    if (!panel->apply(menu.generation, menu.revision, output, input)) return;
    const auto keep = [](std::optional<VoiceDevice>& is,
                         const VoiceDevices& all, uint32_t now,
                         uint32_t before) {
      if (now == before) return;
      const auto it = all.find(now);
      is.reset();
      if (it != all.end()) is = it->second;
    };
    keep(choice.output, menu.outputs, output, menu.output);
    keep(choice.input, menu.inputs, input, menu.input);
    ++seen["the person chose"];
  }

  // What the system opens for a name, or for its default.
  std::optional<uint32_t> opens(const VoiceDevices& all,
                                const std::string& name) const {
    std::optional<uint32_t> found;
    if (!name.empty()) {
      found = find(all, name);
    } else {
      for (const auto& [index, device] : all)
        if (!found && !device.monitor) found = index;
    }
    if (found && sound.refuses(*found)) return {};
    return found;
  }

  std::optional<uint32_t> right_speaker() const {
    const auto& world = sound.world();
    if (choice.output)
      if (const auto own = opens(world.outputs, choice.output->name))
        return own;
    return standard(world.outputs, world.output, sound.plays());
  }

  // A system that names no default gives no reason to leave the one in use.
  std::optional<uint32_t> standard(const VoiceDevices& all,
                                   const std::string& name,
                                   const MadeSound::Stream& now) const {
    const auto it = all.find(now.index);
    if (name.empty() && now.state == MadeSound::Stream::State::kReady &&
        it != all.end() && !it->second.monitor)
      return now.index;
    return opens(all, name);
  }

  // Whether the microphone may be this one, or none.
  bool right_microphone(std::optional<uint32_t> index) const {
    const auto& world = sound.world();
    if (!choice.input)
      return index == standard(world.inputs, world.input, sound.records());
    if (find(world.inputs, choice.input->name))
      return index == opens(world.inputs, choice.input->name);
    if (!choice.input->headset) return !index;
    // Another one in place of a headset, but never another headset.
    const auto fits = [&](const auto& it) {
      return !it.second.monitor && !it.second.headset;
    };
    if (index) {
      const auto it = world.inputs.find(*index);
      return it != world.inputs.end() && fits(*it);
    }
    return std::none_of(world.inputs.begin(), world.inputs.end(),
                        [&](const auto& it) {
                          return fits(it) && !sound.refuses(it.first);
                        }) ||
           !world.input.empty();
  }

  void no_speaker() {
    // While much goes wrong a call may end. In peace only without a speaker.
    check(!calm() || !right_speaker(), "the call ended beside a good speaker");
    leave();
  }

  void leave() {
    ended = true;
    core->hang_up();
  }

  // All has been calm for five seconds.
  void rests() {
    const auto speaker = right_speaker();
    const auto& plays = sound.plays();
    const auto& records = sound.records();
    check(core->live() == speaker.has_value(),
          speaker ? "a good speaker is not used" : "plays without a speaker");
    if (!speaker) {
      ++seen["waits for a speaker"];
      return leave();
    }
    check(plays.index == *speaker, "plays on " + plays.name);
    check(!film.alone(), "a film plays beside the call");
    check(film.mixed(), "the film never joined the mixer");
    const auto blocks = sound.written() - written;
    check(blocks >= 95 && blocks <= 105,
          "blocks in a second: " + std::to_string(blocks));
    // About three turns for each block.
    check(sound.turns() - turns < 1000,
          "turns in a second: " + std::to_string(sound.turns() - turns));
    const auto menu = panel->read();
    check(menu.generation == 1 && menu.plays == plays.index &&
              menu.outputs == sound.world().outputs &&
              menu.inputs == sound.world().inputs,
          "the person sees other devices than there are");
    ++seen["plays"];
    if (!core->request()) {
      check(closed(records), "a microphone is open that nobody asked for");
      if (wants) {
        check(right_microphone({}), "a good microphone is not used");
        ++seen["no microphone"];
      }
    } else {
      check(core->runs() && sound.listens(), "the microphone does not run");
      check(right_microphone(records.index), "records from " + records.name);
      const auto sent = core->packets - packets;
      check(sent >= 45 && sent <= 55,
            "packets in a second: " + std::to_string(sent));
      check(panel->signs().request == core->request(),
            "the person is not told that they are heard");
      ++seen["records"];
    }
    // On to the next storm, or home.
    if (draw.one_in(3)) return leave();
    calm_from = sound.now() + kSecond + draw.up_to(4) * kSecond;
    pressed = counting = false;
  }

  Draw draw;
  MadeSound sound;
  std::shared_ptr<VoicePanel> panel = std::make_shared<VoicePanel>();
  std::shared_ptr<MediaBus> bus =
      std::make_shared<MediaBus>([this] { panel->wake(); });
  Film film{bus};
#ifdef _WIN32
  std::map<VoiceEvent::Kind, std::vector<VoiceEvent>> events;
#endif
  std::unique_ptr<Core> core;
  VoiceChoice choice;
  int64_t calm_from = 0, core_at = 0, storm_at = 0;
  uint64_t last_write = 0, written = 0, packets = 0, turns = 0;
  bool wants = false, pressed = false, counting = false, ended = false;
};

void Core::say(char tag, const std::string& body) {
  const auto length = static_cast<uint16_t>(body.size() + 9);
  const auto note = std::string{static_cast<char>(length >> 8),
                                static_cast<char>(length), tag} +
                    number(1) + body;
  const auto* bytes = reinterpret_cast<const uint8_t*>(note.data());
  check(control_.write(control_.end, bytes, note.size()) ==
            static_cast<intptr_t>(note.size()),
        "the worker does not read");
}
}  // namespace

void wrong(const std::string& what) {
  std::fprintf(stderr, "seed %u, at %.3f s: %s\n", seed,
               history ? double(history->sound.now()) / kSecond : 0,
               what.c_str());
  std::_Exit(1);
}

// In place of the processor: it looks at what it is given.
struct LaliaApm {
  bool paused = true;
  int64_t next = 0;
};
struct LaliaNoise {};

#ifdef _WIN32
VoiceLog voice_log() {
  return {[](const VoiceEvent* event) {
            history->events[event->kind].push_back(*event);
          },
          [](const LaliaNoise*) { return history->counting; }};
}
#endif

extern "C" {
LaliaApm* lalia_apm_create(bool, bool, bool, float, LaliaNoise*) {
  return new LaliaApm;
}
void lalia_apm_destroy(LaliaApm* apm) { delete apm; }
void lalia_apm_switch(LaliaApm*, bool, bool, bool) {}
bool lalia_apm_pause(LaliaApm* apm) {
  apm->paused = true;
  return true;
}
bool lalia_apm_render(LaliaApm*, const float*) { return true; }
bool lalia_apm_capture(LaliaApm* apm, int delay_ms, const float* capture,
                       float* output) {
  const auto& sound = history->sound;
  check(sound.listens() && history->core->request(),
        "sound of a closed microphone");
  // The newest time that this sound can be of.
  const auto now = sound.now() * 48 / 1000;
  const auto turn = MadeSound::kTurn;
  const auto said = static_cast<int64_t>(capture[0] * (1 << 24));
  const auto first = now - ((now - said) % turn + turn) % turn;
  for (size_t i = 0; i < kBlock; ++i)
    check(capture[i] == MadeSound::sound_of(first + static_cast<int64_t>(i)),
          "the sound of the microphone jumps within a block");
  check(first >= sound.oldest(), "sound from before the last break");
  check(std::exchange(apm->paused, false) || first == apm->next,
        "sound of the microphone is missing, and nobody was told");
  apm->next = first + static_cast<int64_t>(kBlock);
  // The whole way, from the speaker's queue to this block.
  const auto way = sound.speaker_delay() + sound.records().latency +
                   sound.now() - MadeSound::recorded_us(apm->next);
  if (history->counting)
    check(std::abs(way - delay_ms * kMs) <= 12 * kMs,
          "the echo control was told " + std::to_string(delay_ms) +
              " ms, and it takes " + std::to_string(way / kMs));
  std::copy_n(capture, kBlock, output);
  return true;
}
float lalia_apm_sure(const LaliaApm*) { return 1; }
float lalia_apm_gain(const LaliaApm*) {
#ifdef _WIN32
  // A quiet voice before the refusal, no voice on the fresh press.
  if (history->core->withdrawn) return history->counting ? NAN : 37.25f;
#endif
  return 20;
}

LaliaNoise* lalia_noise_create(const char*, LaliaNoiseClock) {
  return new LaliaNoise;
}
void lalia_noise_destroy(LaliaNoise* noise) { delete noise; }
void lalia_noise_turn(LaliaNoise*, bool) {}
unsigned char lalia_noise_state(const LaliaNoise*) {
  return LALIA_NOISE_STRONG;
}
void lalia_noise_slowest(const LaliaNoise*, uint32_t us[4]) {
  std::fill_n(us, 4, 0u);
}
}

int main(int argc, char** argv) {
  {
    History denial(1, true);
    history = &denial;
    denial.run();
    history = nullptr;
    check(seen["late refusal and fresh press"] == 1, "no withdrawal");
#ifdef _WIN32
    const auto& noise = denial.events[VoiceEvent::noise];
    check(noise.size() == 2 && noise[0].fields[0] == LALIA_NOISE_STRONG &&
              noise[0].fields[1] == 0 && noise[1].fields[1] == 1 &&
              denial.events[VoiceEvent::noise_end].size() == 1,
          "strong suppression ready, then heard, then final costs");
    const auto& starts = denial.events[VoiceEvent::gain_start];
    const auto& ends = denial.events[VoiceEvent::gain_end];
    check(starts.size() == 2 && starts[0].fields[0] == 0 &&
              starts[0].fields[1] == 150 && starts[1].fields[0] == 1 &&
              starts[1].fields[1] == 300 && ends.size() == 2 &&
              ends[0].fields[0] == 373 && ends[0].fields[1] == 300 &&
              ends[1].fields[0] == INT32_MIN && ends[1].fields[1] == INT32_MIN,
          "measured, clamped and remembered gain, then nothing learned");
    const auto& presses = denial.events[VoiceEvent::press];
    check(presses.size() == 2 && presses[0].fields[2] >= 0 &&
              presses[1].fields[2] >= 0,
          "first packet of both presses");
#endif
    seen.clear();
    std::puts("late refusal and fresh press: ok");
  }
  const auto from = argc > 1 ? std::strtoul(argv[1], nullptr, 10) : 1;
  const auto count = argc > 2 ? std::strtoul(argv[2], nullptr, 10) : 300;
  for (auto i = from; i < from + count; ++i) {
    seed = static_cast<uint32_t>(i);
    History one(seed);
    history = &one;
    one.run();
    history = nullptr;
  }
  for (const auto& [what, times] : seen)
    std::printf("%s: %d\n", what.c_str(), times);
  // A check that never came to the point has checked nothing.
  if (count >= 300)
    for (const char* what :
         {"plays", "records", "no microphone", "waits for a speaker",
          "chosen anew", "speaker lost", "microphone failed",
          "microphone missing", "microphone refused"})
      check(seen[what] >= 5, std::string("hardly ever: ") + what);
  std::puts("# pass 1");
}
