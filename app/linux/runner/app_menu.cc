#include "app_menu.h"

#include <fcntl.h>
#include <glib.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>

#include <cerrno>
#include <cstdio>
#include <filesystem>
#include <string>

namespace {
constexpr char kFile[] = APPLICATION_ID ".desktop";
constexpr char kGroup[] = "Desktop Entry";
constexpr char kMarker[] = "X-Lalia-Launcher";
constexpr char kIcon[] = "X-Lalia-Icon";

struct File {
  int fd;
  ~File() {
    if (fd >= 0) close(fd);
  }
};

bool regular(const char* path) {
  struct stat info;
  return lstat(path, &info) == 0 && S_ISREG(info.st_mode);
}

// tool/desktop-pack.py puts the starter beside versions, not inside a
// particular version. Unnumbered downloads use version 0.
std::string starter(const std::filesystem::path& program) {
  const auto version = program.parent_path();
  const auto number = version.filename().string();
  const auto versions = version.parent_path();
  const auto launch = versions.parent_path() / "lalia";
  if (!program.is_absolute() || program.filename() != "lalia-app" ||
      versions.filename() != "versions" || number.empty() ||
      number.find_first_not_of("0123456789") != std::string::npos ||
      !regular((version / "start.sh").c_str()) || !regular(launch.c_str()) ||
      access(launch.c_str(), X_OK) != 0)
    return {};
  return launch.string();
}

std::string command(const std::string& launcher) {
  // The executable name cannot contain '='. Don't put control characters
  // or names that aren't UTF-8 in a desktop file.
  if (launcher.empty() || launcher.front() != '/' ||
      !g_str_has_suffix(launcher.c_str(), "/lalia") ||
      !g_utf8_validate(launcher.c_str(), launcher.size(), nullptr))
    return {};
  std::string exec = "\"";
  for (unsigned char c : launcher) {
    if (c == '=' || g_ascii_iscntrl(c)) return {};
    // First quote a single Exec argument. GKeyFile then escapes each
    // backslash again for the enclosing desktop file.
    if (c == '"' || c == '\\' || c == '$' || c == '`') exec += '\\';
    if (c == '%') exec += '%';
    exec += c;
  }
  return exec + '"';
}

// Keep the person's edits and fields written by other versions. A changed
// command, even with our marker still present, belongs to someone else.
bool ours(GKeyFile* file, const std::string& text) {
  const auto flags = static_cast<GKeyFileFlags>(G_KEY_FILE_KEEP_COMMENTS |
                                               G_KEY_FILE_KEEP_TRANSLATIONS);
  if (text.find('\0') != std::string::npos ||
      !g_key_file_load_from_data(file, text.data(), text.size(), flags, nullptr))
    return false;
  g_autofree char* old = g_key_file_get_string(file, kGroup, kMarker, nullptr);
  g_autofree char* exec = g_key_file_get_string(file, kGroup, "Exec", nullptr);
  return old && exec && *exec && command(old) == exec;
}

// A person can keep the data directory or applications elsewhere.
int applications(bool create) {
  const char* base = g_getenv("XDG_DATA_HOME");
  std::string path;
  if (base && g_path_is_absolute(base)) {
    path = base;
  } else {
    const char* home = g_getenv("HOME");
    if (!home || !g_path_is_absolute(home)) {
      errno = EINVAL;
      return -1;
    }
    path = std::string(home) + "/.local/share";
  }
  path += "/applications";
  if (create && g_mkdir_with_parents(path.c_str(), 0700) != 0) return -1;
  return open(path.c_str(), O_DIRECTORY | O_RDONLY | O_CLOEXEC);
}

bool unchanged(int dir, const struct stat& old) {
  struct stat now;
  return fstatat(dir, kFile, &now, AT_SYMLINK_NOFOLLOW) == 0 &&
         now.st_dev == old.st_dev && now.st_ino == old.st_ino &&
         now.st_ctim.tv_sec == old.st_ctim.tv_sec &&
         now.st_ctim.tv_nsec == old.st_ctim.tv_nsec;
}

// The starter survives an update, but the icon lives in the new bundle.
// Follow it only while the person has not chosen an icon of their own.
bool update_icon(GKeyFile* entry, const std::filesystem::path& program) {
  const auto icon = program.parent_path() / "data/icon-512.png";
  g_autofree char* current = g_key_file_get_string(entry, kGroup, "Icon", nullptr);
  g_autofree char* last = g_key_file_get_string(entry, kGroup, kIcon, nullptr);
  if (g_strcmp0(current, last) || !g_strcmp0(current, icon.c_str()) ||
      !regular(icon.c_str()))
    return false;
  g_key_file_set_string(entry, kGroup, "Icon", icon.c_str());
  g_key_file_set_string(entry, kGroup, kIcon, icon.c_str());
  return true;
}

const char* publish(int dir, GKeyFile* file, const std::string& launcher,
                    const std::string& exec, const struct stat* old) {
  if (!old) {
    g_key_file_set_string(file, kGroup, "Type", "Application");
    g_key_file_set_string(file, kGroup, "Name", "Lalia");
    g_key_file_set_string(file, kGroup, "Categories", "Network;InstantMessaging;");
  }
  g_key_file_set_string(file, kGroup, "Exec", exec.c_str());
  g_key_file_set_string(file, kGroup, kMarker, launcher.c_str());
  gsize size;
  g_autofree char* text = g_key_file_to_data(file, &size, nullptr);
  if (!text || size > 32768) return "failed";
  g_autofree char* id = g_uuid_string_random();
  const auto name = std::string(".lalia-") + id;
  File part{openat(dir, name.c_str(), O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC,
                   0600)};
  if (part.fd < 0) return "failed";
  const char* result = "failed";
  const ssize_t length = size;
  if (write(part.fd, text, size) == length && fsync(part.fd) == 0) {
    if (old && !unchanged(dir, *old)) {
      result = "conflict";
    } else if (renameat2(dir, name.c_str(), dir, kFile,
                         old ? 0 : RENAME_NOREPLACE) == 0) {
      return "installed";
    } else if (errno == EEXIST) {
      result = "conflict";
    }
  }
  unlinkat(dir, name.c_str(), 0);
  return result;
}
}  // namespace

