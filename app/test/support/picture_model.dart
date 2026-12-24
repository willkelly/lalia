/// What must be seen of a picture in the chat: the tables "In the chat" of
/// doc/design/files.md 7. It knows nothing of the app.
library;

import 'dart:math';

enum Has {
  nothing,
  fetching,
  waiting,
  nobodyHasIt,
  nobodyOnline,
  mismatch,
  storeFault,
  here,
  saving,
  cannotSave,
  saved,
  noAccess,
  unreadable,
  nobodyLeft,
  makingRoom,
  noRoom,
}

/// What the pixels of a content are.
enum Pixels { good, none, unreadable }

const has = {Has.here, Has.saving, Has.cannotSave, Has.saved};

class Pic {
  Pic(this.id, {required this.size, required this.shape, required this.really});
  final int id, size;

  /// Null for an ordinary file.
  final (int, int)? shape;
  final Pixels really;
  var state = Has.nothing;

  /// Asked for in this run; [open]: and not answered.
  var asked = false, open = false;

  /// It turned out to be no picture.
  var unmasked = false;
  bool get row => shape == null || unmasked;
}

const limit = 20 * 1000 * 1000;

/// The words of a state, or null if there is nothing to say.
String? words(Has state) => switch (state) {
  Has.fetching => 'half of it from kai',
  Has.waiting => 'Waiting for its turn',
  Has.nobodyHasIt => 'Nobody online has it. It continues by itself.',
  Has.nobodyOnline => 'Nobody else is online. It continues by itself.',
  Has.mismatch => 'The content does not match what the sender signed.',
  Has.storeFault => 'This device cannot keep files.',
  Has.cannotSave || Has.noRoom => 'The disk is full.',
  Has.nobodyLeft => 'No device of this chat has this file any more.',
  Has.makingRoom => 'Making room for it',
  Has.saving => 'Saving',
  Has.saved => 'Saved',
  Has.noAccess => 'You can no longer read this chat.',
  Has.unreadable =>
    'This device cannot read it from its disk now. It tries again by itself.',
  Has.nothing || Has.here => null,
};

/// The one button of a picture in the chat.
String? button(Pic p) => switch (p.state) {
  Has.nothing => !p.open && (p.asked || p.size > limit) ? 'Show' : null,
  Has.here || Has.saving || Has.saved => null,
  Has.noAccess || Has.unreadable => null,
  _ => 'Cancel',
};

/// The one button of a file row.
String rowButton(Has state) => switch (state) {
  Has.nothing || Has.here || Has.noAccess || Has.unreadable => 'Download',
  Has.saved => 'Show in folder',
  _ => 'Cancel',
};

/// The size of a picture in a chat that leaves [width] for it.
(double, double) inline((int, int) shape, double width) {
  final (w, h) = shape;
  final scale = min(1.0, min(min(400.0, width) / w, 300.0 / h));
  return (w * scale, h * scale);
}
