#ifndef RUNNER_NOTIFY_ACTIVATION_H_
#define RUNNER_NOTIFY_ACTIVATION_H_

#include <functional>
#include <memory>

#include "notify_click.h"

namespace notify {

using Queue = std::function<bool(Click)>;

// Registration and revocation both run on the window thread. An outstanding
// COM reference can only queue a message while its own session is alive.
class Activation {
 public:
  virtual ~Activation() = default;
};

std::unique_ptr<Activation> Listen(Queue queue);

}  // namespace notify

#endif  // RUNNER_NOTIFY_ACTIVATION_H_
