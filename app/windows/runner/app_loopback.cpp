#include "app_loopback.h"

#include <audioclient.h>
#include <audioclientactivationparams.h>

#include <array>
#include <atomic>
#include <chrono>

#include "app_sound_recording.h"

namespace app_sound {
namespace {
using namespace std::chrono;

uint64_t now() {
  return duration_cast<microseconds>(steady_clock::now().time_since_epoch())
      .count();
}

// A late completion owns only its event. In particular it cannot touch
// the channel, a released client, or a new recording.
class Activated final
    : public Microsoft::WRL::RuntimeClass<
          Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,
          IActivateAudioInterfaceCompletionHandler, Microsoft::WRL::FtmBase> {
 public:
  std::shared_ptr<Event> event;
  std::atomic<bool> ready{false};

  HRESULT STDMETHODCALLTYPE
  ActivateCompleted(IActivateAudioInterfaceAsyncOperation*) override {
    ready = true;
    event->signal();
    return S_OK;
  }
};

class Activation {
 public:
  bool begin(uint32_t pid, const std::shared_ptr<Event>& event) {
    using Activate = decltype(&ActivateAudioInterfaceAsync);
    static const auto library =
        LoadLibraryExW(L"mmdevapi.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    static const auto activate =
        library ? reinterpret_cast<Activate>(reinterpret_cast<void*>(
                      GetProcAddress(library, "ActivateAudioInterfaceAsync")))
                : nullptr;
    if (!activate || !pid || !completed || !event->value) return false;
    completed->event = event;
    AUDIOCLIENT_ACTIVATION_PARAMS params{};
    params.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
    params.ProcessLoopbackParams.TargetProcessId = pid;
    params.ProcessLoopbackParams.ProcessLoopbackMode =
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE;
    PROPVARIANT value{};
    value.vt = VT_BLOB;
    value.blob.cbSize = sizeof(params);
    value.blob.pBlobData = reinterpret_cast<BYTE*>(&params);
    return SUCCEEDED(activate(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                              __uuidof(IAudioClient), &value, completed.Get(),
                              &operation_));
  }

  bool finish() {
    HRESULT result = E_FAIL;
    ComPtr<IUnknown> object;
    return SUCCEEDED(operation_->GetActivateResult(&result, &object)) &&
           SUCCEEDED(result) && object && SUCCEEDED(object.As(&client));
  }

  ComPtr<Activated> completed = Make<Activated>();
  ComPtr<IAudioClient> client;

 private:
  ComPtr<IActivateAudioInterfaceAsyncOperation> operation_;
};

void CALLBACK exited(void* data, BOOLEAN) {
  static_cast<Event*>(data)->signal();
}

class Tap {
 public:
  explicit Tap(Identity source) : root(source), owner_(root.pid) {}
  ~Tap() {
    if (watch_) UnregisterWaitEx(watch_, INVALID_HANDLE_VALUE);
    if (capture_) activation_.client->Stop();
  }

  bool watch(Event& ended) {
    return live() &&
           RegisterWaitForSingleObject(&watch_, owner_.value, exited, &ended,
                                       INFINITE, WT_EXECUTEONLYONCE);
  }

  bool start(const std::shared_ptr<Event>& event) {
    return live() && activation_.begin(root.pid, event);
  }

  bool live() const { return owner_.live(root); }

  // Activation can complete after a tree change. Complete it stopped,
  // then require another snapshot before the client is allowed to start.
  bool complete() const {
    return !activation_.client && activation_.completed->ready;
  }

  bool accept() { return live() && activation_.finish() && live(); }

  // One event can stand for several packets. Check revocation between them.
  template <class Changed>
  bool drain(Recording& recording, HANDLE audio, Changed dirty) {
    if (!live()) return false;
    if (!capture_) {
      if (!activation_.client) return true;
      if (dirty()) return true;
      const WAVEFORMATEX stereo{
          WAVE_FORMAT_IEEE_FLOAT, 2, 48000, 48000 * 8, 8, 32, 0};
      auto& client = activation_.client;
      if (FAILED(client->Initialize(
              AUDCLNT_SHAREMODE_SHARED,
              AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
              0, 0, &stereo, nullptr)) ||
          FAILED(client->SetEventHandle(audio)) ||
          FAILED(client->GetService(IID_PPV_ARGS(&capture_))) || !live() ||
          !recording.open() || FAILED(client->Start()))
        return false;
    }
    while (!dirty()) {
      UINT32 count = 0;
      if (FAILED(capture_->GetNextPacketSize(&count))) return false;
      if (!count) return true;
      BYTE* bytes = nullptr;
      DWORD flags = 0;
      const auto result =
          capture_->GetBuffer(&bytes, &count, &flags, nullptr, nullptr);
      if (result == AUDCLNT_S_BUFFER_EMPTY) return true;
      if (result != S_OK) return false;
      const bool silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0;
      if (silent) silence_.assign(count, {});
      const auto* pairs =
          silent ? reinterpret_cast<const float (*)[2]>(silence_.data())
                 : reinterpret_cast<const float (*)[2]>(bytes);
      const bool discard = dirty();
      const bool ok = discard || (live() && pairs &&
                                  recording.hear(root, pairs, count, now()));
      if (FAILED(capture_->ReleaseBuffer(count)) || !ok) return false;
      if (discard) return true;
    }
    return true;
  }

