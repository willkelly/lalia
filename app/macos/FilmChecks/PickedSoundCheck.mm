// Real worker and semaphore. Invented PCM, recording line and Opus boundary.
#include "../Runner/PickedSound.h"

#include <algorithm>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace {
void check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "Picked sound: %s\n", what);
  std::abort();
}

struct Signal {
  void (*wake)(void*) = nullptr;
  void* context = nullptr;
  void operator()() const {
    if (wake) wake(context);
  }
};

enum class Fault { none, create, size, hear, pump };
const auto mainThread = std::this_thread::get_id();
std::thread::id worker;
}  // namespace

struct LaliaRecording {
  explicit LaliaRecording(uint64_t id, Fault fault = Fault::none)
      : number(id), fault(fault) {}

  const uint64_t number;
  const Fault fault;
  std::mutex mutex;
  std::condition_variable changed;
  Signal line, pcm;
  bool taken = false, stopped = false, revoked = false;
  bool created = false, destroyed = false, released = false, dropped = false;
  bool holding = false, removing = false;
  bool writable = false;
  size_t available = 1441, read = 0, heard = 0, pending = 0, sent = 0;
  uint64_t last = 0;

  template <class Predicate>
  void wait(Predicate done) {
    std::unique_lock lock(mutex);
    changed.wait(lock, [&] { return done() || dropped; });
    check(done(), "dropped too early");
  }

  void listen(Signal& signal, Signal next) {
    std::unique_lock lock(mutex);
    check(!released && created && !destroyed, "wake outside recorder lifetime");
    if (!next.wake) {
      check(signal.wake && !next.context, "bad unregister");
      if (&signal == &pcm && holding) {
        removing = true;
        changed.notify_one();
        changed.wait(lock, [&] { return !holding; });
      }
    }
    signal = next;
    signal();  // Synchronous, under the endpoint lock.
  }

  void stop() {
    std::lock_guard lock(mutex);
    check(!dropped, "stop after drop");
    stopped = true;
    line();
  }

  void returned() {
    wait([&] { return dropped; });
    check(taken && created == destroyed && released, "ownership");
  }
};

namespace {
LaliaRecording* offered;

LaliaRecording& job(void* data) {
  return *static_cast<LaliaRecording*>(data);
}

bool take(uint64_t session, uint64_t number, LaliaLine* line, LaliaPcm* pcm) {
  if (session != 42 || number != offered->number || offered->taken) return false;
  offered->taken = true;
  line->end = pcm->data = offered;
  line->read = [](void* data, uint8_t*, size_t) -> intptr_t {
    auto& r = job(data);
    std::lock_guard lock(r.mutex);
    return r.stopped ? 0 : -1;
  };
  line->wakes = [](void* data, void (*wake)(void*), void* context) {
    auto& r = job(data);
    r.listen(r.line, {wake, context});
  };
  line->stop = [](void* data) { job(data).stop(); };
  line->drop = [](void* data) {
    auto& r = job(data);
    std::lock_guard lock(r.mutex);
    check(r.released && !r.dropped, "line drop order or count");
    r.dropped = true;
    r.changed.notify_one();
  };
  pcm->read = [](void* data, float* out, size_t frames) -> intptr_t {
    auto& r = job(data);
    std::lock_guard lock(r.mutex);
    check(frames && frames <= 480 && !r.released, "PCM read bound or lifetime");
    if (r.revoked) return -1;
    if (r.fault == Fault::size) return frames + 1;
    const auto count = std::min(frames, r.available - r.read);
    float pairs[480][2];
    for (size_t i = 0; i < count; ++i) {
      const float sample = static_cast<float>(++r.read);
      pairs[i][0] = sample;
      pairs[i][1] = -sample;
    }
    std::memcpy(out, pairs, count * sizeof(pairs[0]));
    return count;
  };
  pcm->wakes = [](void* data, void (*wake)(void*), void* context) {
    auto& r = job(data);
    r.listen(r.pcm, {wake, context});
  };
  pcm->drop = [](void* data) {
    auto& r = job(data);
    std::lock_guard lock(r.mutex);
    check(!r.pcm.wake && !r.line.wake && !r.released && r.created == r.destroyed,
          "PCM drop order or count");
    r.released = true;
  };
  return true;
}

void start(PickedSound& sound, LaliaRecording& r) {
  offered = &r;
  check(sound.record(take, 42, r.number), "valid take");
}
}  // namespace

