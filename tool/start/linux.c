// The program `lalia` of the Linux download. The real one is lalia-app, and
// without GTK 3 the system refuses to start that: after a double click nothing
// at all would happen. This one is linked statically, so it starts everywhere,
// and lets a script look first. File managers often open a script as text.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char** argv) {
  char script[4096];
  const char* name = "/lib/start.sh";
  ssize_t length = readlink("/proc/self/exe", script, sizeof script - strlen(name) - 1);
  if (length < 0) {
    perror("lalia");
    return 1;
  }
  script[length] = 0;
  strcpy(strrchr(script, '/'), name);
  char** args = calloc(argc + 2, sizeof *args);
  if (!args) return 1;
  args[0] = "sh";
  args[1] = script;
  for (int i = 1; i < argc; i++) args[i + 1] = argv[i];
  execv("/bin/sh", args);
  perror("/bin/sh");
  return 1;
}
