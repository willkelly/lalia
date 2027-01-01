#include "flutter_window.h"

#include <flutter/standard_method_codec.h>

#include <optional>
#include <variant>

#include "close_question.h"
#include "core_library.h"
#include "flutter/generated_plugin_registrant.h"
#include "notify_channel.h"

#ifdef LALIA_VOICE
#include "media_bus.h"
#include "voice_channel.h"
#endif

#ifdef LALIA_WINDOWS_FILMS
#include "player_library.h"
#endif

namespace {
bool LogNotification(notify::Problem problem) {
  const auto core = PinnedCore();
  if (!core) return false;
  using Log = bool (*)(std::uint32_t, std::uint32_t);
  const auto log = reinterpret_cast<Log>(
      GetProcAddress(core, "lalia_log_notification_setup"));
  return log && log(static_cast<std::uint32_t>(problem.step), problem.code);
}

void OtherSession() {
  const auto core = PinnedCore();
  if (!core) return;
  using Log = void (*)();
  const auto log = reinterpret_cast<Log>(
      GetProcAddress(core, "lalia_log_other_notification"));
  if (log) log();
}

void Raise(HWND window) {
  if (IsIconic(window)) ShowWindow(window, SW_RESTORE);
  if (!SetForegroundWindow(window)) {
    FLASHWINFO flash{sizeof(FLASHWINFO), window, FLASHW_TRAY, 3, 0};
    FlashWindowEx(&flash);
  }
}
}  // namespace

FlutterWindow::FlutterWindow(const flutter::DartProject& project, HRESULT identity)
    : project_(project), identity_(identity) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());
  {
    const auto window = GetHandle();
    notify::Relaunch(window);
    notifications_ = std::make_unique<notify::Channel>(
        flutter_controller_->engine()->messenger(),
        notify::Desktop{
            notify::Setup, notify::Listen, notify::MakeToasts,
            [window] {
              return PostMessageW(window, notify::Channel::kChanged, 0, 0) != FALSE;
            },
            [window] { Raise(window); }, OtherSession, identity_, LogNotification,
            [window] {
              if (GetForegroundWindow() == window || !IsWindowVisible(window))
                return;
              FLASHWINFO flash{sizeof(FLASHWINFO), window, FLASHW_TRAY, 2, 0};
              FlashWindowEx(&flash);
            }});
  }
#ifdef LALIA_VOICE
  auto panel = std::make_shared<VoicePanel>();
  auto bus = std::make_shared<MediaBus>([panel] { panel->wake(); });
  voice_ = std::make_unique<VoiceChannel>(
      flutter_controller_->engine()->messenger(), GetHandle(), bus, panel);
#endif
  desktop_files_ = std::make_unique<DesktopFiles>(
      flutter_controller_->engine()->messenger(),
      flutter_controller_->view()->GetNativeWindow());
  pictures_ = std::make_unique<Pictures>(flutter_controller_->engine());
#ifdef LALIA_WINDOWS_FILMS
  player_ = RegisterPlayer(flutter_controller_->engine()->messenger(),
                           GetHandle(), *pictures_, bus);
#endif
#ifdef LALIA_APP_SOUND
  app_sound_ = std::make_unique<AppSound>(
      flutter_controller_->engine()->messenger());
#endif
  window_channel_ = std::make_unique<flutter::MethodChannel<>>(
      flutter_controller_->engine()->messenger(), "lalia/window",
      &flutter::StandardMethodCodec::GetInstance());
  window_channel_->SetMethodCallHandler([this](const auto& call, auto result) {
    if (call.method_name() == "mentions") {
      const auto* value = std::get_if<int32_t>(call.arguments());
      if (!value || *value < 0) return result->Error("invalid");
      taskbar_.Set(GetHandle(), *value);
      result->Success();
    } else if (call.method_name() == "exitCode") {
      const auto* code = std::get_if<int32_t>(call.arguments());
      if (!code) return result->Error("invalid");
      exit_code_ = *code;
      result->Success();
    } else if (call.method_name() == "drain") {
      if (notifications_) notifications_->Detach();
#ifdef LALIA_WINDOWS_FILMS
      KeepAwake(false);
#endif
#ifdef LALIA_VOICE
      voice_->Drain();
#endif
      ShowWindow(GetHandle(), SW_HIDE);
      result->Success();
    } else if (call.method_name() == "raise") {
      if (IsWindowVisible(GetHandle())) Raise(GetHandle());
      result->Success();
    } else if (call.method_name() == "show") {
#ifdef LALIA_VOICE
      voice_->Show();
#endif
      ShowWindow(GetHandle(), SW_SHOW);
      SetForegroundWindow(GetHandle());
      result->Success();
#ifdef LALIA_WINDOWS_FILMS
    } else if (call.method_name() == "awake") {
      const auto* wanted = std::get_if<bool>(call.arguments());
      if (!wanted) return result->NotImplemented();
      if (!KeepAwake(*wanted)) return result->Error("awake");
      result->Success();
    } else if (call.method_name() == "fullscreen") {
      const auto* wanted = std::get_if<bool>(call.arguments());
      if (!wanted) return result->NotImplemented();
      const auto before = full_screen_.Set(GetHandle(), *wanted);
      if (!before) return result->Error("fullscreen");
      result->Success(flutter::EncodableValue(*before));
#endif
    } else {
      result->NotImplemented();
    }
  });
  SetChildContent(flutter_controller_->view()->GetNativeWindow());

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    close_rule_.Started();
    this->Show();
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

