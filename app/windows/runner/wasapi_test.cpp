// No COM activation, device enumeration or actual audio. The client below
// lends one invented buffer at a time, on WASAPI's terms.
#include "wasapi_sound.h"

#include <algorithm>
#include <array>
#include <cstdio>
#include <cstdlib>
#include <random>

#include "wasapi_events.h"
#include "wasapi_packets.h"

namespace wasapi {
static unsigned reports;
static MicStage reported;
static HRESULT failure;
void mic_failure(MicStage stage, HRESULT result) {
  ++reports;
  reported = stage;
  failure = result;
}
}  // namespace wasapi

namespace {
using namespace wasapi;
using Microsoft::WRL::Make;

void check(bool ok, const char* what, unsigned turn = 0) {
  if (ok) return;
  std::fprintf(stderr, "WASAPI: %s (turn %u)\n", what, turn);
  std::exit(1);
}

class Source : public Callback<IAudioCaptureClient> {
 public:
  std::array<float, 960> samples{};
  UINT32 frames = 0;
  DWORD flags = 0;
  UINT64 stamp = 0;
  HRESULT get = S_OK, release = S_OK;
  bool lent = false;
  unsigned borrows = 0, releases = 0;

  HRESULT STDMETHODCALLTYPE GetBuffer(BYTE** data, UINT32* count, DWORD* state,
                                      UINT64*, UINT64* time) override {
    check(!lent, "second GetBuffer before ReleaseBuffer", borrows);
    if (FAILED(get)) return get;
    if (!frames) return AUDCLNT_S_BUFFER_EMPTY;
    *count = frames;
    *data = flags & AUDCLNT_BUFFERFLAGS_SILENT
                ? nullptr
                : reinterpret_cast<BYTE*>(samples.data());
    *state = flags;
    *time = stamp;
    ++borrows;
    lent = true;
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE ReleaseBuffer(UINT32 count) override {
    check(lent && count == frames, "released wrong packet", borrows);
    ++releases;
    frames = 0;
    lent = false;
    return release;
  }
  HRESULT STDMETHODCALLTYPE GetNextPacketSize(UINT32* count) override {
    *count = frames;
    return S_OK;
  }
};

void history() {
  auto source = Make<Source>();
  Event wake;
  std::mt19937 draw(1547);
  unsigned turn = 0;
  for (unsigned opening = 0; opening < 300; ++opening) {
    {
      Packets packets(*source.Get(), 960, wake.handle);
      UINT64 gate = 1000000;
      packets.start(gate);
      bool began = false;
      for (unsigned n = 0; n < 40; ++n) {
        ++turn;
        check(packets.read() == S_OK && !packets.piece(),
              "empty stream had sound", turn);
        const bool old = draw() % 8 == 0;
        const bool timed = draw() % 5 != 0;
        const bool silent = draw() % 3 == 0;
        const bool gap = draw() % 4 == 0;
        const auto frames = 48 * (1 + draw() % 20);
        source->stamp = old ? gate - 1 : gate + n * 200000;
        source->frames = frames;
        source->flags = 0;
        if (!timed) source->flags |= AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR;
        if (silent) source->flags |= AUDCLNT_BUFFERFLAGS_SILENT;
        if (gap) source->flags |= AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY;
        const float marker = static_cast<float>(turn);
        source->samples.fill(marker);
        check(packets.read() == S_OK, "could not read packet", turn);
        const auto part = packets.piece();
        if (timed ? old : !began) {
          check(!part && !source->lent,
                "unproven first packet or stale packet escaped", turn);
          check(wake.signaled(), "next packet stranded", turn);
          continue;
        }
        check(part && part->samples == frames && packets.measured(),
              "lost packet or no timing after first timestamp", turn);
        for (unsigned repeats = 1 + draw() % 4; repeats; --repeats) {
          check(packets.read() == S_OK, "could not peek again", turn);
          const auto again = packets.piece();
          check(again && again->sound == part->sound &&
                    again->samples == part->samples,
                "peek changed the borrowed packet", turn);
        }
        if (gap && began) {
          check(!part->sound, "discontinuity played as sound", turn);
        } else {
          check(part->sound &&
                    std::all_of(part->sound, part->sound + frames, [&](float x) {
                      return x == (silent ? 0 : marker);
                    }),
                "wrong samples or silence treated as a hole", turn);
        }
        began = true;
        if (n == 39) break;  // Close while holding the piece.
        if (gap || draw() % 6 == 0) {
          check(packets.discard() == S_OK && !packets.piece() &&
                    !packets.measured() &&
                    !packets.delay(source->stamp + 300000),
                "flush retained samples or time", turn);
          gate += 10000000;
          packets.start(gate);
          began = false;
        } else {
          check(packets.release() == S_OK && !packets.piece(),
                "consumed packet survived", turn);
          const auto delay = packets.delay(source->stamp + 300000);
          if (timed) {
            check(delay && *delay == 30000 - frames / 48 * 1000,
                  "wrong age of packet end", turn);
          } else {
            check(!delay, "bad timestamp reused a previous time", turn);
          }
        }
        check(!source->lent && wake.signaled(), "next packet stranded", turn);
      }
    }
    check(!source->lent && source->borrows == source->releases,
          "borrow survived close", turn);
    wake.signaled();  // Consume the last release wake.
  }
}

void errors() {
  auto source = Make<Source>();
  Event wake;
  {
    Packets packets(*source.Get(), 480, wake.handle);
    source->get = AUDCLNT_E_DEVICE_INVALIDATED;
    check(packets.read() == source->get && !packets.piece(),
          "failed borrow appeared empty");
    source->get = S_OK;
    source->frames = 480;
    source->release = AUDCLNT_E_DEVICE_INVALIDATED;
    check(packets.read() == S_OK && packets.release() == source->release,
          "failed release reported success");
  }
  check(source->releases == 1, "release retried on close");
  using Why = SoundStream::Why;
  check(reason(E_ACCESSDENIED) == Why::kRefused &&
            reason(AUDCLNT_E_DEVICE_INVALIDATED) == Why::kMissing &&
            reason(kMissing) == Why::kMissing &&
            reason(AUDCLNT_E_UNSUPPORTED_FORMAT) == Why::kBroken,
        "wrong failure reason");
  check(refused(devices::DeviceAccessStatus_DeniedByUser) &&
            refused(devices::DeviceAccessStatus_DeniedBySystem) &&
            !refused(devices::DeviceAccessStatus_Allowed),
        "wrong microphone access");
}

void playback() {
  Playback played;
  check(!played.emptied(0), "dry before first write");
  played.written = 2880;
  check(!played.emptied(480), "dry with a block left");
  check(played.delay(9600, 384000, 75000) == 42500,
        "wrong device frequency or stream latency");
  check(!played.delay(0, 0, 75000) && !played.delay(0, 48000, -1),
        "invented missing time");
  check(played.emptied(0) && !played.emptied(0) &&
            !played.delay(0, 48000, 0),
        "dry more than once or old timing survived");
  played.origin = 600000;
  played.dry = false;
  played.written = 480;
  check(played.delay(600240, 48000, 0) == 5000 &&
            !played.delay(599999, 48000, 0),
        "wrong delay after underrun");
}

struct Watch {
  std::shared_ptr<AccessChange> change = std::make_shared<AccessChange>();
  MicStage fault = MicStage::factory;
  HRESULT error = S_OK;
  bool active = false;

