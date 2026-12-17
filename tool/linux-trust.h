/* Lalia's extension to Guix run-in-namespace.c, 2026-12-14.
   SPDX-License-Identifier: AGPL-3.0-or-later

   Both relocation engines hide the host /gnu/store. On Guix System even
   /etc/ssl and profile paths can point into it. Save the original settings
   for external programs, including when the wrapper skips relocation. */

#include <stdint.h>
#include <signal.h>

static void
save_host_variable (const char *name, const char *saved)
{
  const char *value = getenv (name);
  if (value ? setenv (saved, value, 1) : unsetenv (saved))
    exit (EXIT_FAILURE);
}

static int
in_host_store (const char *path)
{
  char resolved[PATH_MAX];
  size_t n = strlen (original_store);
  return path && realpath (path, resolved)
    && !strncmp (resolved, original_store, n) && resolved[n] == '/';
}

/* Keep files separate: a malformed PEM must not run into the next file,
   and previews using an explicit bundle must not gain directory roots.
   Like rustls-native-certs, read each regular file only once, including
   when openssl rehash has made several links to the same certificate. */
static int
copy_root (const char *path, const char *directory, const char *target)
{
  struct stat st;
  if (stat (path, &st))
    return errno == ENOENT;  /* Dangling directory link. */
  if (!S_ISREG (st.st_mode))
    return 1;
  char name[64];
  snprintf (name, sizeof name, "%ju-%ju", (uintmax_t) st.st_dev,
            (uintmax_t) st.st_ino);
  char *copy = concat (directory, name);
  FILE *out = fopen (copy, "wx");
  int ok = !out && errno == EEXIST;
  if (out)
    {
      FILE *in = fopen (path, "r");
      if (in)
        {
          char data[8192];
          size_t len;
          while ((len = fread (data, 1, sizeof data, in)))
            if (fwrite (data, 1, len, out) != len)
              break;
          ok = feof (in) && !ferror (in) && !ferror (out);
          fclose (in);
        }
      if (fclose (out))
        ok = 0;
    }
  /* Preserve the subject-hash names used by OpenSSL CApath lookups. */
  ok = ok && !link (copy, target);
  free (copy);
  return ok;
}

/* First look for a directory or individual link into the host store.
   If any are hidden, snapshot the selected directories one level deep. */
static int
cert_dirs (const char *paths, const char *snapshot, char **selected)
{
  char *copy = strdup (paths ? paths : ""), *rest = copy, *path;
  int found = 0;
  if (!copy)
    return -1;
  while ((path = strsep (&rest, ":")))
    {
      if (!snapshot && in_host_store (path))
        {
          found = 1;
          break;
        }
      DIR *dir = opendir (path);
      if (!dir)
        continue;
      /* Distinct directories can contain different roots with the same
         name. Keep them separate and in the caller's search order. */
      char *dest = NULL;
      if (snapshot)
        {
          dest = concat (snapshot, "certs-XXXXXX");
          char *next;
          if (!mkdtemp (dest)
              || asprintf (&next, "%s%s%s", *selected ? *selected : "",
                           *selected ? ":" : "", dest) < 0)
            {
              free (dest);
              closedir (dir);
              found = -1;
              break;
            }
          free (*selected);
          *selected = next;
        }
      for (;;)
        {
          errno = 0;
          struct dirent *entry = readdir (dir);
          if (!entry)
            {
              if (errno)
                found = -1;
              break;
            }
          if (entry->d_type == DT_DIR || !strcmp (entry->d_name, ".")
              || !strcmp (entry->d_name, ".."))
            continue;
          char *file = concat (path, entry->d_name);
          if (snapshot)
            {
              char *target = concat (dest, entry->d_name);
              if (!copy_root (file, snapshot, target))
                {
                  fprintf (stderr, "Lalia could not copy certificate %s\n", file);
                  found = -1;
                }
              free (target);
            }
          else if (in_host_store (file))
            found = 1;
          free (file);
          if (found)
            break;
        }
      closedir (dir);
      free (dest);
      if (found)
        break;
    }
  free (copy);
  return found;
}

/* PRoot ignores shutdown signals, so address the private process group
   including its guest. Keep the launcher alive to remove the snapshot. */
