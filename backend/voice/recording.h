#ifndef LALIA_VOICE_RECORDING_H
#define LALIA_VOICE_RECORDING_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "line.h"

#ifdef __cplusplus
extern "C" {
#endif

// The sound of an app that is shared. One thread owns it. False: the core
// wants no more, or it broke, and the recording has to end.
typedef struct LaliaRecording LaliaRecording;

// The line stays until the recording is destroyed.
LaliaRecording* lalia_recording_create(const LaliaLine* line,
                                       uint64_t number);
void lalia_recording_destroy(LaliaRecording*);
// Try a pending write again when the line wakes.
bool lalia_recording_pump(LaliaRecording*);
// 48 kHz, left and right. The clock is the monotonic one.
bool lalia_recording_hear(LaliaRecording*, uint32_t stream,
                          const float (*sound)[2], size_t count,
                          uint64_t now_us);
// The stream paused or ended.
bool lalia_recording_rest(LaliaRecording*, uint32_t stream, uint64_t now_us);
// Whether the app has a stream at all.
bool lalia_recording_plays(LaliaRecording*, bool plays);

#ifdef __cplusplus
}
#endif
#endif