const char* app_menu(const char* program, MenuAction action) {
  if (!program || g_getenv("LALIA_V2_PROFILE") ||
      g_getenv("LALIA_V2_LOCAL_ONLY") || g_getenv("LALIA_V2_PORT") ||
      g_getenv("LALIA_V2_PEER_PORTS") || g_getenv("LALIA_API_LIB") ||
      g_getenv("LALIA_PROFILE") || g_getenv("LALIA_SIMULATE_SETUP") ||
      g_getenv("LALIA_STATE"))
    return "unavailable";
  const auto launcher = starter(program);
  if (launcher.empty()) return "unavailable";
  const auto exec = command(launcher);
  if (exec.empty()) return "failed";
  const bool add = action == MenuAction::add;
  File dir{applications(add)};
  if (dir.fd < 0) {
    if (errno == ENOENT && !add) return "absent";
    return errno == ENOTDIR || errno == ELOOP ? "conflict" : "failed";
  }
  struct stat info;
  if (fstat(dir.fd, &info) != 0) return "failed";
  if (info.st_uid != geteuid() || (info.st_mode & S_IWOTH)) return "conflict";
  // Serialize copies of Lalia, including an old one just starting while
  // another removes the entry. Do not wait for a lock in the window thread.
  if (flock(dir.fd, LOCK_EX | LOCK_NB) != 0) return "failed";
  g_autoptr(GKeyFile) entry = g_key_file_new();
  if (fstatat(dir.fd, kFile, &info, AT_SYMLINK_NOFOLLOW) != 0) {
    if (errno != ENOENT) return "failed";
    if (!add) return "absent";
    update_icon(entry, program);
    return publish(dir.fd, entry, launcher, exec, nullptr);
  }
  if (!S_ISREG(info.st_mode) || info.st_uid != geteuid() || info.st_nlink != 1 ||
      (info.st_mode & (S_IWGRP | S_IWOTH)) || info.st_size <= 0 ||
      info.st_size > 32768)
    return "conflict";
  File file{openat(dir.fd, kFile,
                   O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)};
  if (file.fd < 0) return "failed";
  struct stat opened;
  if (fstat(file.fd, &opened) != 0 || opened.st_dev != info.st_dev ||
      opened.st_ino != info.st_ino)
    return "conflict";
  std::string old(info.st_size, '\0');
  if (read(file.fd, old.data(), old.size()) != info.st_size) return "failed";
  if (!ours(entry, old) || !unchanged(dir.fd, info)) return "conflict";
  if (action == MenuAction::remove)
    return unlinkat(dir.fd, kFile, 0) == 0 ? "absent" : "failed";
  g_autofree char* path = g_key_file_get_string(entry, kGroup, kMarker, nullptr);
  if (action == MenuAction::status) return "installed";
  if (!update_icon(entry, program) && launcher == path) return "installed";
  return publish(dir.fd, entry, launcher, exec, &info);
}
