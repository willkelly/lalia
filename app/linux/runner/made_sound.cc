#include "made_sound.h"

#include <algorithm>
#include <utility>

namespace {
constexpr int64_t kMs = 1000;
}

MadeSound::MadeSound(Draw& draw, std::function<void()> others)
    : draw_(draw), others_(std::move(others)) {}

uint32_t MadeSound::add(bool speaker, VoiceDevice device, bool refuses) {
  auto& all = speaker ? world_.outputs : world_.inputs;
  all.emplace(++last_, std::move(device));
  refusing_[last_] = refuses;
  read();
  return last_;
}

void MadeSound::remove(bool speaker, uint32_t index) {
  auto& all = speaker ? world_.outputs : world_.inputs;
  auto& standard = speaker ? world_.output : world_.input;
  if (all.at(index).name == standard) standard.clear();
  all.erase(index);
  auto& at = speaker ? speaker_.at : microphone_.at;
  if (at.state == Stream::State::kReady && at.index == index) lose(speaker);
  read();
}

void MadeSound::reshape(bool speaker, uint32_t index) {
  auto& device = (speaker ? world_.outputs : world_.inputs).at(index);
  device.stereo = !device.stereo;
  read();
}

void MadeSound::standard(bool speaker, const std::string& name) {
  (speaker ? world_.output : world_.input) = name;
  read();
}

void MadeSound::cut() {
  if (link_ == Link::kNone) return;
  link_ = Link::kGone;
  lose(true);
  lose(false);
  woken_ = true;
}

void MadeSound::lose(bool speaker) {
  auto& at = speaker ? speaker_.at : microphone_.at;
  if (at.state == Stream::State::kClosed) return;
  at.lost = true;
  woken_ = true;
}

int64_t MadeSound::speaker_delay() const {
  return recorded_us(speaker_.held) + speaker_.at.latency;
}

bool MadeSound::connect() {
  if (link_ != Link::kNone) wrong("connected twice");
  if (trial) {
    now_ = read_clock();
    if (trial->output) {
      world_.outputs = trial->output->devices().outputs;
      world_.output = trial->output->devices().output;
    }
    list_ = world_;
    link_ = Link::kReady;
    known_ = changed_ = true;
    wake();
    return true;
  }
  link_ = Link::kComing;
  links_ = now_ + draw_.up_to(20 * kMs);
  return true;
}

void MadeSound::disconnect() {
  microphone_.close();
  speaker_.close();
  link_ = Link::kNone;
  list_ = {};
  known_ = reading_ = dirty_ = changed_ = false;
}

void MadeSound::read() {
  if (link_ != Link::kReady) return;
  if (reading_) {
    dirty_ = true;
    return;
  }
  reading_ = true;
  lists_ = now_ + draw_.up_to(20 * kMs);
}

bool MadeSound::wait(bool sleeps) {
  ++turns_;
  if (trial) {
    if (trial->output) {
      if (!trial->output->wait(sleeps)) return false;
    } else if (sleeps) {
      trial->wait();
    }
    step(read_clock() - now_);
    return true;
  }
  // Its own work takes time as well, and at times the computer is busy.
  step(20 + std::exchange(stall_, 0));
  if (sleeps)
    while (!woken_) step(kMs);
  woken_ = false;
  return true;
}

void MadeSound::step(int64_t us) {
  now_ += us;
#ifdef __linux__
  if (due && now_ >= due) woken_ = true;
  if (idle) return others_();
#endif
  if (link_ == Link::kComing && now_ >= links_) {
    link_ = Link::kReady;
    woken_ = true;
    read();
  }
  if (reading_ && now_ >= lists_) {
    reading_ = false;
    if (std::exchange(dirty_, false)) {
      read();
    } else {
      changed_ |= !known_ || !(list_ == world_);
      list_ = world_;
      known_ = woken_ = true;
    }
  }
  opens(speaker_.at, world_.outputs, world_.output);
  opens(microphone_.at, world_.inputs, world_.input);
  for (auto* at : {&speaker_.at, &microphone_.at}) {
    // A time that has come wakes the worker once.
    for (auto* due : {&at->wakes, &at->times})
      if (*due > now_ - us && *due <= now_) woken_ = true;
  }
  play(us);
  record();
  others_();
}

void MadeSound::opens(Stream& at, const VoiceDevices& all,
                      const std::string& standard) {
  if (at.state != Stream::State::kOpening || now_ < at.opens) return;
  woken_ = true;
  // Without a default of its own the system takes the first one.
  const auto& name = at.asked.empty() ? standard : at.asked;
  const auto found = std::find_if(all.begin(), all.end(), [&](const auto& it) {
    return name.empty() ? !it.second.monitor : it.second.name == name;
  });
  at.state = Stream::State::kFailed;
  if (at.lost) return;
  if (found == all.end()) {
    at.why = SoundStream::Why::kMissing;
  } else if (refusing_.at(found->first)) {
    at.why = SoundStream::Why::kRefused;
  } else {
    at.state = Stream::State::kReady;
    at.index = found->first;
    at.name = found->second.name;
    if (trial) return;
    at.latency = 5 * kMs + draw_.up_to(40) * kMs;
    if (draw_.one_in(4)) at.wakes = now_ + draw_.up_to(500 * kMs);
  }
}

