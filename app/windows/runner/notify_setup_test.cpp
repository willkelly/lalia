#include "notify_store.h"

#include <cstdio>
#include <cstdlib>
#include <optional>
#include <vector>

namespace {

using notify::Action;
using notify::Link;
using notify::setup::Shortcut;

void Check(bool ok, const char* what) {
  if (ok) return;
  std::fprintf(stderr, "Notification setup: %s\n", what);
  std::exit(1);
}

const Shortcut current{L"Q:\\Test folder\\lalia.exe", L"", notify::kApp,
                       notify::kActivator};
const Shortcut old{L"Q:\\Earlier\\lalia.exe", L"", notify::kApp,
                   notify::kActivator};
const Shortcut foreign{L"Q:\\Other\\else.exe", L"", L"example.other", {}};

enum class Write { create, remove };

struct Store {
  std::wstring executable = current.target;
  std::optional<Shortcut> file, prepared;
  std::vector<Write> writes;
  bool server = false;
  bool unreadable = false;
  bool damaged = false;
  bool replace_before_remove = false;
  bool replace_before_create = false;
  bool fail_create = false;
  bool fail_remove = false;
  bool partial = false;
  bool register_server = false;
  bool missing_folder = false;
  std::uint32_t folder_error = 0;
  notify::Problem problem{notify::Step::shortcut, 0};

  bool NoServer() const { return !server; }
  std::wstring Executable() const { return executable; }

  void Find(notify::Folder how) {
    if (folder_error) throw notify::Problem{notify::Step::programs, folder_error};
    if (how == notify::Folder::create) missing_folder = false;
    if (missing_folder && how == notify::Folder::check)
      throw notify::Problem{notify::Step::programs, 0x80070003u};
  }

  std::optional<Shortcut> Read(Action action) {
    Check(!missing_folder, "read in a missing folder");
    if (unreadable) throw notify::Problem{notify::Step::open, 5};
    if (damaged) throw notify::setup::Damaged{};
    if (action == Action::remove && replace_before_remove) file = foreign;
    return file;
  }

  void Prepare(const Shortcut& shortcut) {
    prepared = shortcut;
    if (register_server) server = true;
  }

  void Create() {
    if (replace_before_create) file = foreign;
    writes.push_back(Write::create);
    if (file || fail_create) throw Error{};
    file = prepared;
    if (partial) file->app.clear();
  }

  void Remove() {
    writes.push_back(Write::remove);
    if (fail_remove) throw Error{};
    file.reset();
  }

  Link Run(Action action) {
    prepared.reset();
    return notify::setup::Apply(action, *this, problem);
  }

