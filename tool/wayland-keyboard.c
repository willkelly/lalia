// A persistent seat keyboard for linux-typing.py. Temporary keymaps per
// character don't exercise dead keys or the physical keys used by Hangul.
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <xkbcommon/xkbcommon.h>
#include "virtual-keyboard.h"

static struct wl_seat *seat;
static struct zwp_virtual_keyboard_manager_v1 *manager;

static void add(void *data, struct wl_registry *registry, uint32_t id,
                const char *name, uint32_t version) {
  if (!strcmp(name, "wl_seat"))
    seat = wl_registry_bind(registry, id, &wl_seat_interface, 1);
  if (!strcmp(name, "zwp_virtual_keyboard_manager_v1"))
    manager = wl_registry_bind(registry, id,
                              &zwp_virtual_keyboard_manager_v1_interface, 1);
}

static void remove_id(void *data, struct wl_registry *registry, uint32_t id) {}

int main(int argc, char **argv) {
  if (argc != 2 || !getenv("WLR_BACKENDS") ||
      strcmp(getenv("WLR_BACKENDS"), "headless")) return 1;
  struct wl_display *display = wl_display_connect(NULL);
  if (!display) return 1;
  struct wl_registry *registry = wl_display_get_registry(display);
  struct wl_registry_listener listener = {add, remove_id};
  wl_registry_add_listener(registry, &listener, NULL);
  if (wl_display_roundtrip(display) < 0 || !manager || !seat) return 1;
  struct zwp_virtual_keyboard_v1 *keyboard =
      zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(manager, seat);
  struct xkb_context *context = xkb_context_new(0);
  struct xkb_rule_names rules = {.layout = "us", .variant = argv[1]};
  struct xkb_keymap *map = xkb_keymap_new_from_names(context, &rules, 0);
  if (!map) return 1;
  char *keymap = xkb_keymap_get_as_string(map, XKB_KEYMAP_FORMAT_TEXT_V1);
  size_t size = strlen(keymap) + 1;
  int fd = memfd_create("keymap", MFD_CLOEXEC);
  if (write(fd, keymap, size) != (ssize_t)size) return 1;
  zwp_virtual_keyboard_v1_keymap(keyboard, 1, fd, size);
  close(fd);
  if (wl_display_roundtrip(display) < 0) return 1;
  puts("ready");
  fflush(stdout);

  unsigned time = 1, key, down, modifiers;
  while (scanf("%u%u%u", &key, &down, &modifiers) == 3) {
    if (!key) {
      if (wl_display_roundtrip(display) < 0) return 1;
      puts("sent");
      fflush(stdout);
      continue;
    }
    zwp_virtual_keyboard_v1_key(keyboard, time++, key, down);
    zwp_virtual_keyboard_v1_modifiers(keyboard, modifiers, 0, 0, 0);
  }
  return 0;
}
