#include "my_application.h"
#ifdef LALIA_MEDIA
#include "../../player/player.h"
#endif

int main(int argc, char** argv) {
  // glibc caches a named TZ even across tzset(). Both spellings mean
  // the system default. Use its reloadable form before starting threads.
  const char* zone = g_getenv("TZ");
  if (g_strcmp0(zone, ":/etc/localtime") == 0 ||
      g_strcmp0(zone, "/etc/localtime") == 0)
    g_unsetenv("TZ");
  // Let GTK 3's IBus module handle keys synchronously in the view's
  // input filter. Its snooper runs before the view can queue the keys.
  // Set both overrides before starting any threads.
  g_autofree char* sync_mode = g_strdup(g_getenv("IBUS_ENABLE_SYNC_MODE"));
  g_autofree char* snooper = g_strdup(g_getenv("IBUS_DISABLE_SNOOPER"));
  g_setenv("IBUS_ENABLE_SYNC_MODE", "1", TRUE);
  g_setenv("IBUS_DISABLE_SNOOPER", "1", TRUE);
#ifdef LALIA_MEDIA
#ifdef LALIA_GST_PLUGINS
  g_autofree char* program = g_file_read_link("/proc/self/exe", nullptr);
  g_autofree char* folder = program ? g_path_get_dirname(program) : nullptr;
  if (folder) init_player(folder);
#else
  init_player(nullptr);
#endif
#endif
  g_autoptr(MyApplication) app = my_application_new(sync_mode, snooper);
  return g_application_run(G_APPLICATION(app), argc, argv);
}
