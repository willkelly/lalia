// What a Windows machine offers for voice and for showing the screen.
//
//     windows-probe
//
// prints one line for each question, with YES or NO and a number. It is for
// the machines of GitHub, where nobody looks and nobody speaks. It records
// only its own window and its own tones, and it presses F8 and F9 itself.
#define _WIN32_WINNT 0x0A00
#include <windows.h>

#include <initguid.h>

#include <audioclient.h>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <mfapi.h>
#include <mftransform.h>
#include <mmdeviceapi.h>
#include <roapi.h>
#include <windows.graphics.capture.h>
#include <windows.graphics.capture.interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <winstring.h>
#include <wrl/client.h>

#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

constexpr int kRate = 48000;
constexpr double kPi = 3.14159265358979323846;

void Answer(bool yes, const char* question, const std::string& number) {
  std::printf("%-4s%s: %s\n", yes ? "YES" : "NO", question, number.c_str());
  std::fflush(stdout);
}

// The first call that fails ends a question, with its name and code.
struct Failure {
  std::string text;
};

void Check(HRESULT result, const char* what) {
  if (SUCCEEDED(result)) return;
  char text[120];
  std::snprintf(text, sizeof(text), "%s gave %08lx", what,
                static_cast<unsigned long>(result));
  throw Failure{text};
}

template <typename Question>
void Ask(const char* name, Question question) {
  try {
    question();
  } catch (const Failure& failure) {
    Answer(false, name, failure.text);
  }
}

void Pump(int milliseconds) {
  const ULONGLONG end = GetTickCount64() + milliseconds;
  do {
    MSG message;
    while (PeekMessage(&message, nullptr, 0, 0, PM_REMOVE)) {
      TranslateMessage(&message);
      DispatchMessage(&message);
    }
    Sleep(2);
  } while (GetTickCount64() < end);
}

class Child {
 public:
  explicit Child(const std::wstring& arguments) {
    wchar_t self[MAX_PATH];
    GetModuleFileName(nullptr, self, MAX_PATH);
    std::wstring line = L"\"" + std::wstring(self) + L"\" " + arguments;
    STARTUPINFO start = {sizeof(start)};
    if (!CreateProcess(nullptr, line.data(), nullptr, nullptr, FALSE, 0,
                       nullptr, nullptr, &start, &process_)) {
      throw Failure{"CreateProcess failed"};
    }
  }
  ~Child() {
    TerminateProcess(process_.hProcess, 0);
    CloseHandle(process_.hThread);
    CloseHandle(process_.hProcess);
  }
  Child(const Child&) = delete;
  Child& operator=(const Child&) = delete;
  DWORD id() const { return process_.dwProcessId; }

 private:
  PROCESS_INFORMATION process_ = {};
};

// Our own window. Its colour changes a little all the time, because a capture
// only gives a new picture after a change.

constexpr BYTE kRed = 200, kGreen = 40, kBlue = 90;

LRESULT CALLBACK OnWindow(HWND window, UINT message, WPARAM wide, LPARAM low) {
  static bool odd = false;
  if (message == WM_TIMER) {
    odd = !odd;
    InvalidateRect(window, nullptr, FALSE);
    return 0;
  }
  if (message == WM_PAINT) {
    PAINTSTRUCT paint;
    HDC target = BeginPaint(window, &paint);
    HBRUSH brush = CreateSolidBrush(RGB(kRed, kGreen, kBlue + (odd ? 2 : 0)));
    RECT all;
    GetClientRect(window, &all);
    FillRect(target, &all, brush);
    DeleteObject(brush);
    EndPaint(window, &paint);
    return 0;
  }
  return DefWindowProc(window, message, wide, low);
}

