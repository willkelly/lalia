// No desktop, launcher or real profiles. Both paths for the app menu
// and the downloads themselves live under one temporary directory.
#include "app_menu.h"

#include <glib.h>
#include <sys/stat.h>

#include <filesystem>
#include <string>

namespace {
namespace fs = std::filesystem;
using Action = MenuAction;

void put(const fs::path& path, const std::string& text) {
  g_assert_true(g_file_set_contents(path.c_str(), text.data(), text.size(),
                                    nullptr));
}

std::string contents(const fs::path& path) {
  g_autofree char* text = nullptr;
  g_assert_true(g_file_get_contents(path.c_str(), &text, nullptr, nullptr));
  return text;
}

fs::path download(const fs::path& folder, const char* number) {
  const auto version = folder / "versions" / number;
  fs::create_directories(version / "data");
  put(version / "data/icon-512.png", "");
  put(folder / "lalia", "");
  fs::permissions(folder / "lalia", fs::perms::owner_all);
  put(version / "start.sh", "");
  put(version / "lalia-app", "");
  return version / "lalia-app";
}

void check(const fs::path& program, Action action, const char* expected) {
  g_assert_cmpstr(app_menu(program.c_str(), action), ==, expected);
}

void refuse(const fs::path& program, const char* expected) {
  for (auto action : {Action::status, Action::refresh, Action::add,
                      Action::remove})
    check(program, action, expected);
}

// Read the two levels of quoting separately. No field codes, no second
// argument, and never execute anything to find out.
void points_to(const fs::path& path, const fs::path& launcher) {
  g_autoptr(GKeyFile) file = g_key_file_new();
  g_assert_true(g_key_file_load_from_file(file, path.c_str(), G_KEY_FILE_NONE,
                                         nullptr));
  g_autofree char* exec =
      g_key_file_get_string(file, "Desktop Entry", "Exec", nullptr);
  g_assert_nonnull(exec);
  std::string command;
  for (auto p = exec; *p; ++p) {
    if (*p == '%') {
      g_assert_cmpint(p[1], ==, '%');
      ++p;
    }
    command += *p;
  }
  g_auto(GStrv) argv = nullptr;
  int argc = 0;
  g_assert_true(g_shell_parse_argv(command.c_str(), &argc, &argv, nullptr));
  g_assert_cmpint(argc, ==, 1);
  g_assert_cmpstr(argv[0], ==, launcher.c_str());
}
}  // namespace

int main() {
  g_autofree char* made = g_dir_make_tmp("lalia-menu-XXXXXX", nullptr);
  g_assert_nonnull(made);
  const auto root = fs::canonical(made);
  const auto home = root / "home";
  const auto data = root / "other data";
  const auto apps = data / "applications";
  const auto file = apps / "org.lalia.lalia.desktop";
  fs::create_directory(home);
  g_assert_true(g_setenv("HOME", home.c_str(), TRUE));
  g_assert_true(g_setenv("XDG_DATA_HOME", data.c_str(), TRUE));
  const char* trials[] = {
      "LALIA_V2_PROFILE", "LALIA_V2_LOCAL_ONLY", "LALIA_V2_PORT",
      "LALIA_V2_PEER_PORTS", "LALIA_API_LIB", "LALIA_PROFILE",
      "LALIA_SIMULATE_SETUP", "LALIA_STATE"};
  for (auto name : trials) g_unsetenv(name);

  const auto first = download(root / "first", "0");
  for (auto action : {Action::refresh, Action::status, Action::remove})
    check(first, action, "absent");
  g_assert_false(fs::exists(data));
  check(first, Action::add, "installed");
  points_to(file, root / "first/lalia");
  g_assert_true(fs::is_empty(home));
  const auto icon = first.parent_path() / "data/icon-512.png";
  g_assert_true(contents(file).find("\nIcon=" + icon.string() + "\n") !=
                std::string::npos);
  const auto updated = download(root / "first", "1");
  check(updated, Action::refresh, "installed");
  auto created = contents(file);
  const auto field =
      "\nIcon=" + (updated.parent_path() / "data/icon-512.png").string() + "\n";
  g_assert_true(created.find(field) != std::string::npos);
  created.erase(created.find(field) + 1, field.size() - 1);
  g_assert_true(created.find("Categories=Network;InstantMessaging;\n") !=
                std::string::npos);
  const std::string extra =
      "Icon=lalia\nHidden=true\nName[de]=Mein Lalia\nX-Other=anything\n";
  const auto before = created + extra;
  put(file, before);
  const auto moved = root / "É ' \" \\ $() `cmd` ; %U %% %";
  fs::rename(root / "first", moved);
  const auto next = download(moved, "10");
  refuse(download(root / "trial", "dev"), "unavailable");
  refuse(root / "bundle/lalia", "unavailable");
  refuse(download(root / "bad\nName", "1"), "failed");
  for (auto name : trials) {
    g_assert_true(g_setenv(name, "1", TRUE));
    refuse(next, "unavailable");
    g_unsetenv(name);
  }
  check(next, Action::status, "installed");
  g_assert_true(contents(file) == before);
  check(next, Action::refresh, "installed");
  points_to(file, moved / "lalia");
  const auto owned = contents(file);
  g_assert_true(owned.find(extra) != std::string::npos);
  struct stat original, same;
  g_assert_cmpint(stat(file.c_str(), &original), ==, 0);
  check(next, Action::refresh, "installed");
  check(next, Action::add, "installed");
  g_assert_cmpint(stat(file.c_str(), &same), ==, 0);
  g_assert_true(original.st_ino == same.st_ino);
  check(next, Action::remove, "absent");
  check(next, Action::refresh, "absent");
  g_assert_true(fs::is_empty(apps));

  auto changed = before;
  changed.insert(changed.find("Exec=") + 5, "other ");
  for (const auto& other : {std::string("[Desktop Entry]\nName=Another\n"),
                            changed, std::string(40000, 'x')}) {
    put(file, other);
    refuse(next, "conflict");
    g_assert_true(contents(file) == other);
  }
  fs::remove(file);
  const auto target = root / "target";
  put(target, owned);
  fs::create_symlink(target, file);
  refuse(next, "conflict");
  g_assert_true(fs::is_symlink(file));
  fs::remove(file);
  fs::create_hard_link(target, file);
  refuse(next, "conflict");
  g_assert_true(contents(target) == owned);
  fs::remove(file);
  g_assert_cmpint(mkfifo(file.c_str(), 0600), ==, 0);
  refuse(next, "conflict");
  fs::remove(file);
  fs::remove(apps);
  fs::create_directory_symlink(home, apps);
  check(next, Action::add, "installed");
  points_to(home / file.filename(), moved / "lalia");
  check(next, Action::remove, "absent");
  fs::remove(apps);
  fs::remove(data);
  fs::create_directory_symlink(home, data);
  check(next, Action::add, "installed");
  points_to(home / "applications" / file.filename(), moved / "lalia");
  check(next, Action::remove, "absent");
  g_assert_true(fs::is_empty(home / "applications"));

  // Relative XDG_DATA_HOME is ignored, as it is for profiles.
  g_assert_true(g_setenv("XDG_DATA_HOME", "relative", TRUE));
  check(next, Action::add, "installed");
  points_to(home / ".local/share/applications" / file.filename(),
            moved / "lalia");
  g_unsetenv("XDG_DATA_HOME");
  check(next, Action::remove, "absent");
  fs::remove_all(root);
}
