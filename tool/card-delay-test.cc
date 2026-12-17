#include "card_delay.h"

int main() {
  gst_init(nullptr, nullptr);
  CardDelay delay;
  auto push = [&](unsigned ms, bool accept = true) -> GstClockTime {
    g_autoptr(GstBuffer) buffer = gst_buffer_new();
    GST_BUFFER_PTS(buffer) = ms * GST_MSECOND;
    g_autoptr(GstSample) sample =
        gst_sample_new(buffer, nullptr, nullptr, nullptr);
    auto* input = sample;
    g_assert_true(delay.apply(sample) == accept);
    if (!accept) g_assert_true(sample == input);
    return sample ? GST_BUFFER_PTS(gst_sample_get_buffer(sample))
                  : GST_CLOCK_TIME_NONE;
  };

  // Skip three callbacks before 600 ms, then four before 1200 ms.
  for (unsigned ms = 0; ms <= 440; ms += 40) push(ms);
  g_assert_cmpuint(push(600), ==, 440 * GST_MSECOND);
  for (unsigned ms = 640; ms <= 1000; ms += 40) push(ms);
  g_assert_cmpuint(push(1200), ==, 920 * GST_MSECOND);

  // No old picture may survive a clear. Seven slots fit; an eighth
  // sample before the oldest is due must fail without replacing it.
  delay.clear();
  for (unsigned ms = 2000; ms <= 2240; ms += 40)
    g_assert_cmpuint(push(ms), ==, GST_CLOCK_TIME_NONE);
  push(2279, false);
  g_assert_cmpuint(push(2280), ==, 2000 * GST_MSECOND);
}
