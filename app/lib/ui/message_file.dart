import 'dart:math';

import 'package:flutter/material.dart';

import '../core/outside.dart' show isolated;
import '../core/protocol.dart' show FileUse, FileUseState, NamedFile, PlaceData;
import '../core/voice.dart' show PostedFilm;
import 'appearance.dart' show openPostedAppearance;
import 'file_card.dart' show byteProgress, byteSize;
import 'hint.dart';
import 'ident.dart';
import 'message_picture.dart' show PicturePixels, showsPicture;
import 'model.dart';
import 'pane.dart' show iconScale, logStrut;
import 'path.dart' show lastName;
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

const placeWarning = 'May contain the place where it was taken';

/// What is said of a file, or null when its name and size are enough.
String? fileUseText(FileUse use) => switch (use.state) {
  FileUseState.draft => switch (use.placeData) {
    PlaceData.removed =>
      'Place and camera data removed${use.originalKnown ? '. The original keeps them.' : ''}',
    PlaceData.kept => 'With place and camera data',
    PlaceData.unknown => placeWarning,
    null => null,
  },
  FileUseState.here => null,
  FileUseState.fetching =>
    '${byteProgress(use.done, use.file.size)}'
        '${use.from == null ? '' : ' from ${use.from}'}',
  FileUseState.waiting => 'Waiting for its turn',
  FileUseState.nobodyHasIt => 'Nobody online has it. It continues by itself.',
  FileUseState.nobodyOnline => 'Nobody else is online. It continues by itself.',
  FileUseState.mismatch => 'The content does not match what the sender signed.',
  FileUseState.storeFault => use.reason ?? 'This device cannot keep files.',
  FileUseState.saving => 'Saving',
  FileUseState.cannotSave => use.reason ?? 'It cannot be saved.',
  FileUseState.notThere =>
    '${switch (use.reason) {
          final path? => 'The folder ${isolated(lastName(path))}',
          null => 'Its folder',
        }} is not there. '
        'Is its disk connected?',
  FileUseState.saved => 'Saved',
  FileUseState.noAccess => 'You can no longer read this chat.',
  FileUseState.unreadable =>
    'This device cannot read it from its disk now. It tries again by itself.',
  FileUseState.nobodyLeft => 'No device of this chat has this file any more.',
  FileUseState.makingRoom => 'Making room for it',
  FileUseState.noRoom => use.reason ?? 'Not enough room.',
  FileUseState.waitingForDisk =>
    'Waiting for ${use.from == null ? 'the other' : "${use.from}'s"} disk',
  FileUseState.onlyHere => 'Only on this device so far.',
  FileUseState.moved =>
    'This file was changed or moved. Send it again if others still need it.',
  FileUseState.diskAway => 'The disk with this file cannot be reached now.',
};

/// Whether it does not go on without the person, or something is wrong.
bool isFileProblem(FileUse? use) => switch (use?.state) {
  FileUseState.mismatch ||
  FileUseState.storeFault ||
  FileUseState.unreadable ||
  FileUseState.nobodyLeft ||
  FileUseState.noRoom ||
  FileUseState.moved ||
  FileUseState.diskAway ||
  FileUseState.notThere ||
  FileUseState.cannotSave => true,
  _ => false,
};

/// What a person can do with a file. Without [press] it cannot be done now.
typedef FileStep = ({String label, IconData icon, VoidCallback? press});

