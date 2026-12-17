#ifndef LALIA_VOICE_ENGINE_H
#define LALIA_VOICE_ENGINE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// One handle per call, confined to its processing worker. NULL is rejected
// (destroy accepts NULL). Non-null buffers must be initialized, valid and
// disjoint. Destroy the handle exactly once, after the last operation.
typedef struct LaliaVoice LaliaVoice;
typedef struct {
  uint32_t sequence;
  uint32_t size;
  uint8_t data[80];
} LaliaPacket;

size_t lalia_voice_latency(void);  // 48 kHz samples
LaliaVoice* lalia_voice_create(uint64_t generation, const uint8_t genesis[32],
                               const uint8_t call[32], bool headphones);
void lalia_voice_destroy(LaliaVoice*);

// Control operations, off the audio callback. Route reset purges bindings
// and closes capture; seat reservations and high-water marks survive.
bool lalia_voice_route(LaliaVoice*, uint64_t generation, bool headphones);
// Retires bindings and cancels pending or current capture. Undeafening
// restores neither: bind new stream IDs and prepare a fresh request.
bool lalia_voice_deafen(LaliaVoice*, uint64_t generation, bool deafened);
bool lalia_voice_bind(LaliaVoice*, uint64_t generation, uint64_t stream,
                      const uint8_t account[32]);
bool lalia_voice_flush(LaliaVoice*, uint64_t generation, uint64_t stream);
// Open only after local preparation AND a matching peer gate. Closing
// also cancels a pending request. Request and stream IDs increase from 1.
bool lalia_voice_prepare(LaliaVoice*, uint64_t generation, uint64_t request);
bool lalia_voice_gate(LaliaVoice*, uint64_t generation, uint64_t request,
                      bool open);
bool lalia_voice_rate(LaliaVoice*, uint64_t generation, uint64_t request,
                      uint32_t kbps, uint32_t loss_percent);

// Arrival and tick positions count 48 kHz samples from call start.
// A false receive is a dropped packet, not a call failure.
bool lalia_voice_receive(LaliaVoice*, uint64_t generation, uint64_t stream,
                         uint64_t arrival, const LaliaPacket*);
// Run every 480 samples. Pass post-APM capture or NULL and request 0
// while muted or priming before the first capture sample. Render the
// output verbatim and use it as the echo reference.
// When size is nonzero, forward only under this same generation/request.
// FAILED: interrupt the route immediately; no output or encode is valid.
// CAPTURE_CLOSED: notify the peer and stop capture; output remains valid.
enum { LALIA_FAILED, LALIA_RENDERED, LALIA_CAPTURE_CLOSED };
uint8_t lalia_voice_tick(LaliaVoice*, uint64_t generation, uint64_t at,
                         const float media[480][2], uint64_t request,
                         const float* capture, float output[480][2],
                         LaliaPacket* encoded);

#ifdef __cplusplus
}
#endif
#endif
