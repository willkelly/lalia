// Test IM for linux-wayland --reuse. Keep a single preedit open across
// resets. A missed reset of F6/F7 commits in the wrong conversation.
// F8 cancels instead, and F9 repeats the empty change after cancellation.
#include <gtk/gtk.h>
#include <gtk/gtkimmodule.h>
#include <stdio.h>

typedef struct {
  GtkIMContext parent;
  gboolean started;
  const char *text;
} Reuse;
typedef GtkIMContextClass ReuseClass;
G_DEFINE_DYNAMIC_TYPE(Reuse, reuse, GTK_TYPE_IM_CONTEXT)

static void preedit(GtkIMContext *context, char **text, PangoAttrList **attrs,
                    int *cursor) {
  Reuse *self = (Reuse *)context;
  if (text) *text = g_strdup(self->text);
  if (attrs) *attrs = pango_attr_list_new();
  if (cursor) *cursor = g_utf8_strlen(self->text, -1);
}

static void reset(GtkIMContext *context) {
  Reuse *self = (Reuse *)context;
  if (!*self->text) return;
  const char *preview = self->text;
  self->text = "";
  g_signal_emit_by_name(self, "preedit-changed");
  if (!g_str_equal(preview, "다"))
    g_signal_emit_by_name(self, "commit", preview);
}

static gboolean filter(GtkIMContext *context, GdkEventKey *key) {
  Reuse *self = (Reuse *)context;
  if (key->type != GDK_KEY_PRESS || key->is_modifier) return FALSE;
  if (key->keyval == GDK_KEY_F9) {
    // Repeat the empty change after the reset reply, without ending.
    g_signal_emit_by_name(self, "preedit-changed");
    return TRUE;
  }
  if (key->keyval >= GDK_KEY_F6 && key->keyval <= GDK_KEY_F8) {
    if (!self->started) {
      self->started = TRUE;
      // Another multicontext can start without ending first. Once this
      // one takes over, the old context must have no outstanding listener.
      g_autoptr(GtkIMContext) other = gtk_im_multicontext_new();
      g_signal_emit_by_name(other, "preedit-start");
      g_signal_emit_by_name(self, "preedit-start");
      guint changed = g_signal_lookup("preedit-changed", GTK_TYPE_IM_CONTEXT);
      guint end = g_signal_lookup("preedit-end", GTK_TYPE_IM_CONTEXT);
      if (g_signal_has_handler_pending(other, changed, 0, TRUE) ||
          g_signal_has_handler_pending(other, end, 0, TRUE))
        g_error("preedit listener left on the previous multicontext");
    }
    const char *candidates[] = {"가", "나", "다"};
    self->text = candidates[key->keyval - GDK_KEY_F6];
    g_signal_emit_by_name(self, "preedit-changed");
    g_print("candidate: %s\n", self->text);
    fflush(stdout);
    return TRUE;
  }
  if (key->keyval >= GDK_KEY_0 && key->keyval <= GDK_KEY_9 &&
      !(key->state & GDK_MOD1_MASK)) {
    reset(context);
    char text[] = {key->keyval, 0};
    g_signal_emit_by_name(self, "commit", text);
    return TRUE;
  }
  return FALSE;
}

static void reuse_init(Reuse *self) { self->text = ""; }
static void reuse_class_init(ReuseClass *klass) {
  klass->get_preedit_string = preedit;
  klass->filter_keypress = filter;
  klass->reset = reset;
}
static void reuse_class_finalize(ReuseClass *klass) {}
void im_module_init(GTypeModule *module) { reuse_register_type(module); }
void im_module_exit(void) {}
void im_module_list(const GtkIMContextInfo ***contexts, int *count) {
  static const GtkIMContextInfo info = {"reuse", "reuse", "", "", ""};
  static const GtkIMContextInfo *list[] = {&info};
  *contexts = list;
  *count = 1;
}
GtkIMContext *im_module_create(const char *id) {
  return g_object_new(reuse_get_type(), NULL);
}
