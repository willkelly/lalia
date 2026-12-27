// No engine, window, clipboard, broadcast or change to process time.
#include "desktop_files.h"

#include <cstdio>
#include <cstdlib>

namespace {
void Check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "time zone: %s\n", what);
  std::exit(1);
}

int reloads = 0;
void Reload() { ++reloads; }

class Recorder : public flutter::BinaryMessenger {
 public:
  void SetMessageHandler(const std::string&,
                         flutter::BinaryMessageHandler) override {
    Check(false, "unexpected handler");
  }

  void Send(const std::string& channel, const uint8_t* bytes, size_t size,
            flutter::BinaryReply reply) const override {
    Check(reloads == ++calls, "reload before each call");
    Check(channel == "lalia/path" && !reply, "path channel without reply");
    const auto call =
        flutter::StandardMethodCodec::GetInstance().DecodeMethodCall(bytes, size);
    Check(call && call->method_name() == "timeZoneChanged", "method name");
    Check(call->arguments() && call->arguments()->IsNull(), "null argument");
  }

  mutable int calls = 0;
};
}  // namespace

int main() {
  Recorder recorder;
  ObserveTimeChange(WM_TIMECHANGE, nullptr, Reload);
  {
    auto path = DesktopPath(&recorder);
    ObserveTimeChange(WM_SETTINGCHANGE, &path, Reload);
    Check(reloads == 0 && recorder.calls == 0, "owner and matching message");
    ObserveTimeChange(WM_TIMECHANGE, &path, Reload);
    ObserveTimeChange(WM_TIMECHANGE, &path, Reload);
  }
  ObserveTimeChange(WM_TIMECHANGE, nullptr, Reload);
  Check(reloads == 2 && recorder.calls == 2, "two calls before detach");
  auto next = DesktopPath(&recorder);
  ObserveTimeChange(WM_TIMECHANGE, &next, Reload);
  Check(reloads == 3 && recorder.calls == 3, "one call after reattachment");
}