HWND OpenWindow() {
  WNDCLASS type = {};
  type.lpfnWndProc = OnWindow;
  type.hInstance = GetModuleHandle(nullptr);
  type.lpszClassName = L"windows-probe";
  RegisterClass(&type);
  HWND window = CreateWindowEx(WS_EX_TOPMOST, type.lpszClassName, L"probe",
                               WS_POPUP | WS_VISIBLE, 100, 100, 400, 300,
                               nullptr, nullptr, type.hInstance, nullptr);
  if (!window) throw Failure{"CreateWindow failed"};
  SetTimer(window, 1, 50, nullptr);
  Pump(500);
  return window;
}

class Pictures {
 public:
  explicit Pictures(ID3D11Device* device) : device_(device) {
    device_->GetImmediateContext(&context_);
  }

  // Looks at one point of a picture and counts it when it is our window.
  void Add(ID3D11Texture2D* picture, int x, int y) {
    D3D11_TEXTURE2D_DESC shape;
    picture->GetDesc(&shape);
    if (shape.Format != DXGI_FORMAT_B8G8R8A8_UNORM) {
      throw Failure{"a picture in format " + std::to_string(shape.Format)};
    }
    shape.Usage = D3D11_USAGE_STAGING;
    shape.BindFlags = 0;
    shape.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    shape.MiscFlags = 0;
    ComPtr<ID3D11Texture2D> copy;
    Check(device_->CreateTexture2D(&shape, nullptr, &copy), "CreateTexture2D");
    context_->CopyResource(copy.Get(), picture);
    D3D11_MAPPED_SUBRESOURCE map;
    Check(context_->Map(copy.Get(), 0, D3D11_MAP_READ, 0, &map), "Map");
    const BYTE* point =
        static_cast<const BYTE*>(map.pData) + y * map.RowPitch + x * 4;
    ++all_;
    if (std::abs(point[0] - kBlue) < 5 && std::abs(point[1] - kGreen) < 5 &&
        std::abs(point[2] - kRed) < 5) {
      ++ours_;
    }
    context_->Unmap(copy.Get(), 0);
  }

  void Report(const char* question) const {
    Answer(ours_ > 0, question,
           std::to_string(all_) + " pictures in 2 s, " + std::to_string(ours_) +
               " show our window");
  }

 private:
  ComPtr<ID3D11Device> device_;
  ComPtr<ID3D11DeviceContext> context_;
  int all_ = 0, ours_ = 0;
};

ComPtr<ID3D11Device> Device(IDXGIAdapter* adapter, D3D_DRIVER_TYPE type) {
  ComPtr<ID3D11Device> device;
  Check(D3D11CreateDevice(adapter, type, nullptr,
                          D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0,
                          D3D11_SDK_VERSION, &device, nullptr, nullptr),
        "D3D11CreateDevice");
  return device;
}

void DesktopDuplication(const char* question, HWND window) {
  ComPtr<IDXGIFactory1> factory;
  Check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "CreateDXGIFactory1");
  const HMONITOR monitor = MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY);
  ComPtr<IDXGIAdapter1> adapter;
  for (UINT a = 0; factory->EnumAdapters1(a, &adapter) == S_OK; ++a) {
    ComPtr<IDXGIOutput> output;
    for (UINT o = 0; adapter->EnumOutputs(o, &output) == S_OK; ++o) {
      DXGI_OUTPUT_DESC shape;
      output->GetDesc(&shape);
      if (shape.Monitor != monitor) continue;
      ComPtr<ID3D11Device> device =
          Device(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN);
      ComPtr<IDXGIOutput1> screen;
      Check(output.As(&screen), "IDXGIOutput1");
      ComPtr<IDXGIOutputDuplication> copy;
      Check(screen->DuplicateOutput(device.Get(), &copy), "DuplicateOutput");
      POINT point = {200, 150};
      ClientToScreen(window, &point);
      Pictures pictures(device.Get());
      const ULONGLONG end = GetTickCount64() + 2000;
      while (GetTickCount64() < end) {
        Pump(5);
        DXGI_OUTDUPL_FRAME_INFO about;
        ComPtr<IDXGIResource> resource;
        const HRESULT next = copy->AcquireNextFrame(20, &about, &resource);
        if (next == DXGI_ERROR_WAIT_TIMEOUT) continue;
        Check(next, "AcquireNextFrame");
        ComPtr<ID3D11Texture2D> picture;
        // A frame without a present time only moves the mouse pointer.
        if (about.LastPresentTime.QuadPart && resource.As(&picture) == S_OK) {
          pictures.Add(picture.Get(), point.x - shape.DesktopCoordinates.left,
                       point.y - shape.DesktopCoordinates.top);
        }
        copy->ReleaseFrame();
      }
      pictures.Report(question);
      return;
    }
  }
  throw Failure{"no graphics adapter has this screen"};
}

