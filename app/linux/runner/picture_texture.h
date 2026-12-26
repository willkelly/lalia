#pragma once

#include <flutter_linux/flutter_linux.h>

#include "../../../backend/screen/feed.h"

G_DECLARE_FINAL_TYPE(PictureTexture, picture_texture, LALIA, PICTURE_TEXTURE,
                     FlPixelBufferTexture)

// Owns the feed, and shows its newest picture whenever Flutter draws.
PictureTexture* picture_texture_new(const LaliaFeed* feed);
