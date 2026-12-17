// GTK 3 control for the Wayland Return ordering test. No Flutter or key queue.
// Type ab Return cd Return, then keypad Enter to finish.
#include <gtk/gtk.h>

static unsigned submissions;
static gboolean failed;

static void submit(GtkEntry *entry, gpointer data) {
  const char *text = gtk_entry_get_text(entry);
  g_print("submit: [%s]\n", text);
  const char *expected[] = {"ab", "cd"};
  if (submissions >= G_N_ELEMENTS(expected) ||
      !g_str_equal(text, expected[submissions]))
    failed = TRUE;
  submissions++;
  gtk_entry_set_text(entry, "");
}

static gboolean press(GtkEntry *entry, GdkEventKey *key, gpointer data) {
  g_print("press: %s [%s]\n", gdk_keyval_name(key->keyval),
          gtk_entry_get_text(entry));
  if (key->keyval != GDK_KEY_KP_Enter) return FALSE;
  if (*gtk_entry_get_text(entry)) failed = TRUE;
  gtk_main_quit();
  return TRUE;
}

int main(int argc, char **argv) {
  gtk_init(&argc, &argv);
  GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
  GtkWidget *entry = gtk_entry_new();
  gtk_container_add(GTK_CONTAINER(window), entry);
  g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
  g_signal_connect(entry, "activate", G_CALLBACK(submit), NULL);
  g_signal_connect(entry, "key-press-event", G_CALLBACK(press), NULL);
  gtk_widget_grab_focus(entry);
  gtk_widget_show_all(window);
  gtk_main();
  return failed || submissions != 2;
}
