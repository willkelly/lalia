import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import '../core/voice_runner.dart' show VoiceRunner;
import 'theme.dart';

/// How sure the detector is that I speak, and from where on it sends. Both
/// are 0 to 100.
typedef SpeechLevel = ({int heard, int mark});

/// Asks the worker for levels while it is on the screen.
class VoiceLevel extends StatefulWidget {
  const VoiceLevel({
    super.key,
    required this.runner,
    required this.level,
    required this.open,
    required this.mark,
    required this.onMark,
  });
  final VoiceRunner runner;

  /// Null before the worker has said anything.
  final ValueListenable<SpeechLevel?> level;

  /// Whether my microphone is.
  final bool open;

  /// Mine, or null for automatic.
  final int? mark;
  final void Function(int? mark) onMark;

  @override
  State<VoiceLevel> createState() => _VoiceLevelState();
}

class _VoiceLevelState extends State<VoiceLevel> {
  @override
  void initState() {
    super.initState();
    widget.runner.levels(on: true);
  }

  @override
  void dispose() {
    widget.runner.levels(on: false);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => ValueListenableBuilder(
    valueListenable: widget.level,
    builder: (context, level, _) {
      final look = Look.of(context);
      final mark = widget.mark ?? level?.mark;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Text('It sends while the bar is past the mark.'),
          Stack(
            alignment: Alignment.center,
            children: [
              Semantics(
                identifier: 'voice-level',
                container: true,
                label: 'Speech heard',
                value: widget.open ? '${level?.heard ?? 0}' : 'Off',
                child: Padding(
                  // As wide as the way of the mark.
                  padding: const EdgeInsets.symmetric(horizontal: 24),
                  child: LinearProgressIndicator(
                    minHeight: 8,
                    borderRadius: BorderRadius.circular(4),
                    value: widget.open ? (level?.heard ?? 0) / 100 : 0,
                    color: mark != null && (level?.heard ?? 0) >= mark
                        ? look.accent
                        : look.textDim,
                    backgroundColor: look.line,
                  ),
                ),
              ),
              if (mark != null)
                Semantics(
                  identifier: 'voice-mark',
                  container: true,
                  child: SliderTheme(
                    // The level is its track.
                    data: SliderTheme.of(context).copyWith(
                      activeTrackColor: Colors.transparent,
                      inactiveTrackColor: Colors.transparent,
                      activeTickMarkColor: Colors.transparent,
                      inactiveTickMarkColor: Colors.transparent,
                      thumbColor: look.text,
                    ),
                    child: Slider(
                      max: 100,
                      divisions: 100,
                      value: mark.toDouble(),
                      semanticFormatterCallback: (v) => '${v.round()}',
                      onChanged: (v) => widget.onMark(v.round()),
                    ),
                  ),
                ),
            ],
          ),
          Wrap(
            alignment: WrapAlignment.spaceBetween,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                [
                  widget.mark == null ? 'Mark: automatic' : 'Mark: your own',
                  if (!widget.open) 'The microphone is off.',
                ].join(' · '),
                style: TextStyle(fontSize: 14, color: look.textDim),
              ),
              if (widget.mark != null)
                OutlinedButton(
                  onPressed: () => widget.onMark(null),
                  child: const Text('Reset to automatic'),
                ),
            ],
          ),
        ],
      );
    },
  );
}
