#include "video_texture.h"

#include <dlfcn.h>
#include <epoxy/gl.h>

#include <mutex>
#include <utility>

#include "video_draw.h"

namespace {
using Take = decltype(&lalia_take_frame);

// Do not extend the fixed-size LaliaFeed table. Ask the library which
// supplied it for the optional plane accessor; old cores give us RGBA.
Take accessor(const LaliaFeed* feed) {
  Dl_info info{};
  if (!dladdr(reinterpret_cast<void*>(feed->take), &info)) return nullptr;
  void* core = dlopen(info.dli_fname, RTLD_NOW | RTLD_NOLOAD);
  if (!core) return nullptr;
  auto take = reinterpret_cast<Take>(dlsym(core, "lalia_take_frame"));
  dlclose(core);
  return take;
}

struct Slot {
  std::mutex mutex;
  std::unique_ptr<video::Frame> pending;
  std::function<void()> failed;
  std::shared_ptr<const LaliaFeed> feed;
  Take take = nullptr;
  bool clear = true;
  uint64_t generation = 0;
  uint64_t drawn_generation = 0;  // raster thread only
  video::Draw draw;  // raster thread only
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
  DisplayedFrame displayed{GST_CLOCK_TIME_NONE, 0, 0};
#endif

  bool populate() {
    std::unique_lock lock(mutex);
    auto frame = std::move(pending);
    auto refused = std::move(failed);
    const bool reset = std::exchange(clear, false);
    auto source = feed;
    const auto current = generation;
    const auto planes = take;
    lock.unlock();
    if (current != drawn_generation) {
      draw.new_source();
      drawn_generation = current;
    }
    if (source) {
      LaliaFrame next{};
      if (planes ? planes(source.get(), &next)
                 : source->take(source.get(), &next.picture)) {
        if (!planes)
          next.length = size_t(next.picture.width) * next.picture.height * 4;
        frame = std::make_unique<video::Frame>();
        if (!frame->take(next, source->drop)) {
          draw.upload(nullptr);
          return false;
        }
      }
    }
    const bool changed = frame || reset;
    if (changed && !draw.upload(frame.get())) {
      draw.upload(nullptr);
      if (refused) refused();
      return false;
    }
    lock.lock();
    // Clear or reuse raced a draw. Never return the previous source's
    // pixels for a newly opened slot, even when the next sample is pending.
    if (current != generation) {
      lock.unlock();
      return draw.upload(nullptr);
    }
    if (!changed) return draw.available();
#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
    displayed.pts = frame ? frame->pts : GST_CLOCK_TIME_NONE;
    displayed.copied_at_us = frame ? g_get_monotonic_time() : 0;
    if (frame) ++displayed.uploads;
    if (draw.used_planes) ++displayed.plane_draws;
#endif
    return true;
  }
};
}  // namespace

struct _VideoTexture {
  FlTextureGL parent_instance;
  Slot* slot;
};

G_DEFINE_TYPE(VideoTexture, video_texture, fl_texture_gl_get_type())

static gboolean populate(FlTextureGL* base, uint32_t* target, uint32_t* name,
                         uint32_t* width, uint32_t* height, GError** error) {
  auto& slot = *LALIA_VIDEO_TEXTURE(base)->slot;
  if (!slot.populate()) {
    g_set_error_literal(error, G_IO_ERROR, G_IO_ERROR_FAILED,
                        "Could not upload the video frame");
    return FALSE;
  }
  *target = GL_TEXTURE_2D;
  *name = slot.draw.output;
  *width = slot.draw.width;
  *height = slot.draw.height;
  return TRUE;
}

static void video_texture_finalize(GObject* object) {
  delete LALIA_VIDEO_TEXTURE(object)->slot;
  G_OBJECT_CLASS(video_texture_parent_class)->finalize(object);
}

static void video_texture_class_init(VideoTextureClass* klass) {
  FL_TEXTURE_GL_CLASS(klass)->populate = populate;
  G_OBJECT_CLASS(klass)->finalize = video_texture_finalize;
}

static void video_texture_init(VideoTexture* self) { self->slot = new Slot; }

VideoTexture* video_texture_new() {
  return LALIA_VIDEO_TEXTURE(g_object_new(video_texture_get_type(), nullptr));
}

void video_texture_feed(VideoTexture* texture, const LaliaFeed* feed) {
  auto& slot = *texture->slot;
  std::shared_ptr<const LaliaFeed> next;
  if (feed) next.reset(feed, feed->release);
  const auto take = feed ? accessor(feed) : nullptr;
  std::lock_guard lock(slot.mutex);
  next.swap(slot.feed);
  ++slot.generation;
  slot.take = take;
  slot.clear = true;
}

void video_texture_clear(VideoTexture* texture) {
  auto& slot = *texture->slot;
  std::unique_ptr<video::Frame> old;
  std::lock_guard lock(slot.mutex);
  old.swap(slot.pending);
  slot.failed = {};
  ++slot.generation;
  slot.clear = true;
}

bool video_texture_push(VideoTexture* texture, GstSample* sample,
                        const std::shared_ptr<video::FilmFrames>& film,
                        std::function<void()> failed) {
  auto frame = std::make_unique<video::Frame>();
  if (!texture || !frame->map(sample)) return false;
  frame->film = film;
  auto& slot = *texture->slot;
  std::lock_guard lock(slot.mutex);
  frame.swap(slot.pending);
  slot.failed = std::move(failed);
  slot.clear = false;
  return true;
}

#if defined(LALIA_WATCH_CHECK) || defined(LALIA_PLAYER_CHECK)
DisplayedFrame video_texture_displayed(VideoTexture* texture) {
  auto& slot = *texture->slot;
  std::lock_guard lock(slot.mutex);
  auto frame = slot.displayed;
  frame.read_at_us = g_get_monotonic_time();
  return frame;
}
#endif
