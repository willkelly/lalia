// The program `lalia` of the Linux download. It chooses a version, watches the
// first run of a new one, and goes back to the one before if that goes wrong.
// The rules, and what may never change, are in doc/design/releases.md. An app
// never replaces it, so keep it small. It is linked statically and starts
// everywhere; the versions themselves need more of the system.
#include <dirent.h>
#include <limits.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

static char versions[PATH_MAX];  // The folder "versions" beside this program.

static bool path_of(char* path, uint64_t version, const char* rest) {
  int length = snprintf(path, PATH_MAX, "%s/%llu%s", versions, (unsigned long long)version, rest);
  return length > 0 && length < PATH_MAX;
}

static bool has(uint64_t version, const char* mark) {
  char path[PATH_MAX];
  return path_of(path, version, mark) && access(path, F_OK) == 0;
}

// The highest version, below `limit` if there is one, and with a mark if `marked`.
static bool highest(const uint64_t* limit, bool marked, uint64_t* found) {
  DIR* folder = opendir(versions);
  if (!folder) return false;
  bool any = false;
  for (struct dirent* entry; (entry = readdir(folder));) {
    // Only the number is used from here on, so any other name leads to nothing.
    uint64_t version = strtoull(entry->d_name, NULL, 10);
    if ((limit && version >= *limit) || (any && version < *found)) continue;
    if (!has(version, "/start.sh") || (marked && !has(version, ".opened") && !has(version, ".chosen"))) continue;
    any = true;
    *found = version;
  }
  closedir(folder);
  return any;
}

static void become(uint64_t version, char** argv) {
  char script[PATH_MAX];
  if (!path_of(script, version, "/start.sh")) _exit(1);
  int count = 0;
  while (argv[count]) count++;
  char** args = calloc(count + 2, sizeof *args);
  if (!args) _exit(1);
  args[0] = "sh";
  args[1] = script;
  for (int i = 1; i < count; i++) args[i + 1] = argv[i];
  execv("/bin/sh", args);
  perror("/bin/sh");
  _exit(1);
}

// Runs a version to its end and gives its code. `told` says whether somebody
// ended Lalia with SIGTERM meanwhile. The version gets it too.
static int watch(uint64_t version, bool older, char** argv, bool* told) {
  sigset_t waited, before;
  sigemptyset(&waited);
  sigaddset(&waited, SIGTERM);
  sigaddset(&waited, SIGCHLD);
  sigprocmask(SIG_BLOCK, &waited, &before);
  pid_t child = fork();
  if (child < 0) {
    perror("lalia");
    exit(1);
  }
  if (child == 0) {
    sigprocmask(SIG_SETMASK, &before, NULL);
    if (older) setenv("LALIA_OLDER", "1", 1);
    become(version, argv);
  }
  for (;;) {
    int status, got = 0;
    if (waitpid(child, &status, WNOHANG) == child) {
      sigset_t left;
      // A log off tells every process at once, and this one may hear it last.
      if (sigpending(&left) == 0 && sigismember(&left, SIGTERM)) *told = true;
      if (WIFSIGNALED(status) && WTERMSIG(status) == SIGTERM) *told = true;
      sigprocmask(SIG_SETMASK, &before, NULL);
      return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
    }
    if (sigwait(&waited, &got) == 0 && got == SIGTERM) {
      *told = true;
      kill(child, SIGTERM);
    }
  }
}

static bool find_versions(void) {
  ssize_t length = readlink("/proc/self/exe", versions, sizeof versions);
  if (length <= 0 || length >= (ssize_t)sizeof versions) return false;
  versions[length] = 0;
  char* name = strrchr(versions, '/') + 1;
  if (name - versions + strlen("versions") >= sizeof versions) return false;
  strcpy(name, "versions");
  return true;
}

int main(int argc, char** argv) {
  (void)argc;
  signal(SIGCHLD, SIG_DFL);  // Whoever ignores it hands that on, and then no end is seen.
  unsetenv("LALIA_OLDER");
  unsetenv("LALIA_FAILED");
  uint64_t version;
  if (!find_versions() || !(highest(NULL, true, &version) || highest(NULL, false, &version))) {
    execl("/bin/sh", "sh", "-c",
          "echo \"$1\" >&2; zenity --error --no-markup --title=Lalia --text=\"$1\" 2>/dev/null; exit 1", "sh",
          "Lalia is not complete. Unpack the download again.", NULL);
    return 1;
  }
  char failed[PATH_MAX] = "";
  while (!has(version, ".opened")) {
    uint64_t older;
    bool back = highest(&version, true, &older), told = false;
    int code = watch(version, back, argv, &told);
    if (code == 0 || told || !back || has(version, ".opened")) return code;
    // The older one puts the newer ones aside if they deserve it. It knows what a code means.
    size_t length = strlen(failed);
    snprintf(failed + length, sizeof failed - length, "%s%llu:%d", length ? " " : "", (unsigned long long)version, code);
    setenv("LALIA_FAILED", failed, 1);
    version = older;
  }
  become(version, argv);
}