extern "C" LaliaRecording* lalia_recording_create(const LaliaLine* line, uint64_t number) {
  auto& r = job(line->end);
  std::lock_guard lock(r.mutex);
  check(!r.created && r.number == number, "wrong recording number or duplicate");
  if (worker == std::thread::id{}) worker = std::this_thread::get_id();
  check(worker != mainThread && worker == std::this_thread::get_id(), "more than one worker");
  if (r.fault == Fault::create) return nullptr;
  r.created = true;
  return &r;
}

extern "C" bool lalia_recording_hear(LaliaRecording* r, uint32_t stream,
                                     const float (*pairs)[2], size_t count, uint64_t now) {
  std::lock_guard lock(r->mutex);
  check(std::this_thread::get_id() == worker && stream == 1 && !r->destroyed,
        "hear on wrong thread, stream or recording");
  check(count && count <= 480 && r->heard + count == r->read && now && now >= r->last,
        "frame count or clock");
  r->last = now;
  for (size_t i = 0; i < count; ++i) {
    const float sample = static_cast<float>(++r->heard);
    check(pairs[i][0] == sample && pairs[i][1] == -sample, "stereo order");
  }
  r->pending += count;
  return r->fault != Fault::hear;
}

extern "C" bool lalia_recording_pump(LaliaRecording* r) {
  std::lock_guard lock(r->mutex);
  check(std::this_thread::get_id() == worker && !r->destroyed, "pump outside worker");
  if (r->writable) r->sent += std::exchange(r->pending, 0);
  r->changed.notify_one();
  return r->fault != Fault::pump;
}

extern "C" void lalia_recording_destroy(LaliaRecording* r) {
  std::lock_guard lock(r->mutex);
  check(std::this_thread::get_id() == worker && !r->destroyed && !r->holding &&
            !r->line.wake && !r->pcm.wake,
        "destroy before unregister or twice");
  r->destroyed = true;
}

// No definitions for rest or plays: either call would fail the link.
int main() {
  LaliaRecording a(7), b(8), c(9), last(10);
  {
    PickedSound sound;
    offered = &a;
    check(!sound.record(nullptr, 42, 7) && !sound.record(take, 41, 7) &&
              !sound.record(take, 42, 6) && !a.taken,
          "invalid take");
    start(sound, a);
    check(!sound.record(take, 42, 7), "took twice");
    a.wait([&] { return a.pending == a.available; });
    {
      std::lock_guard lock(a.mutex);
      a.writable = true;
      a.line();  // No more PCM. The pending write must move on a line wake.
    }
    a.wait([&] { return a.sent == a.available; });
    {
      std::lock_guard lock(a.mutex);
      a.writable = false;
      a.available += 13;
      a.pcm();
    }
    a.wait([&] { return a.pending == 13; });
    Signal delayed;
    {
      std::lock_guard lock(a.mutex);
      a.holding = true;
      delayed = a.pcm;  // Admitted before revoke, returning during unregister.
      a.revoked = true;
      a.pcm();
    }
    a.wait([&] { return a.removing; });
    start(sound, b);
    start(sound, c);
    b.returned();
    check(!b.created, "superseded recording started");
    {
      std::lock_guard lock(a.mutex);
      delayed();
      check(!a.destroyed && !a.released && a.pending == 13, "flushed retired sound");
      a.holding = false;
      a.changed.notify_one();
    }
    a.returned();
    c.wait([&] { return c.pending == c.available; });
    c.stop();  // Line loss while otherwise idle.
    c.returned();

    for (auto failure : {Fault::create, Fault::size, Fault::hear, Fault::pump}) {
      LaliaRecording broken(11 + static_cast<unsigned>(failure), failure);
      start(sound, broken);
      broken.returned();
      if (failure == Fault::size) check(!broken.heard, "accepted oversized read");
    }
    LaliaRecording draining(16);
    start(sound, draining);
    draining.wait([&] { return draining.heard == draining.available; });
    sound.stop();
    draining.returned();
    start(sound, last);
    last.wait([&] { return last.heard == last.available; });
  }
  last.returned();
  check(last.stopped, "shutdown left the line open");
  std::puts("Picked sound: stereo, blocked write, late wake, replacement and shutdown");
}