  struct Error {};
};

void Refuse(Shortcut shortcut) {
  Store store;
  store.file = shortcut;
  for (auto action : {Action::status, Action::enable, Action::repair,
                      Action::remove}) {
    Check(store.Run(action) == Link::unavailable && store.writes.empty() &&
              store.file == shortcut,
          "accepted or changed a conflicting shortcut");
  }
}

void Ownership() {
  Refuse(foreign);
  auto link = current;
  link.app.clear();
  Refuse(link);
  link = current;
  link.activator = {};
  Refuse(link);
  link = old;
  link.app = L"org.lalia.other";
  Refuse(link);
  link = old;
  ++link.activator.Data1;
  Refuse(link);
  link = old;
  link.arguments = L"--test";
  Refuse(link);
  link = old;
  for (auto path : {L"", L"lalia.exe", L"Q:other\\lalia.exe",
                    L"Q:\\Other\\notlalia.exe", L"Q:\\..\\lalia.exe",
                    L"\\\\example\\files\\lalia.exe"}) {
    link.target = path;
    Refuse(link);
  }
  Store renamed;
  renamed.executable = L"Q:\\Test folder\\other.exe";
  Check(renamed.Run(Action::enable) == Link::unavailable &&
            renamed.writes.empty(),
        "created a shortcut we would not own");
  link.target = renamed.executable;
  renamed.file = link;
  Check(renamed.Run(Action::remove) == Link::unavailable &&
            renamed.writes.empty(),
        "matching target alone established ownership");
}

void Changes() {
  Store store;
  store.folder_error = 0x80070005u;
  Check(store.Run(Action::status) == Link::unavailable &&
            store.Run(Action::enable) == Link::unavailable &&
            store.problem.step == notify::Step::programs &&
            store.problem.code == store.folder_error && store.writes.empty(),
        "lost the Programs lookup failure");
  store.folder_error = 0;
  store.missing_folder = true;
  Check(store.Run(Action::status) == Link::absent &&
            store.Run(Action::repair) == Link::absent &&
            store.Run(Action::remove) == Link::absent && store.missing_folder &&
            store.writes.empty(),
        "created without enable");
  Check(store.Run(Action::enable) == Link::installed && !store.missing_folder &&
            store.file == current &&
            store.Run(Action::status) == Link::installed &&
            store.Run(Action::enable) == Link::installed &&
            store.Run(Action::repair) == Link::installed &&
            store.writes == std::vector{Write::create},
        "create once and reuse all four fields");
  Check(store.Run(Action::remove) == Link::absent && !store.file &&
            store.writes == std::vector{Write::create, Write::remove},
        "remove matching shortcut");
}

void Update() {
  using notify::setup::StartPath;
  Check(StartPath(L"Q:\\Test folder\\app\\lalia.exe") == current.target &&
            StartPath(L"Q:\\Test folder\\versions\\0\\lalia.exe") == current.target &&
            StartPath(L"Q:\\Test folder\\versions\\17\\lalia.exe") == current.target,
        "relaunch through the same starter for every version");
  for (const std::wstring path : {L"Q:\\versions\\7.part\\lalia.exe",
                                  L"Q:\\otherapp\\lalia.exe",
                                  L"Q:\\versions\\01\\lalia.exe",
                                  L"Q:\\other\\7\\lalia.exe",
                                  L"Q:\\versions\\7\\bin\\lalia.exe"})
    Check(StartPath(path) == path, "only a version has a starter");
  Store store;
  store.executable = old.target;
  Check(store.Run(Action::enable) == Link::installed && store.file == old,
        "set up previous version");
  store.writes.clear();

  // Both folders are still in place. Either copy can run.
  store.executable = current.target;
  Check(store.Run(Action::status) == Link::moved &&
            store.Run(Action::enable) == Link::moved &&
            store.file == old && store.writes.empty(),
        "update must leave the previous shortcut usable");
  Check(store.Run(Action::repair) == Link::installed && store.file == current &&
            store.writes == std::vector{Write::remove, Write::create},
        "repair by removing then creating");
  store.executable = old.target;
  store.writes.clear();
  Check(store.Run(Action::status) == Link::moved &&
            store.Run(Action::remove) == Link::absent && !store.file &&
            store.writes == std::vector{Write::remove},
        "remove a moved shortcut");
}

void InterruptedRepair() {
  Store store;
  store.file = old;
  store.fail_create = true;
  Check(store.Run(Action::repair) == Link::unavailable &&
            store.writes == std::vector{Write::remove, Write::create} &&
            store.Run(Action::status) == Link::absent,
        "interruption after deletion leaves setup absent");
  store.fail_create = false;
  Check(store.Run(Action::enable) == Link::installed && store.file == current,
        "enable after interrupted repair");

  store.file = old;
  store.replace_before_create = true;
  Check(store.Run(Action::repair) == Link::unavailable && store.file == foreign,
        "another shortcut appeared between deletion and creation");
}

void Conflicts() {
  Store store;
  store.register_server = true;
  Check(store.Run(Action::enable) == Link::unavailable && store.server &&
            store.writes.empty(),
        "server appeared during enable");
  store.register_server = false;
  store.file = current;
  Check(store.Run(Action::status) == Link::unavailable &&
            store.Run(Action::remove) == Link::unavailable,
        "server with a matching link");
  store.file = old;
  Check(store.Run(Action::repair) == Link::unavailable && store.writes.empty(),
        "server on repair");
  store.server = false;
  store.unreadable = true;
  Check(store.Run(Action::enable) == Link::unavailable && store.writes.empty(),
        "unreadable treated as absent");
  Check(store.problem.step == notify::Step::open && store.problem.code == 5,
        "lost the reason the link could not be read");
  store.unreadable = false;
  store.damaged = true;
  for (auto action : {Action::status, Action::enable, Action::repair,
                      Action::remove}) {
    Check(store.Run(action) == Link::damaged && store.writes.empty(),
          "undecodable shortcut must be reported and left alone");
  }
  store.damaged = false;
  store.replace_before_remove = true;
  Check(store.Run(Action::repair) == Link::unavailable && store.file == foreign &&
            store.writes.empty(),
        "replaced before repair");
  store.file = current;
  Check(store.Run(Action::remove) == Link::unavailable && store.file == foreign &&
            store.writes.empty(),
        "replaced before removal");
  store.file.reset();
  store.replace_before_create = true;
  Check(store.Run(Action::enable) == Link::unavailable && store.file == foreign,
        "appeared before creation");
}

void Failures() {
  Store store;
  store.fail_create = true;
  Check(store.Run(Action::enable) == Link::unavailable && !store.file,
        "failed creation");
  store.fail_create = false;
  store.fail_remove = true;
  store.file = old;
  Check(store.Run(Action::repair) == Link::unavailable && store.file == old,
        "failed deletion during repair");
  store.file = current;
  Check(store.Run(Action::remove) == Link::unavailable && store.file == current,
        "failed removal");
  store.file.reset();
  store.fail_remove = false;
  store.partial = true;
  Check(store.Run(Action::enable) == Link::unavailable && store.file &&
            store.file->app.empty(),
        "accepted or removed a changed link after creation");
}

}  // namespace

void CheckNotifySetup() {
  Ownership();
  Changes();
  Update();
  InterruptedRepair();
  Conflicts();
  Failures();
}