template <typename Interface>
ComPtr<Interface> Factory(const wchar_t* name) {
  HSTRING_HEADER header;
  HSTRING text;
  Check(WindowsCreateStringReference(name, static_cast<UINT32>(wcslen(name)),
                                     &header, &text),
        "WindowsCreateStringReference");
  ComPtr<Interface> factory;
  Check(RoGetActivationFactory(text, IID_PPV_ARGS(&factory)),
        "RoGetActivationFactory");
  return factory;
}

void GraphicsCapture(const char* question, HWND window) {
  using namespace ABI::Windows::Graphics::Capture;
  using ABI::Windows::Graphics::DirectX::
      DirectXPixelFormat_B8G8R8A8UIntNormalized;
  using ABI::Windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
  using ABI::Windows::Graphics::DirectX::Direct3D11::IDirect3DSurface;
  using Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess;

  auto items = Factory<IGraphicsCaptureItemInterop>(
      L"Windows.Graphics.Capture.GraphicsCaptureItem");
  ComPtr<IGraphicsCaptureItem> item;
  Check(items->CreateForWindow(window, IID_PPV_ARGS(&item)), "CreateForWindow");
  ComPtr<ID3D11Device> device;
  try {
    device = Device(nullptr, D3D_DRIVER_TYPE_HARDWARE);
#ifdef PICKER_PROBE
    std::puts("CreateForWindow OK, D3D11 hardware");
#endif
  } catch (const Failure&) {
#ifdef PICKER_PROBE
    std::puts("CreateForWindow OK, no D3D11 hardware; trying WARP");
#endif
    device = Device(nullptr, D3D_DRIVER_TYPE_WARP);
  }
  ComPtr<IDXGIDevice> plain;
  Check(device.As(&plain), "IDXGIDevice");
  ComPtr<IInspectable> wrapped;
  Check(CreateDirect3D11DeviceFromDXGIDevice(plain.Get(), &wrapped),
        "CreateDirect3D11DeviceFromDXGIDevice");
  ComPtr<IDirect3DDevice> drawing;
  Check(wrapped.As(&drawing), "IDirect3DDevice");
  ABI::Windows::Graphics::SizeInt32 size;
  Check(item->get_Size(&size), "get_Size");
  auto pools = Factory<IDirect3D11CaptureFramePoolStatics2>(
      L"Windows.Graphics.Capture.Direct3D11CaptureFramePool");
  ComPtr<IDirect3D11CaptureFramePool> pool;
  Check(pools->CreateFreeThreaded(drawing.Get(),
                                  DirectXPixelFormat_B8G8R8A8UIntNormalized, 2,
                                  size, &pool),
        "CreateFreeThreaded");
  ComPtr<IGraphicsCaptureSession> session;
  Check(pool->CreateCaptureSession(item.Get(), &session),
        "CreateCaptureSession");
  Check(session->StartCapture(), "StartCapture");
  Pictures pictures(device.Get());
  const ULONGLONG end = GetTickCount64() + 2000;
  while (GetTickCount64() < end) {
    Pump(5);
    ComPtr<IDirect3D11CaptureFrame> frame;
    Check(pool->TryGetNextFrame(&frame), "TryGetNextFrame");
    if (!frame) continue;
    ComPtr<IDirect3DSurface> surface;
    Check(frame->get_Surface(&surface), "get_Surface");
    ComPtr<IDirect3DDxgiInterfaceAccess> access;
    Check(surface.As(&access), "IDirect3DDxgiInterfaceAccess");
    ComPtr<ID3D11Texture2D> picture;
    Check(access->GetInterface(IID_PPV_ARGS(&picture)), "GetInterface");
    pictures.Add(picture.Get(), 200, 150);
  }
  pictures.Report(question);
}

