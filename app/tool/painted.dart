import 'dart:async';
import 'dart:developer' show Timeline;
import 'dart:ui' show FramePhase, FrameTiming;

import 'package:flutter/widgets.dart';

/// endOfFrame completes on the UI thread. The private display must not be
/// sampled while the raster thread is still drawing the previous picture.
Future<void> painted() async {
  final binding = WidgetsBinding.instance;
  final start = Timeline.now;
  final painted = Completer<void>();
  void report(List<FrameTiming> timings) {
    if (timings.any(
      (t) => t.timestampInMicroseconds(FramePhase.buildStart) >= start,
    )) {
      binding.removeTimingsCallback(report);
      painted.complete();
    }
  }

  binding.addTimingsCallback(report);
  binding.scheduleFrame();
  await painted.future;
}
