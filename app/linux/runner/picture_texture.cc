#include "picture_texture.h"

struct _PictureTexture {
  FlPixelBufferTexture parent_instance;
  const LaliaFeed* feed;
  // Only the render thread replaces the pixels returned to Flutter.
  LaliaPicture shown;
};

G_DEFINE_TYPE(PictureTexture, picture_texture,
              fl_pixel_buffer_texture_get_type())

static gboolean copy_pixels(FlPixelBufferTexture* base, const uint8_t** buffer,
                            uint32_t* width, uint32_t* height, GError**) {
  auto* self = LALIA_PICTURE_TEXTURE(base);
  LaliaPicture next;
  if (self->feed->take(self->feed, &next)) {
    if (self->shown.owner) self->feed->drop(self->shown);
    self->shown = next;
  }
  if (!self->shown.owner) {
    static constexpr uint8_t transparent[4] = {};
    *buffer = transparent;
    *width = *height = 1;
    return TRUE;
  }
  *buffer = self->shown.rgba;
  *width = self->shown.width;
  *height = self->shown.height;
  return TRUE;
}

static void picture_texture_finalize(GObject* object) {
  auto* self = LALIA_PICTURE_TEXTURE(object);
  if (self->shown.owner) self->feed->drop(self->shown);
  self->feed->release(self->feed);
  G_OBJECT_CLASS(picture_texture_parent_class)->finalize(object);
}

static void picture_texture_class_init(PictureTextureClass* klass) {
  FL_PIXEL_BUFFER_TEXTURE_CLASS(klass)->copy_pixels = copy_pixels;
  G_OBJECT_CLASS(klass)->finalize = picture_texture_finalize;
}

static void picture_texture_init(PictureTexture*) {}

PictureTexture* picture_texture_new(const LaliaFeed* feed) {
  auto* self =
      LALIA_PICTURE_TEXTURE(g_object_new(picture_texture_get_type(), nullptr));
  self->feed = feed;
  return self;
}