// Sound. One other process plays 1000 Hz while we play 440 Hz.

WAVEFORMATEX Format() {
  WAVEFORMATEX format = {};
  format.wFormatTag = WAVE_FORMAT_IEEE_FLOAT;
  format.nChannels = 2;
  format.nSamplesPerSec = kRate;
  format.wBitsPerSample = 32;
  format.nBlockAlign = 8;
  format.nAvgBytesPerSec = kRate * 8;
  return format;
}

ComPtr<IMMDeviceEnumerator> Devices() {
  ComPtr<IMMDeviceEnumerator> devices;
  Check(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                         IID_PPV_ARGS(&devices)),
        "MMDeviceEnumerator");
  return devices;
}

void CountDevices(const char* question, EDataFlow direction) {
  ComPtr<IMMDeviceCollection> found;
  Check(Devices()->EnumAudioEndpoints(direction, DEVICE_STATE_ACTIVE, &found),
        "EnumAudioEndpoints");
  UINT count = 0;
  Check(found->GetCount(&count), "GetCount");
  Answer(count > 0, question, std::to_string(count));
}

constexpr DWORD kConvert = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
                           AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

void PlayTone(double frequency, int milliseconds) {
  ComPtr<IMMDevice> device;
  Check(Devices()->GetDefaultAudioEndpoint(eRender, eConsole, &device),
        "GetDefaultAudioEndpoint");
  ComPtr<IAudioClient> client;
  Check(device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr,
                         reinterpret_cast<void**>(client.GetAddressOf())),
        "Activate");
  const WAVEFORMATEX format = Format();
  Check(client->Initialize(AUDCLNT_SHAREMODE_SHARED, kConvert, 2000000, 0,
                           &format, nullptr),
        "Initialize for playing");
  ComPtr<IAudioRenderClient> render;
  Check(client->GetService(IID_PPV_ARGS(&render)), "IAudioRenderClient");
  UINT32 size = 0;
  Check(client->GetBufferSize(&size), "GetBufferSize");
  Check(client->Start(), "Start playing");
  const ULONGLONG end = GetTickCount64() + milliseconds;
  for (LONGLONG at = 0; GetTickCount64() < end; Sleep(20)) {
    UINT32 waiting = 0;
    Check(client->GetCurrentPadding(&waiting), "GetCurrentPadding");
    BYTE* bytes = nullptr;
    Check(render->GetBuffer(size - waiting, &bytes), "GetBuffer");
    float* samples = reinterpret_cast<float*>(bytes);
    for (UINT32 i = 0; i < size - waiting; ++i, ++at) {
      samples[2 * i] = samples[2 * i + 1] = static_cast<float>(
          0.2 * std::sin(2 * kPi * frequency * at / kRate));
    }
    Check(render->ReleaseBuffer(size - waiting, 0), "ReleaseBuffer");
  }
}

DWORD WINAPI PlayOurs(void*) {
  if (FAILED(CoInitializeEx(nullptr, COINIT_MULTITHREADED))) return 1;
  try {
    PlayTone(440, 4000);
  } catch (const Failure&) {
    return 1;  // The question about playing has already said why.
  }
  return 0;
}

// The share of the energy at one frequency.
double Share(const std::vector<float>& sound, double frequency) {
  double real = 0, imaginary = 0, energy = 0;
  for (size_t i = 0; i < sound.size(); ++i) {
    const double turn = 2 * kPi * frequency * static_cast<double>(i) / kRate;
    real += sound[i] * std::cos(turn);
    imaginary += sound[i] * std::sin(turn);
    energy += sound[i] * sound[i];
  }
  if (energy < 1e-9) return 0;
  return 2 * (real * real + imaginary * imaginary) /
         (static_cast<double>(sound.size()) * energy);
}

