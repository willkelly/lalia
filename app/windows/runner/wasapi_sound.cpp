#include "wasapi_sound.h"

#include <windows.h>
// INITGUID suppresses COM's usual inclusion of cguid.h. Declare GUID_NULL
// before the audio headers make it an __uuidof expression and WRL needs it.
#include <objbase.h>
#include <cguid.h>
#include <initguid.h>
#include <propsys.h>
#include <functiondiscoverykeys_devpkey.h>
#include <mmdeviceapi.h>
#include <roapi.h>
#include <wrl/wrappers/corewrappers.h>

#include <algorithm>
#include <cstring>
#include <utility>

#include "wasapi_events.h"
#include "wasapi_packets.h"

namespace wasapi {
namespace {
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Make;

// DeviceAccessInformation is in Windows 10. A denied desktop capture can
// otherwise look exactly like a quiet room. Only an input opening asks.
class Access {
 public:
  HRESULT watch() {
    using Handler = ABI::Windows::Foundation::ITypedEventHandler<
        devices::DeviceAccessInformation*, devices::DeviceAccessChangedEventArgs*>;
    ComPtr<devices::IDeviceAccessInformationStatics> factory;
    auto result = RoGetActivationFactory(
        Microsoft::WRL::Wrappers::HStringReference(
            RuntimeClass_Windows_Devices_Enumeration_DeviceAccessInformation)
            .Get(),
        IID_PPV_ARGS(&factory));
    if (FAILED(result)) return result;
    result = factory->CreateFromDeviceClass(devices::DeviceClass_AudioCapture,
                                            &info_);
    if (FAILED(result)) return result;
    auto handler = Microsoft::WRL::Callback<Handler>(
        [event = change](devices::IDeviceAccessInformation*,
                         devices::IDeviceAccessChangedEventArgs* args) -> HRESULT {
          devices::DeviceAccessStatus status{};
          const auto read = args->get_Status(&status);
          return event->changed(read, status);
        });
    if (!handler || !change->stopped.handle) return E_OUTOFMEMORY;
    result = info_->add_AccessChanged(handler.Get(), &token_);
    if (FAILED(result)) return result;
    watching_ = true;
    devices::DeviceAccessStatus status;
    result = info_->get_CurrentStatus(&status);
    if (FAILED(result)) return result;
    return refused(status) ? E_ACCESSDENIED : S_OK;
  }
  ~Access() {
    if (watching_) info_->remove_AccessChanged(token_);
  }
  std::shared_ptr<AccessChange> change = std::make_shared<AccessChange>();

 private:
  ComPtr<devices::IDeviceAccessInformation> info_;
  EventRegistrationToken token_{};
  bool watching_ = false;
};

std::string utf8(LPCWSTR text) {
  if (!text) return {};
  const auto bytes = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text,
                                         -1, nullptr, 0, nullptr, nullptr);
  if (!bytes) return {};
  std::string converted(bytes, '\0');
  if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text, -1,
                           converted.data(), bytes, nullptr, nullptr))
    return {};
  converted.pop_back();
  return converted;
}

std::string id(IMMDevice& endpoint) {
  LPWSTR text = nullptr;
  if (FAILED(endpoint.GetId(&text))) return {};
  auto name = utf8(text);
  CoTaskMemFree(text);
  return name;
}