void FlutterWindow::OnDestroy() {
  notifications_.reset();
  if (window_channel_) window_channel_->SetMethodCallHandler(nullptr);
#ifdef LALIA_WINDOWS_FILMS
  KeepAwake(false);
  player_.reset();
#endif
#ifdef LALIA_APP_SOUND
  app_sound_.reset();
#endif
#ifdef LALIA_VOICE
  voice_.reset();
#endif
  desktop_files_ = nullptr;
  pictures_ = nullptr;
  window_channel_ = nullptr;
  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

#ifdef LALIA_WINDOWS_FILMS
// Execution state belongs to the calling thread. Keep both operations on
// the window thread and restore its prior requirements when playback stops.
bool FlutterWindow::KeepAwake(bool on) {
  if (on == (previous_state_ != 0)) return true;
  if (on) {
    previous_state_ = SetThreadExecutionState(
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
    return previous_state_ != 0;
  }
  if (!SetThreadExecutionState(ES_CONTINUOUS | previous_state_)) return false;
  previous_state_ = 0;
  return true;
}
#endif

// Flutter asks by itself only if this is the only window of the process. But
// input methods, graphics drivers and other programs open hidden ones in it,
// and then it would close at once and lose what was not saved yet.
void FlutterWindow::AskToClose() {
  flutter_controller_->engine()->messenger()->Send(
      "flutter/platform",
      reinterpret_cast<const uint8_t*>(kCloseQuestion.data()),
      kCloseQuestion.size(), [this](const uint8_t* reply, size_t size) {
        close_rule_.Answered(reply, size);
        if (close_rule_.may_close() && GetHandle()) {
          // Not here: closing ends the engine that is still calling this.
          PostMessage(GetHandle(), WM_CLOSE, 0, 0);
        }
      });
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  if (taskbar_.Created(hwnd, message)) return 0;
  if (message == notify::Channel::kChanged) {
    if (notifications_) notifications_->Receive();
    return 0;
  }
#ifdef LALIA_WINDOWS_FILMS
  if (message == kPlayerMessage) {
    if (player_) player_->Receive();
    return 0;
  }
  if (message == WM_POWERBROADCAST && wparam == PBT_APMSUSPEND) {
    KeepAwake(false);
    if (player_) player_->Sleep();
  }
#endif
#ifdef LALIA_VOICE
  if (message == VoiceChannel::kChanged) {
    if (voice_) voice_->Changed();
    return 0;
  }
#endif
  if (message == WM_CLOSE && flutter_controller_) {
    if (!close_rule_.may_close()) {
      AskToClose();
      return 0;
    }
    return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
  }

  // Windows ends the session now and may end this process too, so nothing waits
  // here. Lalia closes as far as Windows lets it (doc/design/app-layer.md 2).
  if (message == WM_ENDSESSION && wparam) {
    if (notifications_) notifications_->Detach();
#ifdef LALIA_VOICE
    if (voice_) voice_->Drain();
#endif
    PostMessage(hwnd, WM_CLOSE, 0, 0);
  }

  ObserveTimeChange(message, desktop_files_ ? desktop_files_->path() : nullptr);

  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

#ifdef LALIA_WINDOWS_FILMS
  if (full_screen_.Resized(hwnd, message, lparam)) return 0;
#endif
  switch (message) {
    case WM_FONTCHANGE:
      flutter_controller_->engine()->ReloadSystemFonts();
      break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
