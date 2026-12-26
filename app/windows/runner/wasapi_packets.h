#pragma once

#include "../../linux/runner/sound.h"
#include "../../linux/runner/voice_delay.h"

// The Windows SDK declares an unscoped EndpointFormFactor named Microphone.
namespace wasapi {
using InputStream = class Microphone;
}

#include <windows.h>
#include <audioclient.h>
#include <mmdeviceapi.h>

#include <optional>
#include <vector>

namespace wasapi {
constexpr ERole kOrdinary = eConsole;
constexpr UINT32 kBlock = 480;
constexpr UINT32 kRate = 48000;
const HRESULT kMissing = HRESULT_FROM_WIN32(ERROR_NOT_FOUND);

inline SoundStream::Why reason(HRESULT error) {
  using Why = SoundStream::Why;
  if (error == E_ACCESSDENIED ||
      error == HRESULT_FROM_WIN32(ERROR_ACCESS_DISABLED_BY_POLICY))
    return Why::kRefused;
  if (error == kMissing || error == AUDCLNT_E_DEVICE_INVALIDATED ||
      error == HRESULT_FROM_WIN32(ERROR_DEVICE_NOT_CONNECTED))
    return Why::kMissing;
  return Why::kBroken;
}

// Clock units depend on the endpoint and shared-mode conversion. Count only
// what has been submitted since the last empty buffer.
struct Playback {
  UINT64 origin = 0, written = 0;
  bool dry = false;

  bool emptied(UINT32 padding) {
    if (padding || !written) return false;
    written = 0;
    dry = true;
    return true;
  }

  std::optional<int64_t> delay(UINT64 position, UINT64 frequency,
                               REFERENCE_TIME latency) const {
    if (dry || !frequency || position < origin || latency < 0) return {};
    const double played =
        static_cast<double>(position - origin) * 1000000 /
        static_cast<double>(frequency);
    const double queue = static_cast<double>(written) * 1000000 / kRate - played;
    const double us =
        (queue > 0 ? queue : 0) + static_cast<double>(latency) / 10;
    if (us > EchoDelay::kMaxUs) return {};
    return static_cast<int64_t>(us);
  }
};

// One packet per turn. A buffer remains borrowed even when the worker sees a
// hole and comes back through throw_away(). No second GetBuffer until release.
class Packets {
 public:
  Packets(IAudioCaptureClient& client, UINT32 capacity, HANDLE wake)
      : client_(client), silence_(capacity), wake_(wake) {}
  Packets(const Packets&) = delete;
  Packets& operator=(const Packets&) = delete;
  ~Packets() { discard(); }

  HRESULT discard() {
    measure();
    began_ = false;
    return held_ ? release() : S_OK;
  }

  void start(UINT64 gate) { gate_ = gate; }
  void measure() {
    end_.reset();
    measured_ = false;
  }
  bool measured() const { return measured_; }

  HRESULT read() {
    if (held_) return S_OK;
    BYTE* data = nullptr;
    UINT32 frames = 0;
    DWORD flags = 0;
    UINT64 stamp = 0;
    const auto result =
        client_.GetBuffer(&data, &frames, &flags, nullptr, &stamp);
    if (result == AUDCLNT_S_BUFFER_EMPTY) return S_OK;
    if (FAILED(result)) return result;
    held_ = InputStream::Piece{nullptr, frames};
    if (!frames || frames > silence_.size()) return E_UNEXPECTED;

    // A new gate can find sound already on its way through the driver.
    // Until a timestamp proves it is new, drop the entire packet.
    const bool timed = !(flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR);
    if ((!began_ && !timed) || (timed && stamp < gate_)) return release();
    end_.reset();
    if (timed) {
      end_ = stamp + UINT64{frames} * 10000000 / kRate;
      measured_ = true;
    }
    // The first packet can itself carry DATA_DISCONTINUITY.
    if (began_ && (flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY))
      return S_OK;
    began_ = true;
    if (flags & AUDCLNT_BUFFERFLAGS_SILENT) {
      held_->sound = silence_.data();
    } else {
      if (!data) return E_UNEXPECTED;
      held_->sound = reinterpret_cast<const float*>(data);
    }
    return S_OK;
  }

  std::optional<InputStream::Piece> piece() const { return held_; }

  HRESULT release() {
    if (!held_) return E_UNEXPECTED;
    const auto frames = static_cast<UINT32>(held_->samples);
    held_.reset();
    const auto result = client_.ReleaseBuffer(frames);
    // One audio event can stand for several packets.
    if (SUCCEEDED(result) && !SetEvent(wake_)) return E_FAIL;
    return result;
  }

  std::optional<int64_t> delay(UINT64 now) const {
    if (!end_ || now < *end_) return {};
    return EchoDelay::possible(static_cast<int64_t>((now - *end_) / 10));
  }

 private:
  IAudioCaptureClient& client_;
  const std::vector<float> silence_;
  HANDLE wake_;
  UINT64 gate_ = 0;
  bool began_ = false, measured_ = false;
  std::optional<InputStream::Piece> held_;
  std::optional<UINT64> end_;
};
}  // namespace wasapi