static int
wait_for_command (pid_t child, const sigset_t *signals)
{
  for (;;)
    {
      int sig = sigwaitinfo (signals, NULL);
      if (sig == SIGCHLD)
        {
          int status;
          pid_t result = waitpid (child, &status, WNOHANG);
          if (result != 0)
            return result > 0 && WIFEXITED (status) ? WEXITSTATUS (status) : 255;
        }
      else if (sig > 0)
        {
          if (kill (-child, sig) && errno == ESRCH)
            kill (child, sig);  /* Before setsid. */
        }
      else if (errno != EINTR)
        return 255;
    }
}

static void
preserve_host_trust (void)
{
  const char *file = getenv ("SSL_CERT_FILE");
  const char *dirs = getenv ("SSL_CERT_DIR");
  if (!file && !dirs)
    {
      /* Linux probe order in openssl-probe 0.2.2. Never add defaults
         when the caller has selected a file or a directory. */
      static const char *files[] = {
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        "/etc/pki/tls/certs/ca-bundle.crt", "/etc/ssl/ca-bundle.pem",
        "/etc/pki/tls/cacert.pem", "/etc/ssl/cert.pem",
        "/opt/etc/ssl/certs/ca-certificates.crt", "/etc/ssl/certs/cacert.pem"
      };
      for (size_t i = 0; i < sizeof files / sizeof *files; i++)
        if (!access (files[i], F_OK))
          {
            file = files[i];
            break;
          }
      dirs = "/etc/ssl/certs:/etc/pki/tls/certs:/etc/security/certificates";
    }
  int hidden = cert_dirs (dirs, NULL, NULL);
  if (!hidden && !in_host_store (file))
    return;

  sigset_t signals, original;
  sigemptyset (&signals);
  sigaddset (&signals, SIGCHLD);
  sigaddset (&signals, SIGTERM);
  sigaddset (&signals, SIGINT);
  sigaddset (&signals, SIGHUP);
  if (sigprocmask (SIG_BLOCK, &signals, &original))
    exit (EXIT_FAILURE);
  const char *runtime = getenv ("XDG_RUNTIME_DIR");
  char *directory = concat (runtime && *runtime == '/' && !strchr (runtime, ':')
                            ? runtime : "/tmp",
                            "lalia-ca-XXXXXX");
  char *bundle = NULL, *selected = NULL;
  if (hidden < 0 || !mkdtemp (directory))
    goto fail;
  if (file)
    {
      bundle = concat (directory, "bundle.pem");
      if (!copy_root (file, directory, bundle) || access (bundle, R_OK))
        {
          fprintf (stderr, "Lalia could not copy certificate bundle %s\n", file);
          goto remove;
        }
    }
  if (hidden && (cert_dirs (dirs, directory, &selected) < 0 || !selected))
    goto remove;

  /* The desktop starts a separate peer and closes inherited descriptors.
     Keep the private directory alive until the relocated command exits. */
  signal (SIGCHLD, SIG_DFL);
  signal (SIGINT, SIG_DFL);
  signal (SIGTERM, SIG_DFL);
  signal (SIGHUP, SIG_DFL);
  pid_t child = fork ();
  if (child == 0)
    {
      if (setsid () < 0 || sigprocmask (SIG_SETMASK, &original, NULL)
          || (bundle && setenv ("SSL_CERT_FILE", bundle, 1))
          || (dirs && setenv ("SSL_CERT_DIR", selected ? selected : dirs, 1)))
        _exit (EXIT_FAILURE);
      free (bundle);
      free (selected);
      free (directory);
      return;
    }
  if (child > 0)
    {
      int status = wait_for_command (child, &signals);
      rm_rf (directory);
      _exit (status);
    }
 remove:
  rm_rf (directory);
 fail:
  free (directory);
  free (bundle);
  free (selected);
  fprintf (stderr, "Lalia could not preserve the host's trusted certificates.\n");
  if (sigprocmask (SIG_SETMASK, &original, NULL)
      || setenv ("SSL_CERT_FILE", "/dev/null", 1) || unsetenv ("SSL_CERT_DIR"))
    exit (EXIT_FAILURE);
}
