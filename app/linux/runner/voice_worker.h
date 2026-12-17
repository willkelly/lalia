#ifndef LALIA_VOICE_WORKER_H
#define LALIA_VOICE_WORKER_H

#include <memory>

class MediaBus;
class VoicePanel;

// One processing thread per authenticated link. Both fds stay borrowed
// until return. shutdown() on either fd wakes the worker for teardown.
void voice_run(int control, int media, std::shared_ptr<MediaBus> bus,
               std::shared_ptr<VoicePanel> panel);

#endif