// The same as in audioclientactivationparams.h, which older kits do not have.
struct LoopbackParameters {
  int type = 1;  // AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK
  DWORD process = 0;
  int mode = 0;  // PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
};

// Windows calls it from a thread of its own, so it must say it is agile. It
// lives on the stack of the caller, which waits for it.
class Activated : public IActivateAudioInterfaceCompletionHandler {
 public:
  HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** out) override {
    if (id == __uuidof(IUnknown) || id == __uuidof(IAgileObject) ||
        id == __uuidof(IActivateAudioInterfaceCompletionHandler)) {
      *out = this;
      return S_OK;
    }
    *out = nullptr;
    return E_NOINTERFACE;
  }
  ULONG STDMETHODCALLTYPE AddRef() override { return 2; }
  ULONG STDMETHODCALLTYPE Release() override { return 1; }
  HRESULT STDMETHODCALLTYPE
  ActivateCompleted(IActivateAudioInterfaceAsyncOperation*) override {
    SetEvent(done);
    return S_OK;
  }
  const HANDLE done = CreateEvent(nullptr, TRUE, FALSE, nullptr);
};

using ActivateAsync = HRESULT(WINAPI*)(
    LPCWSTR, REFIID, PROPVARIANT*, IActivateAudioInterfaceCompletionHandler*,
    IActivateAudioInterfaceAsyncOperation**);

void ProgramSound(const char* question) {
  const auto activate = reinterpret_cast<ActivateAsync>(
      reinterpret_cast<void*>(GetProcAddress(LoadLibrary(L"mmdevapi.dll"),
                                             "ActivateAudioInterfaceAsync")));
  if (!activate) throw Failure{"no ActivateAudioInterfaceAsync"};
  Child child(L"tone");
  HANDLE ours = CreateThread(nullptr, 0, PlayOurs, nullptr, 0, nullptr);
  Sleep(1000);

  LoopbackParameters parameters;
  parameters.process = child.id();
  PROPVARIANT wish = {};
  wish.vt = VT_BLOB;
  wish.blob.cbSize = sizeof(parameters);
  wish.blob.pBlobData = reinterpret_cast<BYTE*>(&parameters);
  // Static, because Windows may still hold it after a wait that was too short.
  static Activated activated;
  ComPtr<IActivateAudioInterfaceAsyncOperation> operation;
  Check(activate(L"VAD\\Process_Loopback", __uuidof(IAudioClient), &wish,
                 &activated, &operation),
        "ActivateAudioInterfaceAsync");
  if (WaitForSingleObject(activated.done, 5000) != WAIT_OBJECT_0) {
    throw Failure{"the activation did not end within 5 s"};
  }
  HRESULT result = E_FAIL;
  ComPtr<IUnknown> object;
  Check(operation->GetActivateResult(&result, &object), "GetActivateResult");
  Check(result, "the activation");
  ComPtr<IAudioClient> client;
  Check(object.As(&client), "IAudioClient");
  const WAVEFORMATEX format = Format();
  Check(client->Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            2000000, 0, &format, nullptr),
        "Initialize for recording");
  HANDLE ready = CreateEvent(nullptr, FALSE, FALSE, nullptr);
  Check(client->SetEventHandle(ready), "SetEventHandle");
  ComPtr<IAudioCaptureClient> capture;
  Check(client->GetService(IID_PPV_ARGS(&capture)), "IAudioCaptureClient");
  Check(client->Start(), "Start recording");
  std::vector<float> sound;
  const ULONGLONG end = GetTickCount64() + 1500;
  while (GetTickCount64() < end) {
    WaitForSingleObject(ready, 100);
    UINT32 frames = 0;
    while (capture->GetNextPacketSize(&frames) == S_OK && frames) {
      BYTE* bytes = nullptr;
      DWORD flags = 0;
      Check(capture->GetBuffer(&bytes, &frames, &flags, nullptr, nullptr),
            "GetBuffer");
      const float* samples = reinterpret_cast<const float*>(bytes);
      const bool silent = flags & AUDCLNT_BUFFERFLAGS_SILENT;
      for (UINT32 i = 0; i < frames; ++i) {
        sound.push_back(silent ? 0 : samples[2 * i]);
      }
      Check(capture->ReleaseBuffer(frames), "ReleaseBuffer");
    }
  }
  client->Stop();
  WaitForSingleObject(ours, INFINITE);
  char text[160];
  const double theirs = Share(sound, 1000), own = Share(sound, 440);
  std::snprintf(text, sizeof(text),
                "%u samples, share of its tone %.2f, of another program %.2f",
                static_cast<unsigned>(sound.size()), theirs, own);
  Answer(theirs > 0.9 && own < 0.01, question, text);
}

