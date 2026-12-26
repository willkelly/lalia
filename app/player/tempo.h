#pragma once

#include <gst/gst.h>

// Makes the element "laliatempo" known: it gives a track the speed of its
// segment and keeps the pitch. The rows are in doc/linux-playback.md, "Speed
// without a change of pitch". False if GStreamer refuses it.
//
// If stretching takes longer than what it makes lasts, and has fallen a second
// behind, the element posts an application message "lalia-slow", once until the
// next flush. The sound has holes from then on.
bool tempo_register();

// In microseconds. A check can put a slow computer here.
extern gint64 (*tempo_now)();