void MadeSound::play(int64_t us) {
  if (frozen) return;
  auto& it = speaker_;
  if (!it.ready() || it.at.lost || now_ < it.at.wakes || !it.plays) return;
  const auto before = kHeld - it.held;
  it.held -= sample() - (now_ - us) * 48 / 1000;
  if (std::exchange(it.dry, false)) it.held = 0;
  if (it.held <= 0) {
    it.held = 0;
    it.plays = false;
    it.at.broke = it.at.runs;
    woken_ = true;
  }
  if (before < 480 && kHeld - it.held >= 480) woken_ = true;
}

void MadeSound::record() {
  auto& it = microphone_;
  if (!it.listens || it.at.lost || now_ < it.at.wakes) {
    it.recorded = input_sample();
    return;
  }
  if (slow_input) {
    it.at.latency = 5 * kMs;
    const size_t count = recorded_ ? 512 : 3;
    if (input_sample() - it.recorded >= static_cast<int64_t>(count)) {
      // One bad reading, on a fragment containing a packet's first sample.
      if (recorded_ == 1000) it.at.latency += 250 * kMs;
      it.parts.push_back({it.recorded, count, false});
      it.recorded += static_cast<int64_t>(count);
      ++recorded_;
      woken_ = true;
    }
    return;
  }
  // It gives whole pieces, at times several at once.
  while (sample() - it.recorded >= it.burst * 480) {
    for (auto n = std::exchange(it.burst, 1); n > 0; --n) {
      it.parts.push_back({it.recorded, 480, std::exchange(it.hole, false)});
      it.recorded += 480;
      ++recorded_;
    }
    woken_ = true;
  }
  while (it.parts.size() * 480 > static_cast<size_t>(kKept)) {
    if (it.lent) wrong("a piece was kept while the worker waited");
    it.parts.pop_front();
    it.at.broke = true;
  }
}

template <class Kind>
bool MadeSound::Made<Kind>::open(const char* name) {
  if (at.state != Stream::State::kClosed) wrong("a stream was opened twice");
  if (all_.link_ != Link::kReady) wrong("opened without a connection");
  at.state = Stream::State::kOpening;
  if (name) at.asked = name;
  if (all_.trial) {
    all_.wake();
    return true;
  }
  const bool slow = all_.draw_.one_in(5);
  at.opens = all_.now_ + kMs + all_.draw_.up_to(slow ? 400 : 20) * kMs;
  return true;
}

template <class Kind>
bool MadeSound::Made<Kind>::measure() {
  used("measure");
  at.times = all_.now_ + kMs + all_.draw_.up_to(30) * kMs;
  return true;
}

void MadeSound::MadeSpeaker::close() {
  Made::close();
  held = 0;
  plays = dry = false;
}

std::optional<int64_t> MadeSound::MadeSpeaker::delay_us() const {
  if (!ready() || !measured()) return {};
  return all_.speaker_delay();
}

std::optional<size_t> MadeSound::MadeSpeaker::room() {
  used("room");
  if (at.lost) return {};
  if (all_.frozen) return 0;
  return static_cast<size_t>(kHeld - held);
}

bool MadeSound::MadeSpeaker::write(const float (&block)[480][2]) {
  used("write");
  if (held + 480 > kHeld) wrong("the speaker was given more than it takes");
  if (all_.trial && all_.trial->hear) all_.trial->hear(block);
  held += 480;
  ++written;
  plays |= held >= kBegins;
  return !at.lost;
}

void MadeSound::MadeMicrophone::close() {
  Made::close();
  parts.clear();
  listens = lent = hole = false;
  burst = 1;
}

std::optional<int64_t> MadeSound::MadeMicrophone::delay_us() const {
  if (!ready() || !measured()) return {};
  return at.latency;
}

bool MadeSound::MadeMicrophone::listen() {
  used("listen");
  if (std::exchange(listens, true)) return flush();
  // Nothing was recorded yet, so nothing can be on its way.
  recorded = oldest = all_.input_sample();
  return !at.lost;
}

bool MadeSound::MadeMicrophone::flush() {
  used("flush");
  if (lent) wrong("flushed while a piece was lent");
  parts.clear();
  recorded = oldest = all_.input_sample();
  return !at.lost;
}

std::optional<size_t> MadeSound::MadeMicrophone::waiting() {
  used("waiting");
  if (at.lost) return {};
  size_t sum = 0;
  for (const auto& part : parts) sum += part.samples;
  return sum;
}

std::optional<Microphone::Piece> MadeSound::MadeMicrophone::piece() {
  used("piece");
  if (parts.empty()) wrong("asked for a piece where none waits");
  lent = true;
  const auto& part = parts.front();
  sound.resize(part.samples);
  for (size_t i = 0; i < part.samples; ++i) {
    const auto n = part.first + static_cast<int64_t>(i);
    sound[i] = all_.trial ? all_.trial->sample(n) : sound_of(n);
  }
  return Piece{part.hole ? nullptr : sound.data(), part.samples};
}

bool MadeSound::MadeMicrophone::next() {
  used("next");
  if (!std::exchange(lent, false)) wrong("gave back a piece it does not have");
  parts.pop_front();
  return !at.lost;
}