/// The steps of a file in this state, the most likely one last. [onSave] gets
/// a file that this device has not saved yet. [elsewhere] lets the person
/// choose another folder for just this file if saving fails.
List<FileStep> fileSteps(
  Store store,
  FileUse? use,
  VoidCallback? onSave, {
  bool elsewhere = true,
}) {
  FileStep step(String label, IconData icon, UiEvent event) => (
    label: label,
    icon: icon,
    press: store.state.coreStopped == null ? () => store.dispatch(event) : null,
  );
  FileStep download(VoidCallback? press) => (
    label: 'Download',
    icon: Icons.download_outlined,
    press: store.state.coreStopped == null ? press : null,
  );
  return switch (use?.state) {
    FileUseState.draft => [step('Remove', Icons.close, CancelFile(use!))],
    FileUseState.fetching ||
    FileUseState.waitingForDisk ||
    FileUseState.waiting ||
    FileUseState.nobodyHasIt ||
    FileUseState.nobodyOnline ||
    FileUseState.mismatch ||
    FileUseState.storeFault ||
    FileUseState.nobodyLeft ||
    FileUseState.makingRoom ||
    FileUseState.noRoom ||
    FileUseState.saving => [step('Cancel', Icons.close, CancelFile(use!))],
    FileUseState.notThere || FileUseState.cannotSave => [
      if (use!.state == FileUseState.notThere)
        step('Try again', Icons.refresh, TrySaveAgain(use)),
      if (elsewhere)
        step(
          'Choose another folder',
          Icons.folder_outlined,
          SaveElsewhere(use),
        ),
      step('Cancel', Icons.close, CancelFile(use)),
    ],
    FileUseState.saved => [
      step('Show in folder', Icons.folder_open_outlined, ShowSavedFile(use!)),
      if (store.canReviewExtension(use))
        (
          label: 'Review extension',
          icon: Icons.extension_outlined,
          press: () => store.reviewExtension(use),
        ),
    ],
    FileUseState.noAccess => [download(null)],
    FileUseState.here ||
    FileUseState.onlyHere ||
    FileUseState.moved ||
    FileUseState.diskAway ||
    FileUseState.unreadable ||
    null => [download(onSave)],
  };
}

/// The name of a file on one line. Where it is too long its middle goes, so
/// that its ending can always be read.
class FileName extends StatelessWidget {
  const FileName(this.name, {super.key, this.strut, this.size});

  final String name;
  final StrutStyle? strut;
  final double? size;

  /// The characters before the ending stay too, unless the beginning gets
  /// shorter than [_least]. Anything longer than [_ending] is no ending:
  /// '.settingcontent-ms' is the longest that Windows is known to start.
  static const _before = 3, _least = 6, _ending = 20;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, box) {
      final style = TextStyle(color: Look.of(context).text, fontSize: size);
      final painter = TextPainter(
        textDirection: Directionality.of(context),
        textScaler: MediaQuery.textScalerOf(context),
        strutStyle: strut,
        maxLines: 1,
      );
      bool fits(String text) {
        painter
          ..text = TextSpan(
            text: text,
            style: DefaultTextStyle.of(context).style.merge(style),
          )
          ..layout();
        return painter.width <= box.maxWidth;
      }

      var shown = name;
      if (!fits(name)) {
        final all = name.characters, dot = name.lastIndexOf('.');
        final ending = dot < 0 ? 0 : name.substring(dot).characters.length;
        // Even a short ending can be too wide. In that case keep the
        // last three whole characters, as for a name without an ending.
        for (final (length, minimum) in [
          if (ending > 0 && ending <= _ending) ...[
            (_before + ending, _least),
            (ending, 0),
          ],
          (_before, 0),
        ]) {
          final end = all.takeLast(length);
          if (!fits('…$end')) continue;
          // The longest beginning that leaves room for the ending.
          var least = 0, most = max(0, all.length - end.length - 1);
          while (least < most) {
            final middle = (least + most + 1) ~/ 2;
            fits('${all.take(middle)}…$end')
                ? least = middle
                : most = middle - 1;
          }
          if (least < minimum) continue;
          shown = '${all.take(least)}…$end';
          break;
        }
      }
      painter.dispose();
      final text = Text(
        shown,
        semanticsLabel: name,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        strutStyle: strut,
        style: style,
      );
      return shown == name
          ? text
          : Hint(name, excludeFromSemantics: true, child: text);
    },
  );
}

/// The name of a file, its size and what happens with it.
class FileWords extends StatelessWidget {
  const FileWords({
    super.key,
    required this.named,
    required this.use,
    this.own = false,
  });

  final NamedFile named;
  final FileUse? use;

