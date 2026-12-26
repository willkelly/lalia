#pragma once

#include <flutter_linux/flutter_linux.h>

// The method channel lalia/pictures: `open` takes the address of a LaliaFeed,
// which it owns from then on, and answers with a texture; `close` ends both.
void register_pictures(FlView* view);