// Read the shared format from the property store. Activating an audio client
// just to list microphones would touch devices nobody asked to use.
bool describe(IMMDevice& endpoint, VoiceDevice& device) {
  device.name = id(endpoint);
  ComPtr<IPropertyStore> properties;
  if (device.name.empty() ||
      FAILED(endpoint.OpenPropertyStore(STGM_READ, &properties)))
    return false;
  PROPVARIANT value{};
  if (SUCCEEDED(properties->GetValue(PKEY_Device_FriendlyName, &value)) &&
      value.vt == VT_LPWSTR)
    device.label = utf8(value.pwszVal);
  PropVariantClear(&value);
  if (device.label.empty()) device.label = device.name;

  if (SUCCEEDED(properties->GetValue(PKEY_AudioEndpoint_FormFactor, &value)) &&
      value.vt == VT_UI4) {
    const auto form = value.ulVal;
    device.headset = form == Headset || form == Headphones || form == Handset;
    device.port = std::to_string(form);
  }
  PropVariantClear(&value);
  if (SUCCEEDED(properties->GetValue(PKEY_AudioEngine_DeviceFormat, &value)) &&
      value.vt == VT_BLOB && value.blob.cbSize >= sizeof(WAVEFORMATEX)) {
    WAVEFORMATEXTENSIBLE wave{};
    std::memcpy(&wave, value.blob.pBlobData,
                std::min<size_t>(sizeof(wave), value.blob.cbSize));
    const auto& format = wave.Format;
    const auto mask = format.wFormatTag == WAVE_FORMAT_EXTENSIBLE
                          ? wave.dwChannelMask
                          : 0;
    device.stereo = mask ? (mask & 3) == 3 : format.nChannels >= 2;
    device.port += ":" + std::to_string(format.nSamplesPerSec) + ":" +
                   std::to_string(format.nChannels) + ":" + std::to_string(mask);
  }
  PropVariantClear(&value);
  return true;
}

struct Endpoints {
  VoiceSystem devices;
  std::map<uint32_t, ComPtr<IMMDevice>> by_index;
  uint32_t next = 0;

  bool read(IMMDeviceEnumerator& source, EDataFlow flow,
            const VoiceDevices& previous) {
    auto& all = flow == eRender ? devices.outputs : devices.inputs;
    auto& standard = flow == eRender ? devices.output : devices.input;
    ComPtr<IMMDevice> endpoint;
    auto result = source.GetDefaultAudioEndpoint(flow, kOrdinary, &endpoint);
    if (SUCCEEDED(result)) {
      standard = id(*endpoint.Get());
      if (standard.empty()) return false;
    } else if (result != kMissing) {
      return false;
    }
    ComPtr<IMMDeviceCollection> collection;
    UINT count = 0;
    if (FAILED(source.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE,
                                         &collection)) ||
        FAILED(collection->GetCount(&count)))
      return false;
    for (UINT n = 0; n < count; ++n) {
      VoiceDevice device{};
      if (FAILED(collection->Item(n, &endpoint)) ||
          !describe(*endpoint.Get(), device))
        return false;
      auto old = std::find_if(previous.begin(), previous.end(), [&](auto& it) {
        return it.second.name == device.name;
      });
      const auto index = old == previous.end() ? next++ : old->first;
      if (index >= kNotConnected) return false;
      by_index.emplace(index, std::move(endpoint));
      all.emplace(index, std::move(device));
    }
    return true;
  }
};

// One session per opening. Release the capture/render service before the
// client, and the event handle after it.
struct Client {
  Event audio;
  ComPtr<SessionEvents> events = Make<SessionEvents>();
  ComPtr<IAudioClient> client;
  ComPtr<IAudioSessionControl> session;
  UINT32 capacity = 0;
  bool started = false, subscribed = false;

  HRESULT open(IMMDevice& endpoint, bool output) {
    if (!audio.handle || !events || !events->disconnected.handle)
      return E_OUTOFMEMORY;
    auto result = endpoint.Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr,
                                    &client);
    if (FAILED(result)) return result;
    const WORD channels = output ? 2 : 1;
    const WORD stride = channels * 4;
    const WAVEFORMATEX format{WAVE_FORMAT_IEEE_FLOAT, channels, kRate,
                              kRate * stride, stride, 32, 0};
    const DWORD flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK |
                        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
                        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    result = client->Initialize(AUDCLNT_SHAREMODE_SHARED, flags,
                                output ? 600000 : 1200000, 0, &format, nullptr);
    if (FAILED(result)) return result;
    result = client->GetBufferSize(&capacity);
    if (FAILED(result)) return result;
    if (!capacity || (output && capacity < kBlock)) return E_UNEXPECTED;
    result = client->SetEventHandle(audio.handle);
    if (FAILED(result)) return result;
    result = client->GetService(IID_PPV_ARGS(&session));
    if (FAILED(result)) return result;
    result = session->RegisterAudioSessionNotification(events.Get());
    subscribed = SUCCEEDED(result);
    return result;
  }

  ~Client() {
    if (started) client->Stop();
    if (subscribed) session->UnregisterAudioSessionNotification(events.Get());
  }
};

