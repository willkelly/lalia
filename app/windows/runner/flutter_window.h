#ifndef RUNNER_FLUTTER_WINDOW_H_
#define RUNNER_FLUTTER_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>

#include <memory>

#ifdef LALIA_APP_SOUND
#include "app_sound.h"
#endif
#include "close_question.h"
#include "desktop_files.h"
#include "pictures.h"
#include "taskbar.h"
#include "win32_window.h"

namespace notify {
class Channel;
}

#ifdef LALIA_WINDOWS_FILMS
#include "full_screen.h"
class PlayerChannel;
#endif

#ifdef LALIA_VOICE
class VoiceChannel;
#endif

// A window that does nothing but host a Flutter view.
class FlutterWindow : public Win32Window {
 public:
  // Creates a new FlutterWindow hosting a Flutter view running |project|.
  FlutterWindow(const flutter::DartProject& project, HRESULT identity);
  virtual ~FlutterWindow();
  int ExitCode() const { return exit_code_; }

 protected:
  // Win32Window:
  bool OnCreate() override;
  void OnDestroy() override;
  LRESULT MessageHandler(HWND window, UINT const message, WPARAM const wparam,
                         LPARAM const lparam) noexcept override;

 private:
  // Asks Lalia, which saves and says goodbye before it lets the window go.
  void AskToClose();
  CloseRule close_rule_;
  int exit_code_ = 0;
  Taskbar taskbar_;

  // The project to run.
  flutter::DartProject project_;

  // The Flutter instance hosted by this window.
  std::unique_ptr<flutter::FlutterViewController> flutter_controller_;
  const HRESULT identity_;
  std::unique_ptr<notify::Channel> notifications_;

#ifdef LALIA_VOICE
  std::unique_ptr<VoiceChannel> voice_;
#endif

  // Takes what is pasted and dropped.
  std::unique_ptr<DesktopFiles> desktop_files_;

  // Shows what others share.
  std::unique_ptr<Pictures> pictures_;

#ifdef LALIA_WINDOWS_FILMS
  std::unique_ptr<PlayerChannel> player_;
  FullScreen full_screen_;
  bool KeepAwake(bool on);
  EXECUTION_STATE previous_state_ = 0;
#endif

#ifdef LALIA_APP_SOUND
  std::unique_ptr<AppSound> app_sound_;
#endif

  // Hides the window at the close and brings it back.
  std::unique_ptr<flutter::MethodChannel<>> window_channel_;
};

#endif  // RUNNER_FLUTTER_WINDOW_H_
