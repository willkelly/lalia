import 'dart:math';
import 'dart:ui' as ui;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/scheduler.dart';

import '../core/core.dart' show Picture, PictureStore;
import '../core/protocol.dart' show FileUse, FileUseState, NamedFile, Row;
import 'ident.dart';
import 'message_file.dart';
import 'model.dart';
import 'pane.dart' show buttonSize, iconScale, lineHeight, lineScale, logStrut;
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

BoxDecoration _frame(BuildContext context) => BoxDecoration(
  border: Border.fromBorderSide(BorderSide(color: Look.of(context).line)),
  borderRadius: BorderRadius.all(Radius.circular(Lalia.radius)),
);

/// The largest picture in the chat, in logical pixels.
const _inline = Size(400, 300);

/// Whether [file] is shown as a picture. A core that decodes none, and bytes
/// that turned out to be none, leave the file row.
bool showsPicture(Store store, NamedFile file) =>
    file.width != null &&
    file.height != null &&
    store.core is PictureStore &&
    !store.state.notPictures.contains(file.hash);

/// The core can read the bytes of a file in this state.
bool _here(FileUseState? state) => switch (state) {
  FileUseState.draft ||
  FileUseState.here ||
  FileUseState.onlyHere ||
  FileUseState.saving ||
  FileUseState.cannotSave ||
  FileUseState.notThere ||
  FileUseState.saved => true,
  _ => false,
};

/// The pixels of a picture, as large as the room allows. The core decodes;
/// this only draws, so nothing here ever reads bytes from others.
class PicturePixels extends StatefulWidget {
  const PicturePixels({
    super.key,
    required this.store,
    required this.file,
    required this.state,
    required this.side,
  });

  final Store store;
  final NamedFile file;

  /// Its change is the time to ask again after the bytes could not be read.
  final FileUseState? state;

  /// The longest side, in pixels of the screen.
  final int side;

  @override
  State<PicturePixels> createState() => _PicturePixelsState();
}

class _PicturePixelsState extends State<PicturePixels> {
  ui.Image? _image;

  /// The latest question. The answer to an earlier one is thrown away.
  Object? _asked;

  @override
  void initState() {
    super.initState();
    _ask();
  }

  @override
  void didUpdateWidget(PicturePixels old) {
    super.didUpdateWidget(old);
    if (old.file.hash != widget.file.hash) {
      _image?.dispose();
      _image = null;
      _ask();
    } else if (old.side != widget.side ||
        old.state != widget.state && _image == null) {
      _ask();
    }
  }

  Future<void> _ask() async {
    final asked = _asked = Object();
    final Store(:core, :dispatch) = widget.store;
    final file = widget.file;
    if (core is! PictureStore || !_here(widget.state)) return;
    final Picture? picture;
    try {
      picture = await core.picture(file, side: widget.side);
    } on Exception {
      return; // Unreadable now. The next state asks again.
    }
    if (!mounted || _asked != asked) return;
    if (picture == null) {
      dispatch(NotAPicture(file.hash));
      return;
    }
    final buffer = await ui.ImmutableBuffer.fromUint8List(picture.rgba);
    final pixels = ui.ImageDescriptor.raw(
      buffer,
      width: picture.width,
      height: picture.height,
      pixelFormat: ui.PixelFormat.rgba8888,
    );
    final codec = await pixels.instantiateCodec();
    final image = (await codec.getNextFrame()).image;
    codec.dispose();
    pixels.dispose();
    buffer.dispose();
    if (!mounted || _asked != asked) {
      image.dispose();
      return;
    }
    setState(() {
      _image?.dispose();
      _image = image;
    });
  }

  @override
  void dispose() {
    _image?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => RawImage(
    image: _image,
    fit: BoxFit.contain,
    filterQuality: FilterQuality.medium,
  );
}

/// A picture of a message. Its box has its final size from the first frame,
/// from the shape that the message claims, whatever happens in it.
class MessagePicture extends StatelessWidget {
  const MessagePicture({
    super.key,
    required this.store,
    required this.row,
    required this.part,
    required this.named,
  });

  final Store store;
  final Row row;
  final int part;
  final NamedFile named;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final use = s.fileUse(row, part);
    final show = ShowFile(row, part);
    final unasked =
        row.eventId != null &&
        (use == null || use.state.isLeft) &&
        !s.askedToShow(row, part);
    if (unasked && named.size <= unaskedBytes) {
      SchedulerBinding.instance.addPostFrameCallback(
        (_) => store.dispatch(ShowFile(row, part, unasked: true)),
      );
    }
    final here = _here(use?.state);
    return LayoutBuilder(
      builder: (context, box) {
        final (width, height) = (named.width!, named.height!);
        final scale = [
          1.0,
          min(_inline.width, box.maxWidth) / width,
          _inline.height / height,
        ].reduce(min);
        final picture = Size(width * scale, height * scale);
        // The words and the button must fit too, before and after.
        final room = Size(
          min(box.maxWidth, 240 * iconScale(context)),
          buttonSize(context, 40) + 3 * lineHeight * lineScale(context),
        );
        final size = Size(
          max(picture.width, room.width),
          max(picture.height, room.height),
        );
        return Align(
          alignment: Alignment.centerLeft,
          heightFactor: 1,
          child: Semantics(
            identifier: ident('message-picture', row.chat, row.id, '$part'),
            container: true,
            explicitChildNodes: true,
            child: Container(
              width: size.width,
              height: size.height,
              margin: const EdgeInsets.symmetric(vertical: 3),
              child: Stack(
                fit: StackFit.expand,
                children: [
                  // A smaller picture stands in the middle of its box, which
                  // is seen: an empty place would look like a fault.
                  if (here && picture != size)
                    DecoratedBox(decoration: _frame(context)),
                  if (here) Center(child: _picture(context, picture)),
                  if (!here ||
                      use?.state == FileUseState.cannotSave ||
                      use?.state == FileUseState.notThere)
                    _words(context, use, show, over: here),
                ],
              ),
            ),
          ),
        );
      },
    );
  }