struct Output : Client {
  ComPtr<IAudioRenderClient> render;
  ComPtr<IAudioClock> clock;
  UINT64 frequency = 0;
  REFERENCE_TIME latency = -1;
  Playback count;

  HRESULT prepare(IMMDevice& endpoint, HANDLE) {
    auto result = open(endpoint, true);
    if (FAILED(result)) return result;
    result = client->GetService(IID_PPV_ARGS(&render));
    if (FAILED(result)) return result;
    result = client->GetService(IID_PPV_ARGS(&clock));
    if (FAILED(result)) return result;
    capacity = std::min(capacity, 6 * kBlock);
    // GetStreamLatency is constant for the lifetime of an initialized client.
    if (FAILED(client->GetStreamLatency(&latency))) latency = -1;
    return clock->GetFrequency(&frequency);
  }
};

struct Input : Client {
  Access access;
  ComPtr<IAudioCaptureClient> capture;
  std::optional<Packets> packets;

  HRESULT prepare(IMMDevice& endpoint, HANDLE wake) {
    auto result = access.watch();
    if (FAILED(result)) return result;
    result = open(endpoint, false);
    if (FAILED(result)) return result;
    result = client->GetService(IID_PPV_ARGS(&capture));
    if (SUCCEEDED(result)) packets.emplace(*capture.Get(), capacity, wake);
    return result;
  }
};

template <class Kind, class Opening>
class Stream : public Kind {
 public:
  Stream(const Endpoints& endpoints, const Event& wake, bool& gone, bool output)
      : endpoints_(endpoints), wake_(wake), gone_(gone), output_(output) {}

  bool open(const char* name) override {
    close();
    const auto& devices = endpoints_.devices;
    const auto& all = output_ ? devices.outputs : devices.inputs;
    name_ = name ? name : output_ ? devices.output : devices.input;
    error_ = kMissing;
    for (const auto& [index, device] : all) {
      if (device.name != name_) continue;
      index_ = index;
      current_.emplace();
      check(current_->prepare(*endpoints_.by_index.at(index).Get(), wake_.handle));
      break;
    }
    // Give the worker a turn to compare the actual endpoint with the list
    // before reporting readiness, even for a synchronous opening.
    opening_ = true;
    return SUCCEEDED(wake_.signal());
  }
  void close() override {
    current_.reset();
    name_.clear();
    index_ = kNoDevice;
    opening_ = running_ = false;
    error_ = S_OK;
  }
  void complete() {
    opening_ = false;
    if (ready() && current_->events->disconnected.signaled())
      check(current_->events->shutdown ? AUDCLNT_E_SERVICE_NOT_RUNNING
                                       : AUDCLNT_E_DEVICE_INVALIDATED);
  }
  bool ready() const override { return current_ && !opening_ && !failed(); }
  bool failed() const override { return FAILED(error_); }
  SoundStream::Why why() const override { return reason(error_); }
  bool asleep() const override { return false; }
  uint32_t index() const override { return index_; }
  std::string name() const override { return name_; }
  void runs() override { running_ = true; }
  bool measured() const override { return ready(); }
  void handles(HANDLE* events, DWORD& count) const {
    if (!ready()) return;
    events[count++] = current_->audio.handle;
    events[count++] = current_->events->disconnected.handle;
  }

