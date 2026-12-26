#ifndef LALIA_VOICE_LINE_H
#define LALIA_VOICE_LINE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// One end of a line between the core and the sound worker: bytes in both
// ways, in memory (line.rs). The core makes it and gives it away with its
// functions, so whoever has it needs nothing else of the core. Every call
// passes END. None of them waits. READ and WRITE belong to one thread at a
// time, and the others to any.
typedef struct {
  void* end;
  // Pass a nonempty buffer. How many bytes, or -1 if it would wait.
  // 0 is the end of the line.
  intptr_t (*read)(void* end, uint8_t* bytes, size_t most);
  // The core's queues accept a whole frame (up to 64 KiB) or none of it.
  intptr_t (*write)(void* end, const uint8_t* bytes, size_t most);
  // Who is woken from now on, or nobody: when there may be something to read,
  // when a full line takes bytes again, and at its end. Called at once as
  // well. WAKE may come from any thread, and may neither wait nor use the
  // line. After the next call of WAKES, the one before is not woken any more.
  void (*wakes)(void* end, void (*wake)(void* data), void* data);
  // Wakes this end itself.
  void (*again)(void* end);
  // Ends the line for both. What was written can still be read.
  void (*stop)(void* end);
  // Once, and after everything else.
  void (*drop)(void* end);
} LaliaLine;

// For native checks that play both parts. Drop each end once.
void lalia_line_pair(LaliaLine lines[2]);

#ifdef __cplusplus
}
#endif
#endif