// Keys. Another process has the focus, a third one presses F8 and F9.

struct Seen {
  int hook = 0, raw = 0, hotkey = 0, state = 0;
} seen;

LRESULT CALLBACK OnHook(int code, WPARAM wide, LPARAM low) {
  const auto* key = reinterpret_cast<const KBDLLHOOKSTRUCT*>(low);
  if (code >= 0 && key->vkCode == VK_F8) ++seen.hook;
  return CallNextHookEx(nullptr, code, wide, low);
}

LRESULT CALLBACK OnKeys(HWND window, UINT message, WPARAM wide, LPARAM low) {
  if (message == WM_HOTKEY) ++seen.hotkey;
  if (message == WM_INPUT) {
    RAWINPUT input;
    UINT size = sizeof(input);
    if (GetRawInputData(reinterpret_cast<HRAWINPUT>(low), RID_INPUT, &input,
                        &size, sizeof(RAWINPUTHEADER)) != UINT(-1) &&
        input.header.dwType == RIM_TYPEKEYBOARD &&
        input.data.keyboard.VKey == VK_F8) {
      ++seen.raw;
    }
  }
  return DefWindowProc(window, message, wide, low);
}

void Press(WORD key) {
  INPUT input = {};
  input.type = INPUT_KEYBOARD;
  input.ki.wVk = key;
  input.ki.wScan = static_cast<WORD>(MapVirtualKey(key, MAPVK_VK_TO_VSC));
  SendInput(1, &input, sizeof(input));
  Sleep(100);
  input.ki.dwFlags = KEYEVENTF_KEYUP;
  SendInput(1, &input, sizeof(input));
  Sleep(100);
}

void Keys() {
  WNDCLASS type = {};
  type.lpfnWndProc = OnKeys;
  type.hInstance = GetModuleHandle(nullptr);
  type.lpszClassName = L"windows-probe-keys";
  RegisterClass(&type);
  HWND window = CreateWindow(type.lpszClassName, L"", 0, 0, 0, 0, 0,
                             HWND_MESSAGE, nullptr, type.hInstance, nullptr);
  RegisterHotKey(window, 1, MOD_NOREPEAT, VK_F9);
  HHOOK hook = SetWindowsHookEx(WH_KEYBOARD_LL, OnHook, type.hInstance, 0);
  RAWINPUTDEVICE keyboard = {1, 6, RIDEV_INPUTSINK, window};
  RegisterRawInputDevices(&keyboard, 1, sizeof(keyboard));

  Child other(L"window");
  Pump(2000);
  DWORD front = 0;
  GetWindowThreadProcessId(GetForegroundWindow(), &front);
  Answer(front == other.id(), "Another program has the focus for the next four",
         "process " + std::to_string(front) + ", wanted " +
             std::to_string(other.id()));
  Child finger(L"press");
  const ULONGLONG end = GetTickCount64() + 3000;
  bool was = false;
  while (GetTickCount64() < end) {
    Pump(2);
    const bool now = GetAsyncKeyState(VK_F8) < 0;
    if (now != was) ++seen.state;
    was = now;
  }
  UnhookWindowsHookEx(hook);
  DestroyWindow(window);
  const auto both = [](const char* question, int count, const char* unit) {
    Answer(count == 6, question, std::to_string(count) + unit);
  };
  both("Low-level hook sees F8 go down and up", seen.hook, " of 6 changes");
  both("Raw input sees F8 go down and up", seen.raw, " of 6 changes");
  both("GetAsyncKeyState sees F8 go down and up", seen.state, " of 6 changes");
  Answer(seen.hotkey == 3, "RegisterHotKey sees F9 go down",
         std::to_string(seen.hotkey) + " of 3");
}