  Widget _picture(BuildContext context, Size size) => SizedBox.fromSize(
    size: size,
    child: ClipRRect(
      borderRadius: BorderRadius.circular(Lalia.radius),
      child: Stack(
        fit: StackFit.expand,
        children: [
          ColoredBox(color: Look.of(context).panelRaised),
          PicturePixels(
            store: store,
            file: named,
            state: store.state.fileUse(row, part)?.state,
            // The same for every width of the window.
            side: (_inline.width * MediaQuery.devicePixelRatioOf(context))
                .ceil(),
          ),
          Semantics(
            image: true,
            button: true,
            label: 'Show ${named.name} large',
            child: Material(
              type: MaterialType.transparency,
              child: inkTarget(
                overPicture: true,
                onTap: () => store.dispatch(OpenPicture(row, part)),
              ),
            ),
          ),
        ],
      ),
    ),
  );

  Widget _words(
    BuildContext context,
    FileUse? use,
    ShowFile show, {
    required bool over,
  }) {
    final s = store.state;
    final off = s.coreStopped != null;
    final (label, press) = switch (use) {
      // The large view has room for all that one can do then.
      _ when over => ('Open', () => store.dispatch(OpenPicture(row, part))),
      _ when use != null && !use.state.isLeft => (
        'Cancel',
        () => store.dispatch(CancelFile(use)),
      ),
      _ when s.canShow(row, part) => ('Show', () => store.dispatch(show)),
      _ => (null, null),
    };
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 6, 4, 2),
      decoration: over
          ? _frame(context).copyWith(color: Look.of(context).scrim)
          : _frame(context),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Expanded(
            // Smaller where the words need more room: the box stays.
            child: LayoutBuilder(
              builder: (context, box) => FittedBox(
                fit: BoxFit.scaleDown,
                alignment: Alignment.centerLeft,
                child: ConstrainedBox(
                  constraints: BoxConstraints(maxWidth: box.maxWidth),
                  child: FileWords(named: named, use: use, own: row.outgoing),
                ),
              ),
            ),
          ),
          if (use != null) FileProgress(use),
          if (label != null)
            Align(
              alignment: Alignment.centerRight,
              child: OffButton(
                off: off,
                label: '$label ${named.name}',
                child: SizedBox(
                  height: buttonSize(context, 36),
                  child: TextButton(
                    onPressed: off ? null : press,
                    child: Text(label, semanticsLabel: '$label ${named.name}'),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// The large view: the picture and, under it, the row of its file.
class PictureView extends StatelessWidget {
  const PictureView({super.key, required this.store, required this.dialog});

  final Store store;
  final PictureDialog dialog;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final PictureDialog(:part) = dialog;
    final row = s.pictureRow(dialog);
    if (row == null) return const SizedBox(); // Closing.
    final named = row.files[part];
    final use = s.fileUse(row, part);
    final screen =
        MediaQuery.sizeOf(context).longestSide *
        MediaQuery.devicePixelRatioOf(context);
    return LayoutBuilder(
      builder: (context, box) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Expanded(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              excludeFromSemantics: true,
              onTap: () => store.dispatch(const Escape()),
              child: Center(
                child: showsPicture(store, named)
                    ? ConstrainedBox(
                        constraints: BoxConstraints(
                          maxWidth: named.width!.toDouble(),
                          maxHeight: named.height!.toDouble(),
                        ),
                        child: AspectRatio(
                          aspectRatio: named.width! / named.height!,
                          child: GestureDetector(
                            behavior: HitTestBehavior.opaque,
                            excludeFromSemantics: true,
                            onTap: () {},
                            child: Semantics(
                              image: true,
                              label: named.name,
                              child: PicturePixels(
                                store: store,
                                file: named,
                                state: use?.state,
                                // In steps, or a window that is being resized
                                // would ask for every size.
                                side: (screen / 512).ceil() * 512,
                              ),
                            ),
                          ),
                        ),
                      )
                    : const Text(
                        'This picture cannot be shown.',
                        strutStyle: logStrut,
                      ),
              ),
            ),
          ),
          ConstrainedBox(
            constraints: BoxConstraints(maxHeight: box.maxHeight / 2),
            child: SingleChildScrollView(
              child: MessageFile(
                store: store,
                chat: row.chat,
                named: named,
                use: use,
                own: row.outgoing,
                onSave: () => store.dispatch(SaveFile(row, part)),
              ),
            ),
          ),
        ],
      ),
    );
  }
}
