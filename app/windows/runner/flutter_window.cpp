#include "flutter_window.h"

#include <flutter/standard_method_codec.h>

#include <optional>

#include "close_question.h"
#include "flutter/generated_plugin_registrant.h"

#ifdef LALIA_VOICE
#include "media_bus.h"
#include "voice_channel.h"
#endif

FlutterWindow::FlutterWindow(const flutter::DartProject& project)
    : project_(project) {}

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
#ifdef LALIA_APP_SOUND
  app_sound_ = std::make_unique<AppSound>(
      flutter_controller_->engine()->messenger());
#endif
  window_channel_ = std::make_unique<flutter::MethodChannel<>>(
      flutter_controller_->engine()->messenger(), "lalia/window",
      &flutter::StandardMethodCodec::GetInstance());
  window_channel_->SetMethodCallHandler([this](const auto& call, auto result) {
    if (call.method_name() == "drain") {
#ifdef LALIA_VOICE
      voice_->Drain();
#endif
      ShowWindow(GetHandle(), SW_HIDE);
      result->Success();
    } else if (call.method_name() == "show") {
#ifdef LALIA_VOICE
      voice_->Show();
#endif
      ShowWindow(GetHandle(), SW_SHOW);
      SetForegroundWindow(GetHandle());
      result->Success();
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
  if (window_channel_) window_channel_->SetMethodCallHandler(nullptr);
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

  switch (message) {
    case WM_FONTCHANGE:
      flutter_controller_->engine()->ReloadSystemFonts();
      break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