  /// The person sent it, and may have it elsewhere.
  final bool own;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final missing = switch (use?.state) {
      FileUseState.nobodyLeft || FileUseState.nobodyHasIt => own,
      _ => false,
    };
    final said = [
      ?use == null ? null : fileUseText(use!),
      if (missing) 'If you still have this file, choose it again.',
    ].join(' ');
    final words = Text(
      [byteSize(named.size), if (said.isNotEmpty) said].join(' · '),
      strutStyle: logStrut,
      style: TextStyle(
        fontSize: 13,
        color: isFileProblem(use) ? look.problem : look.soft,
      ),
    );
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        FileName(named.name, strut: logStrut),
        if (use case FileUse(state: FileUseState.notThere, :final reason?))
          Hint(reason, child: words)
        else
          words,
      ],
    );
  }
}

/// How much of it has come, while it comes.
class FileProgress extends StatelessWidget {
  const FileProgress(this.use, {super.key});

  final FileUse use;

  @override
  Widget build(BuildContext context) =>
      use.state != FileUseState.fetching || use.file.size == 0
      ? const SizedBox()
      : Padding(
          padding: const EdgeInsets.only(right: 8, top: 4),
          child: ExcludeSemantics(
            child: LinearProgressIndicator(
              value: (use.done / use.file.size).clamp(0.0, 1.0),
              minHeight: 4,
              color: Look.of(context).aqua,
              backgroundColor: Look.of(context).line,
            ),
          ),
        );
}

/// Playing alone ends watching with others.
String playLabel(UiState s, String name) =>
    ['Play $name', if (s.voice?.film != null) ?s.leaveWords].join('. ');

/// Who watches a film, and the way to them.
class WatchLines extends StatelessWidget {
  const WatchLines({
    super.key,
    required this.store,
    required this.film,
    required this.name,
    required this.size,
    required this.isHere,
    this.button,
  });

  final Store store;
  final PostedFilm film;
  final String name;
  final int size;

  /// Nothing has to be fetched.
  final bool isHere;

  /// Another look for the way in, where there is room for it.
  final Widget Function(String label, String said, VoidCallback press)? button;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state, words = s.watchWords(film);
    final label = s.joinFilmLabel(film), said = '$label, $name';
    void press() => store.watchPosted(film);
    return Wrap(
      spacing: 12,
      runSpacing: button == null ? 0 : 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (words != null)
          Text(words, style: TextStyle(fontSize: 13, color: look.soft)),
        if (s.canJoinFilm(film)) ...[
          button?.call(label, said, press) ??
              TextButton(
                style: TextButton.styleFrom(padding: EdgeInsets.zero),
                onPressed: press,
                child: Text(label, semanticsLabel: said),
              ),
          Text(
            [
              if (!isHere) '${byteSize(size)} to load.',
              s.joinFilmWords,
            ].join(' '),
            style: TextStyle(fontSize: 13, color: look.textDim),
          ),
        ],
      ],
    );
  }
}

/// A file of a message, or one that waits in the message field: a row of
/// the full width with its name, its size, what happens and one button.
class MessageFile extends StatelessWidget {
  const MessageFile({
    super.key,
    required this.store,
    required this.chat,
    required this.named,
    required this.use,
    this.own = false,
    this.onSave,
    this.onPlay,
    this.film,
  });

  final Store store;
  final String chat;
  final NamedFile named;

  /// Null while this device does nothing with it.
  final FileUse? use;

  /// Of a message that this person sent.
  final bool own;
  final VoidCallback? onSave;

  /// With less, what happens to a file breaks into a tower of short lines.
  static const _wordsWidth = 160;

  static bool _plays(FileUse? use, {required bool film}) =>
      film && use?.state != FileUseState.noAccess;

  /// Whether the buttons of a file find room beside its words, if the whole
  /// card is [width] wide.
  static bool fits(
    BuildContext context,
    Store store,
    FileUse? use,
    double width, {
    required bool film,
  }) => _beside(
    context,
    width - _inset.horizontal - 2,
    fileSteps(store, use, null).length + (_plays(use, film: film) ? 1 : 0),
  );

