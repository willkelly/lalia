// A program that offers one thing by copying and by dragging, as a file
// manager or a browser does. For tool/linux-files.py; GTK 3.
// gtk-source COPY|DRAG TYPE=FILE... : the content of FILE under each TYPE
#include <gtk/gtk.h>
#include <stdio.h>
#include <string.h>

static char **offers;

static void give(GtkSelectionData *selection, guint which) {
  g_autofree char *bytes = NULL;
  gsize length = 0;
  const char *file = strchr(offers[which], '=') + 1;
  if (!g_file_get_contents(file, &bytes, &length, NULL)) return;
  // What was asked for. The type is all before the first "=".
  printf("%.*s\n", (int)(file - offers[which] - 1), offers[which]);
  fflush(stdout);
  gtk_selection_data_set(selection, gtk_selection_data_get_target(selection), 8,
                         (const guchar *)bytes, length);
}

static void copied(GtkClipboard *clipboard, GtkSelectionData *selection,
                   guint which, gpointer data) {
  give(selection, which);
}

static void dragged(GtkWidget *widget, GdkDragContext *context,
                    GtkSelectionData *selection, guint which, guint time,
                    gpointer data) {
  give(selection, which);
}

int main(int argc, char **argv) {
  gtk_init(&argc, &argv);
  offers = argv + 2;
  const gint count = argc - 2;
  g_autofree GtkTargetEntry *targets = g_new0(GtkTargetEntry, count);
  for (gint i = 0; i < count; i++) {
    targets[i].target = g_strndup(offers[i], strchr(offers[i], '=') - offers[i]);
    targets[i].info = i;
  }
  GtkWidget *window = gtk_window_new(GTK_WINDOW_POPUP);
  gtk_window_set_default_size(GTK_WINDOW(window), 60, 60);
  gtk_window_move(GTK_WINDOW(window), 0, 0);
  if (g_str_equal(argv[1], "COPY")) {
    gtk_clipboard_set_with_data(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD),
                                targets, count, copied, NULL, NULL);
  } else {
    gtk_widget_add_events(window, GDK_BUTTON_PRESS_MASK | GDK_BUTTON_RELEASE_MASK);
    gtk_drag_source_set(window, GDK_BUTTON1_MASK, targets, count, GDK_ACTION_COPY);
    g_signal_connect(window, "drag-data-get", G_CALLBACK(dragged), NULL);
    g_signal_connect(window, "drag-end", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
  }
  puts("offered");
  fflush(stdout);
  gtk_main();
  return 0;
}
