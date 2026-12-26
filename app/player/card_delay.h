#pragma once

#include <gst/gst.h>

#include <deque>

// GTK can coalesce samples. Select the newest VP8 card picture due by PTS
// instead of counting calls to present(). First exercise a passing delay.
class CardDelay {
 public:
  CardDelay() = default;
  CardDelay(const CardDelay&) = delete;
  CardDelay& operator=(const CardDelay&) = delete;
  ~CardDelay() { clear(); }

  void clear() {
    for (auto* sample : pending) gst_sample_unref(sample);
    pending.clear();
  }

  // Exchange the caller's reference for a due picture, or null while filling.
  bool apply(GstSample*& sample) {
    const auto pts = GST_BUFFER_PTS(gst_sample_get_buffer(sample));
    if (!GST_CLOCK_TIME_IS_VALID(pts)) return false;
    const auto lag = (pts < GST_SECOND ? 160 : 280) * GST_MSECOND;
    g_autoptr(GstSample) due = nullptr;
    while (!pending.empty() &&
           GST_BUFFER_PTS(gst_sample_get_buffer(pending.front())) + lag <= pts) {
      g_clear_pointer(&due, gst_sample_unref);
      due = pending.front();
      pending.pop_front();
    }
    if (pending.size() >= 7) return false;  // 280 ms at 25 fps.
    pending.push_back(sample);
    sample = g_steal_pointer(&due);
    return true;
  }

 private:
  std::deque<GstSample*> pending;
};