  const Identity root;

 private:
  Owner owner_;
  HANDLE watch_ = nullptr;
  Activation activation_;
  ComPtr<IAudioCaptureClient> capture_;
  std::vector<std::array<float, 2>> silence_;
};

void wake(void* data) { static_cast<Event*>(data)->signal(); }
}  // namespace

bool supported(HANDLE cancelled) {
  // Version alone does not establish support (for example under Wine).
  using Version = LONG(WINAPI*)(OSVERSIONINFOW*);
  const auto version = reinterpret_cast<Version>(reinterpret_cast<void*>(
      GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "RtlGetVersion")));
  OSVERSIONINFOW os{};
  os.dwOSVersionInfoSize = sizeof(os);
  // OBS also probes from Windows 10 2004, before the documented build 20348.
  if (!version || version(&os) != 0 || os.dwBuildNumber < 19041) return false;
  const auto event = std::make_shared<Event>();
  Activation probe;
  // No Initialize, GetService or Start on the probe. No samples are read.
  if (!probe.begin(GetCurrentProcessId(), event)) return false;
  HANDLE events[] = {cancelled, event->value};
  return WaitForMultipleObjects(2, events, FALSE, INFINITE) ==
             WAIT_OBJECT_0 + 1 &&
         probe.finish();
}

void record(const LaliaLine& line, uint64_t number,
            std::optional<Identity> choice, const Event* window_closed) {
  Event bell, ended;
  if (!bell.value || !ended.value) return line.stop(line.end);
  Recording recording(line, number, wake, &bell);
  if (!recording.open()) return;
  auto audio = std::make_shared<Event>();
  if (!audio->value) return;
  std::unique_ptr<Tap> selected;
  if (choice) {
    selected = std::make_unique<Tap>(*choice);
    if (!selected->watch(ended)) return;
  }
  std::unique_ptr<Sources> sources;
  std::map<uint32_t, std::unique_ptr<Tap>> taps;
  auto closed = [&] {
    return !recording.open() || (selected && !selected->live()) ||
           (window_closed && window_closed->signaled());
  };
  auto changed_since_read = [&] {
    return closed() || ended.signaled() || sources->changes->dirty.signaled();
  };
  for (;;) {
    ResetEvent(bell.value);
    if (closed()) return;
    ResetEvent(audio->value);
    for (auto& entry : taps) {
      auto& tap = *entry.second;
      if (tap.complete()) {
        if (!tap.accept()) return;
        sources.reset();
      }
    }
    if (!sources || changed_since_read()) {
      ResetEvent(ended.value);
      auto next = std::make_unique<Sources>();
      if (!next->read(closed)) return;
      sources = std::move(next);
      if (changed_since_read()) {
        sources.reset();
        continue;
      }
      if (!recording.update(sources->tree, choice, now())) return;
      std::map<uint32_t, std::unique_ptr<Tap>> keep;
      for (const auto& app : recording.apps()) {
        if (!app.plays) continue;
        auto& tap = keep[app.root.pid];
        tap = std::move(taps[app.root.pid]);
        if (!tap) {
          tap = std::make_unique<Tap>(app.root);
          if ((!choice && !tap->watch(ended)) || !tap->start(audio)) return;
        }
        if (!tap->live() || !(tap->root == app.root)) return;
      }
      taps = std::move(keep);
    }
    if (!recording.pump()) return;
    for (const auto& app : recording.apps()) {
      if (changed_since_read()) break;
      if (app.plays &&
          !taps.at(app.root.pid)
               ->drain(recording, audio->value, changed_since_read))
        return;
    }
    if (changed_since_read()) continue;
    HANDLE events[] = {bell.value, ended.value, sources->changes->dirty.value,
                       audio->value,
                       window_closed ? window_closed->value : nullptr};
    if (WaitForMultipleObjects(window_closed ? 5 : 4, events, FALSE, INFINITE) ==
        WAIT_FAILED)
      return;
  }
}
}  // namespace app_sound