 protected:
  ~Stream() = default;
  bool check(HRESULT result) {
    if (result == AUDCLNT_E_SERVICE_NOT_RUNNING || result == RPC_E_DISCONNECTED)
      gone_ = true;
    error_ = result;
    return SUCCEEDED(result);
  }
  std::optional<Opening> current_;
  bool running_ = false;

 private:
  const Endpoints& endpoints_;
  const Event& wake_;
  bool& gone_;
  const bool output_;
  bool opening_ = false;
  HRESULT error_ = S_OK;
  uint32_t index_ = kNoDevice;
  std::string name_;
};

class WasapiSpeaker final : public Stream<Speaker, Output> {
 public:
  using Stream::Stream;
  bool broke_off() override {
    if (!running_ || !ready() || !current_->started) return false;
    UINT32 padding = 0;
    return check(current_->client->GetCurrentPadding(&padding)) &&
           current_->count.emptied(padding);
  }
  std::optional<size_t> room() override {
    UINT32 padding = 0;
    if (!ready() || !check(current_->client->GetCurrentPadding(&padding)) ||
        padding > current_->capacity)
      return {};
    return current_->capacity - padding;
  }
  bool write(const float (&block)[480][2]) override {
    if (!ready()) return false;
    auto& out = *current_;
    if (out.count.dry) {
      if (!check(out.clock->GetPosition(&out.count.origin, nullptr))) return false;
      out.count.dry = false;
    }
    BYTE* buffer = nullptr;
    if (!check(out.render->GetBuffer(kBlock, &buffer))) return false;
    std::memcpy(buffer, block, sizeof(block));
    if (!check(out.render->ReleaseBuffer(kBlock, 0))) return false;
    out.count.written += kBlock;
    if (!out.started && out.count.written + kBlock > out.capacity) {
      if (!check(out.client->Start())) return false;
      out.started = true;
    }
    return true;
  }
  bool measure() override { return ready(); }
  std::optional<int64_t> delay_us() const override {
    if (!ready()) return {};
    UINT64 position = 0;
    if (current_->clock->GetPosition(&position, nullptr) != S_OK)
      return {};
    return current_->count.delay(position, current_->frequency, current_->latency);
  }
};

// WASAPI timestamps are performance-counter readings converted to 100 ns.
UINT64 now() {
  LARGE_INTEGER ticks, frequency;
  QueryPerformanceFrequency(&frequency);
  QueryPerformanceCounter(&ticks);
  const auto seconds = ticks.QuadPart / frequency.QuadPart;
  const auto rest = ticks.QuadPart % frequency.QuadPart;
  return seconds * 10000000 + rest * 10000000 / frequency.QuadPart;
}

class WasapiMicrophone final : public Stream<InputStream, Input> {
 public:
  using Stream::Stream;
  bool refused() const override {
    return why() == Why::kRefused ||
           (current_ && current_->access.change->denied);
  }
  void handles(HANDLE* events, DWORD& count) const {
    Stream::handles(events, count);
    if (ready()) events[count++] = current_->access.change->stopped.handle;
  }
  void complete() {
    Stream::complete();
    if (current_ && current_->access.change->stopped.signaled())
      check(refused() ? E_ACCESSDENIED : E_FAIL);
  }
  bool listen() override { return start(); }
  bool flush() override { return ready() && current_->started && start(); }
  // WASAPI reports capture loss on the packet itself, as a hole.
  bool broke_off() override { return false; }
  bool measure() override {
    if (!ready()) return false;
    current_->packets->measure();
    return true;
  }
  bool measured() const override {
    return ready() && current_->packets->measured();
  }
  std::optional<int64_t> delay_us() const override {
    if (!ready()) return {};
    return current_->packets->delay(now());
  }
  std::optional<size_t> waiting() override {
    if (!ready()) return {};
    if (!current_->started) return 0;
    if (!check(current_->packets->read())) return {};
    const auto part = piece();
    return part ? part->samples : 0;
  }
  std::optional<Piece> piece() override {
    if (!ready()) return {};
    return current_->packets->piece();
  }
  bool next() override { return ready() && check(current_->packets->release()); }