// Video.

void Encoders(const char* question, UINT32 flags) {
  Check(MFStartup(MF_VERSION, MFSTARTUP_LITE), "MFStartup");
  const MFT_REGISTER_TYPE_INFO output = {MFMediaType_Video, MFVideoFormat_H264};
  IMFActivate** found = nullptr;
  UINT32 count = 0;
  Check(MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, nullptr, &output, &found,
                  &count),
        "MFTEnumEx");
  std::string text = std::to_string(count);
  for (UINT32 i = 0; i < count; ++i) {
    wchar_t name[100] = L"?";
    found[i]->GetString(MFT_FRIENDLY_NAME_Attribute, name, 100, nullptr);
    char plain[200] = "?";
    WideCharToMultiByte(CP_UTF8, 0, name, -1, plain, sizeof(plain), nullptr,
                        nullptr);
    text += std::string(i ? ", " : " (") + plain;
    found[i]->Release();
  }
  CoTaskMemFree(found);
  Answer(count > 0, question, count ? text + ")" : text);
}

}  // namespace

#ifdef PICKER_PROBE
// The interactive probe exercises only WGC, on a window created here.
void CaptureControl() {
  Ask("Windows Graphics Capture", [] {
    HWND window = OpenWindow();
    GraphicsCapture("Windows Graphics Capture", window);
    DestroyWindow(window);
  });
}
#else
int main(int count, char** words) {
  SetProcessDPIAware();
  if (FAILED(CoInitializeEx(nullptr, COINIT_MULTITHREADED))) return 1;
  const std::string part = count > 1 ? words[1] : "";
  if (part == "tone") {
    try {
      PlayTone(1000, 20000);
    } catch (const Failure&) {
      return 1;
    }
    return 0;
  }
  if (part == "window") {
    // A program may take the front just after a key press.
    Press(VK_MENU);
    SetForegroundWindow(OpenWindow());
    Pump(20000);
    return 0;
  }
  if (part == "press") {
    for (int i = 0; i < 3; ++i) {
      Press(VK_F8);
      Press(VK_F9);
    }
    return 0;
  }

  Ask("Our own window opens", [] {
    HWND window = OpenWindow();
    Ask("Desktop Duplication", [&] {
      DesktopDuplication("Desktop Duplication", window);
    });
    Ask("Windows Graphics Capture", [&] {
      GraphicsCapture("Windows Graphics Capture", window);
    });
    DestroyWindow(window);
  });
  Ask("Devices to play sound", [] {
    CountDevices("Devices to play sound", eRender);
  });
  Ask("Devices to record sound", [] {
    CountDevices("Devices to record sound", eCapture);
  });
  Ask("Playing a tone", [] {
    PlayTone(440, 300);
    Answer(true, "Playing a tone", "300 ms");
  });
  Ask("Sound of a single program", [] {
    ProgramSound("Sound of a single program");
  });
  Ask("Keys", Keys);
  Ask("H.264 encoders in hardware", [] {
    Encoders("H.264 encoders in hardware", MFT_ENUM_FLAG_HARDWARE);
  });
  Ask("H.264 encoders in software", [] {
    Encoders("H.264 encoders in software", MFT_ENUM_FLAG_SYNCMFT);
  });
  return 0;
}
#endif