  static bool _beside(BuildContext context, double width, int buttons) =>
      width - 30 - 48 * buttons >= _wordsWidth * iconScale(context);

  static const _inset = EdgeInsets.fromLTRB(12, 6, 4, 6);

  /// Null for a file that is no film.
  final VoidCallback? onPlay;

  /// Null also if nobody can watch it together from here.
  final PostedFilm? film;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final use = this.use;
    final waits = use != null && use.item.isEmpty;
    final cleaned = use?.placeData == PlaceData.removed;
    final exchange = cleaned
        ? 'Send the original'
        : 'Remove place and camera data';
    final thumb = 56 * iconScale(context);
    final part = use == null || use.item.isEmpty ? named.name : '${use.part}';
    return Semantics(
      identifier: ident('message-file', chat, use?.item ?? '', part),
      container: true,
      explicitChildNodes: true,
      child: Container(
        margin: const EdgeInsets.symmetric(vertical: 3),
        padding: _inset,
        decoration: BoxDecoration(
          border: Border.all(color: look.line),
          borderRadius: BorderRadius.circular(Lalia.radius),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            LayoutBuilder(
              builder: (context, box) {
                final buttons = [
                  if (onPlay case final play? when _plays(use, film: true))
                    Hint.button(
                      playLabel(store.state, named.name),
                      const Icon(Icons.play_arrow, size: 20),
                      play,
                    ),
                  for (final step in fileSteps(store, use, onSave))
                    OffButton(
                      off: step.press == null,
                      label: '${step.label} ${named.name}',
                      child: Hint.button(
                        step.label,
                        Icon(step.icon, size: 20),
                        step.press,
                        semanticLabel: '${step.label} ${named.name}',
                      ),
                    ),
                ];
                final words = [
                  if (waits && showsPicture(store, named))
                    // The square is there before the picture.
                    SizedBox.square(
                      dimension: thumb,
                      child: ExcludeSemantics(
                        child: PicturePixels(
                          store: store,
                          file: named,
                          state: use.state,
                          side: (thumb * MediaQuery.devicePixelRatioOf(context))
                              .ceil(),
                        ),
                      ),
                    )
                  else
                    Icon(
                      Icons.insert_drive_file_outlined,
                      size: 20,
                      color: look.soft,
                    ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        FileWords(named: named, use: use, own: own),
                        if (waits && store.state.canExchange(use))
                          TextButton(
                            style: TextButton.styleFrom(
                              padding: EdgeInsets.zero,
                            ),
                            onPressed: store.state.coreStopped == null
                                ? () => store.dispatch(
                                    UseOriginal(use, original: cleaned),
                                  )
                                : null,
                            child: Text(
                              exchange,
                              semanticsLabel: '$exchange, ${named.name}',
                            ),
                          ),
                      ],
                    ),
                  ),
                ];
                // Below the words where they would get a narrow column.
                return _beside(context, box.maxWidth, buttons.length)
                    ? Row(children: [...words, ...buttons])
                    : Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          Row(children: words),
                          Wrap(alignment: WrapAlignment.end, children: buttons),
                        ],
                      );
              },
            ),
            if (use != null) FileProgress(use),
            if (use != null && store.state.offersAppearance(use))
              Wrap(
                spacing: Lalia.gap,
                children: [
                  for (final (label, apply) in [
                    ('Preview', false),
                    ('Use', true),
                  ])
                    TextButton(
                      onPressed: () => openPostedAppearance(
                        store,
                        use,
                        ScaffoldMessenger.of(context),
                        use: apply,
                      ),
                      child: Text(
                        label,
                        semanticsLabel: '$label ${named.name}',
                      ),
                    ),
                ],
              ),
            if (film case final film?)
              WatchLines(
                store: store,
                film: film,
                name: named.name,
                size: named.size,
                isHere: use?.state.isHere ?? false,
              ),
          ],
        ),
      ),
    );
  }
}