  HRESULT step(MicStage stage) {
    if (stage == fault && FAILED(error)) return error;
    if (stage == MicStage::subscribe) active = true;
    return S_OK;
  }
  void unwatch() { active = false; }
  bool watching() const { return active; }
};

void microphone() {
  for (const auto stage : {MicStage::factory, MicStage::information,
                           MicStage::handler, MicStage::subscribe,
                           MicStage::status}) {
    for (const HRESULT result : {REGDB_E_CLASSNOTREG, E_NOTIMPL, E_FAIL,
                                 E_OUTOFMEMORY, E_ACCESSDENIED}) {
      Watch watch;
      watch.fault = stage;
      watch.error = result;
      reports = 0;
      unsigned opened = 0;
      const auto answer = open_input(watch, [&] {
        ++opened;
        return S_OK;
      });
      const bool denied = result == E_ACCESSDENIED;
      check(answer == (denied ? E_ACCESSDENIED : S_OK) &&
                opened == (denied ? 0u : 1u) && !watch.watching(),
            "watch decided an opening without a denial");
      check(reports == 1 && reported == stage && failure == result,
            "watch failure missing or repeated");
    }
  }
  Watch broken;
  broken.error = E_NOTIMPL;
  check(open_input(broken, [] { return AUDCLNT_E_UNSUPPORTED_FORMAT; }) ==
            AUDCLNT_E_UNSUPPORTED_FORMAT,
        "lost the actual WASAPI result");
  for (const auto status : {devices::DeviceAccessStatus_DeniedByUser,
                            devices::DeviceAccessStatus_DeniedBySystem}) {
    Watch watch;
    check(open_input(watch, [] { return S_OK; }) == S_OK && watch.watching(),
          "watch did not start");
    watch.change->changed(S_OK, status);
    check(access_update(watch) == E_ACCESSDENIED && watch.change->denied,
          "late denial did not end capture");
  }
  Watch lost;
  check(open_input(lost, [] { return S_OK; }) == S_OK, "watch failed");
  reports = 0;
  lost.change->changed(E_NOTIMPL, devices::DeviceAccessStatus_DeniedByUser);
  check(access_update(lost) == S_OK && !lost.watching() &&
            access_update(lost) == S_OK && reports == 1 &&
            reported == MicStage::changed && failure == E_NOTIMPL,
        "unreadable notification stopped capture or kept waking it");
}

void events() {
  AccessChange first, next;
  first.changed(S_OK, devices::DeviceAccessStatus_DeniedBySystem);
  first.changed(S_OK, devices::DeviceAccessStatus_Allowed);
  check(first.stopped.signaled() && first.denied && !next.stopped.signaled(),
        "access withdrawal escaped its opening");
  next.changed(E_FAIL, devices::DeviceAccessStatus_DeniedByUser);
  check(next.stopped.signaled() && !next.denied,
        "unreadable access became a refusal");
  AccessChange policy;
  policy.changed(S_OK, devices::DeviceAccessStatus_Allowed);
  check(!policy.stopped.signaled(), "allowed input stopped");
  policy.changed(HRESULT_FROM_WIN32(ERROR_ACCESS_DISABLED_BY_POLICY),
                 devices::DeviceAccessStatus_Allowed);
  check(policy.stopped.signaled() && policy.denied,
        "access error lost its reason");
  auto changes = Make<Changes>();
  changes->OnDefaultDeviceChanged(eRender, eCommunications, L"calls");
  check(!changes->dirty.signaled(), "followed communications default");
  changes->OnDefaultDeviceChanged(eCapture, eConsole, L"ordinary");
  check(changes->dirty.signaled(), "missed ordinary default");
  auto old = Make<SessionEvents>();
  auto current = Make<SessionEvents>();
  old->OnSessionDisconnected(DisconnectReasonDeviceRemoval);
  check(old->disconnected.signaled() && !old->shutdown &&
            !current->disconnected.signaled(),
        "old session loss reached the next opening");
  current->OnSessionDisconnected(DisconnectReasonServerShutdown);
  check(current->disconnected.signaled() && current->shutdown,
        "audio service loss missed");
  auto port = wasapi_sound();
  port->wake();
  check(port->wait(true) && port->wait(false) &&
            port->link() == SoundSystem::Link::kNone,
        "worker wake before connect");
}
}  // namespace

int main() {
  history();
  errors();
  playback();
  events();
  microphone();
  std::puts("WASAPI: 12000 synthetic packet turns, errors, clocks and events");
}
