// No OS registration, notification service, foreground change or sound.
#include "notify_toast.h"
#include "notify_setup.h"

#include <cstdio>
#include <cstdlib>
#include <stdexcept>

#ifdef _WIN32
void CheckNotifySetup();
void CheckNotifyChannel();
#endif

namespace {
using namespace notify;
const std::string owner = "0123456789ABCDEF", known = "abcdefghij_K-Lmn";

void Check(bool ok, const char* reason) {
  if (ok) return;
  std::fprintf(stderr, "FAILED: %s\n", reason);
  std::exit(1);
}

void ProgramsFolder() {
  struct Profile {
    std::uint32_t error = 0x80070003u;
    int located = 0, created = 0;
    void Find(Folder how) {
      if (how == Folder::locate) {
        ++located;
      } else if (how == Folder::create) {
        ++created;
        error = 0;
      } else if (error) {
        throw Problem{Step::programs, error};
      }
    }
  } profile;
  Check(!FindPrograms(Action::status, profile) && profile.located == 1 &&
            profile.created == 0, "missing Programs allows Enable without a write");
  Check(FindPrograms(Action::enable, profile) && profile.created == 1 &&
            FindPrograms(Action::status, profile), "Enable creates Programs");
  for (auto code : {0x80070005u, 0x80070002u, 3u}) {
    profile.error = code;
    try {
      FindPrograms(Action::enable, profile);
      Check(false, "unexpected Programs error treated as absence");
    } catch (const Problem& failure) {
      Check(failure.step == Step::programs && failure.code == code &&
                profile.created == 1, "lost Programs failure");
    }
  }
}

void Clicks() {
  constexpr auto app = L"org.lalia.lalia";
  const std::wstring args = L"0123456789ABCDEF:abcdefghij_K-Lmn";
  const auto click = Parse(app, args, 0);
  Check(click && click->session == owner && click->token == known,
        "only the opaque pair");
  Check(!Parse(L"another", args, 0) && !Parse(app, args, 1) &&
            !Parse(app, args + L"x", 0) && !Parse(app, args.substr(1), 0),
        "app, inputs and length");
  for (size_t i = 0; i < args.size(); ++i) {
    auto bad = args;
    bad[i] = i == 16 ? L'x' : L':';
    Check(!Parse(app, bad, 0), "one separator");
    bad[i] = L'\u0141';
    Check(!Parse(app, bad, 0), "no narrowing to ASCII");
  }
}

struct Notice {
  inline static int visible = 0, rings = 0;
  inline static std::function<void(ToastEvent)> queued;
  std::string session;
  std::shared_ptr<Event> callback;

  Notice(const std::string& name, const std::string&) : session(name) {}
  ~Notice() { --visible; }
  Delivery Send(const Event& event, const std::string& id,
                const std::string& title, const std::string&, bool ring) {
    callback = std::make_shared<Event>(event);
    queued = Signal(callback, session, id);
    ++visible;
    if (ring) ++rings;
    if (title == "throw") throw std::runtime_error("after Show");
    if (title == "off") return Delivery::failed;
    return Delivery::shown;
  }
  Delivery Update(const std::string& title, const std::string&) {
    return title == "gone" ? Delivery::missing : Delivery::shown;
  }
};

struct Recording : Notices<Notice> {
  using Notices<Notice>::Notices;
  Permission Check() override { return Permission::ready; }
};

void Submissions() {
  int calls = 0;
  Recording notices([&](std::string session, std::string id, ToastEvent) {
    Check(session == owner && id == known, "callback pair");
    ++calls;
  });
  for (const auto* failure : {"throw", "off"}) {
    Check(notices.Show(owner, known, failure, "", true, false) == Delivery::failed,
          "failure after Show");
    Check(Notice::visible == 0, "withdraw after failed submission");
    Notice::queued(ToastEvent::opened);
  }
  Check(calls == 0, "no queued callback after failed submission");
  notices.Show(owner, known, "title", "", true, true);
  notices.Close(known, known);
  Check(Notice::visible == 1, "other session cannot withdraw");
  auto late = Notice::queued;
  late(ToastEvent::opened);
  notices.Close(owner, known);
  Check(Notice::visible == 0 && calls == 1, "close the live entry");
  notices.Show(owner, known, "next", "", true, false);
  late(ToastEvent::opened);
  late(ToastEvent::dismissed);
  late(ToastEvent::failed);
  Check(calls == 1, "late callbacks cannot reach a successor");
  notices.Show(owner, known, "edit", "", false, true);
  Check(Notice::visible == 1 && Notice::rings == 1, "edits are silent");
  notices.Show(owner, known, "gone", "", false, false);
  notices.Show(owner, known, "edit", "", false, false);
  Check(Notice::visible == 0, "a missing update stays gone");
}
}  // namespace

int main() {
  ProgramsFolder();
  Clicks();
  Submissions();
#ifdef _WIN32
  CheckNotifySetup();
  CheckNotifyChannel();
#endif
  std::puts("Notification checks passed");
}