 private:
  bool start() {
    if (!ready()) return false;
    auto& in = *current_;
    if (!check(in.packets->discard())) return false;
    if (in.started && !check(in.client->Stop())) return false;
    in.started = false;
    if (!check(in.client->Reset()) || !ResetEvent(in.audio.handle)) return false;
    in.packets->start(now());
    in.started = check(in.client->Start());
    return in.started;
  }
};

class System final : public SoundSystem {
 public:
  ~System() override { disconnect(); }
  bool connect() override {
    if (!wake_.handle || FAILED(RoInitialize(RO_INIT_MULTITHREADED))) return false;
    initialized_ = true;
    changes_ = Make<Changes>();
    if (!changes_ || !changes_->dirty.handle ||
        FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                                IID_PPV_ARGS(&source_)))) {
      disconnect();
      return false;
    }
    subscribed_ = SUCCEEDED(
        source_->RegisterEndpointNotificationCallback(changes_.Get()));
    if (subscribed_)
      look_again();
    else
      list_ = List::kFailed;
    wake();
    return true;
  }
  void disconnect() override {
    input_.close();
    output_.close();
    if (subscribed_)
      source_->UnregisterEndpointNotificationCallback(changes_.Get());
    source_.Reset();
    changes_.Reset();
    endpoints_ = {};
    if (initialized_) RoUninitialize();
    initialized_ = subscribed_ = changed_ = gone_ = false;
    list_ = List::kReading;
  }
  Link link() const override {
    if (gone_) return Link::kGone;
    return source_ ? Link::kReady : Link::kNone;
  }
  Speaker& speaker() override { return output_; }
  InputStream& microphone() override { return input_; }
  List list() const override { return list_; }
  const VoiceSystem& devices() const override { return endpoints_.devices; }
  bool changed() override { return std::exchange(changed_, false); }
  void look_again() override {
    if (!subscribed_) return;
    list_ = List::kReading;
    changes_->dirty.signal();
  }
  void wake() override { wake_.signal(); }
  bool wait(bool sleeps) override {
    HANDLE events[7] = {wake_.handle};
    DWORD count = 1;
    if (subscribed_) events[count++] = changes_->dirty.handle;
    output_.handles(events, count);
    input_.handles(events, count);
    if (WaitForMultipleObjects(count, events, FALSE, sleeps ? INFINITE : 0) ==
        WAIT_FAILED)
      return false;
    if (subscribed_ && changes_->dirty.signaled()) refresh();
    output_.complete();
    input_.complete();
    return true;
  }

 private:
  void refresh() {
    ResetEvent(changes_->dirty.handle);
    Endpoints next;
    next.next = endpoints_.next;
    const bool ok = next.read(*source_.Get(), eRender, devices().outputs) &&
                    next.read(*source_.Get(), eCapture, devices().inputs);
    if (changes_->dirty.signaled()) {
      list_ = List::kReading;
    } else if (!ok) {
      list_ = List::kFailed;
    } else {
      changed_ |= !(next.devices == devices());
      endpoints_ = std::move(next);
      list_ = List::kCurrent;
    }
  }

  Event wake_;
  ComPtr<IMMDeviceEnumerator> source_;
  ComPtr<Changes> changes_;
  bool initialized_ = false, subscribed_ = false, changed_ = false, gone_ = false;
  List list_ = List::kReading;
  Endpoints endpoints_;
  WasapiSpeaker output_{endpoints_, wake_, gone_, true};
  WasapiMicrophone input_{endpoints_, wake_, gone_, false};
};
}  // namespace
}  // namespace wasapi

std::unique_ptr<SoundSystem> wasapi_sound() {
  return std::make_unique<wasapi::System>();
}
