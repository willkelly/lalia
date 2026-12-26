#pragma once

#include <gst/audio/gstaudiosink.h>

#include "media_bus.h"

// Only the player's track knows about the pipeline and its audio ring.
class PlayerTrack final : public MediaTrack {
 public:
  PlayerTrack(std::shared_ptr<MediaBus> bus, GstBus* messages);
  GstElement* sink();
  int write(GstAudioRingBuffer* ring, const void* data, unsigned bytes);
};
