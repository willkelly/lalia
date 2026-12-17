// The person can always type (in a browser): whatever is typed, pasted,
// deleted or sent, however the active item changes between two frames,
// ends in the conversation that was active when the key was pressed.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';

// Include runs, emoji sharing a high surrogate, and marks both on their
// own and attached to a letter.
const letters = ['a', 'b', '😀', '😁', '👍🏽👍🏽', '\u0301', 'e\u0301', '\n'];

TextSelection select(TestCase tc, String text) {
  // Choose either end independently, in UTF-16 offsets at character
  // boundaries. Never give the platform half a surrogate pair.
  final offsets = [0];
  for (final letter in text.characters) {
    offsets.add(offsets.last + letter.length);
  }
  final base = tc.draw(sampled(offsets));
  return TextSelection(
    baseOffset: base,
    extentOffset: tc.draw(booleans()) ? base : tc.draw(sampled(offsets)),
  );
}

// Type or paste over the selection. With nothing to put, delete the
// selection or one character to the left (BackSpace) or right (Delete).
TextEditingValue edit(
  TextEditingValue value,
  String put, {
  bool forward = false,
}) {
  final text = value.text;
  var TextRange(:start, :end) = value.selection;
  if (put.isEmpty && start == end) {
    if (forward && end < text.length) {
      end += text.substring(end).characters.first.length;
    } else if (!forward && start > 0) {
      start -= text.substring(0, start).characters.last.length;
    } else {
      return value;
    }
  }
  return TextEditingValue(
    text: text.replaceRange(start, end, put),
    selection: TextSelection.collapsed(offset: start + put.length),
  );
}

void main() {
  for (final passOn in [true, false]) {
    testWidgets('a selection collapse and then Delete before focus moves '
        '(passOn: $passOn)', (tester) async {
      final store = await pumpApp(tester, passOn: passOn);
      store.dispatch(const SelectChat('#dev', beside: true));
      store.dispatch(const DraftChanged('#general', 'a😀b', 3, 1));
      store.dispatch(const DraftChanged('#dev', 'x👍🏽z', 1, 1));
      await tester.pump();
      await tester.pump();
      expect(typingIn(tester), ['#general']);
      await tester.tap(pane('#dev'));
      expect(store.state.activeChat, '#dev');

      // The same report as replacing the selected emoji with itself.
      // Don't insert a phantom emoji in the new item, but do take the
      // next edit relative to the reported caret, not the old selection.
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'a😀b',
          selection: TextSelection.collapsed(offset: 3),
        ),
      );
      final before = store.state.conv('#general');
      expect((before.selBase, before.selExtent), passOn ? (3, 1) : (3, 3));
      expect(store.state.conv('#dev').draft, 'x👍🏽z');
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: 'a😀',
          selection: TextSelection.collapsed(offset: 3),
        ),
      );
      await tester.pump();
      await tester.pump();
      final old = store.state.conv('#general');
      final active = store.state.conv('#dev');
      expect((
        old.draft,
        old.selBase,
        old.selExtent,
      ), passOn ? ('a😀b', 3, 1) : ('a😀', 3, 3));
      expect(
        (active.draft, active.selBase, active.selExtent),
        (passOn ? 'xz' : 'x👍🏽z', 1, 1),
      );
    });
  }

  // An input method can replace a character beside the caret. The
  // common prefix or suffix can stop halfway through a surrogate pair.
  for (final (shared, old, replacement, caret) in const [
    ('high', '😀', '😁', 2),
    ('low', '🛠', '🫠', 0),
  ]) {
    testWidgets('a replacement sharing a $shared surrogate goes whole '
        'to the new item only when committed', (tester) async {
      final store = await pumpApp(tester, passOn: true);
      store.dispatch(const SelectChat('#dev', beside: true));
      store.dispatch(DraftChanged('#general', old, caret, caret));
      final at = caret + 1;
      store.dispatch(DraftChanged('#dev', 'a😀b', at, at));
      await tester.pump();
      await tester.pump();
      await tester.tap(pane('#dev'));
      expect(store.state.activeChat, '#dev');
      final commit = TextEditingValue(
        text: replacement,
        selection: TextSelection.collapsed(offset: caret),
      );
      final composing = commit.copyWith(
        composing: TextRange(start: 0, end: replacement.length),
      );
      tester.testTextInput.updateEditingValue(composing);
      expect(store.state.conv('#dev').draft, 'a😀b');
      expect(
        tester.widget<TextField>(composer('#general')).controller!.value,
        composing,
      );
      tester.testTextInput.updateEditingValue(commit);
      await tester.pump();
      await tester.pump();
      final active = store.state.conv('#dev');
      expect(
        (active.draft, active.selBase, active.selExtent),
        ('a${replacement}b', 3, 3),
      );
      expect(store.state.conv('#general').draft, old);
    });
  }

  testWidgets('what is typed, pasted, deleted and sent goes to the item '
      'that was active at that key, whatever happens between frames', (
    tester,
  ) async {
    const chats = ['#general', '#dev', '@mira'];
    var run = 0;
    await checkProperty((tc) async {
      final store = await pumpApp(
        tester,
        // Wide and narrow: in the narrow one the item left goes out of
        // sight.
        size: tc.draw(sampled(const [Size(1600, 1100), Size(700, 700)])),
        key: 'gap ${run++}',
        disposeAtEnd: false,
        passOn: true,
      );
      try {
        store.dispatch(const SelectChat('#dev', beside: true));
        store.dispatch(const SelectChat('@mira', beside: true));
        await tester.pump();
        await tester.pump();
        // As if the keyboard always followed at once.
        final drafts = <String, TextEditingValue>{};
        for (final c in chats) {
          final text = tc.draw(lists(sampled(letters), maxSize: 8)).join();
          final at = select(tc, text);
          drafts[c] = TextEditingValue(text: text, selection: at);
          store.dispatch(DraftChanged(c, text, at.baseOffset, at.extentOffset));
        }
        await tester.pump();
        final sent = {for (final c in chats) c: <String>[]};
        var active = store.state.activeChat!;
        final did = <String>[];
        // The platform keeps editing the old input until a frame, even
        // when the person goes back to that item before the frame.
        var field = drafts[active]!;
        var passing = false;
        void frame() {
          expect(typingIn(tester), [active], reason: '$did');
          expect(
            tester.widget<TextField>(composer(active)).controller!.value,
            drafts[active],
            reason: 'input of $active after $did',
          );
          for (final c in chats.where((c) => c != active)) {
            expect(composer(c), findsNothing, reason: 'inactive $c after $did');
          }
          passing = false;
          field = drafts[active]!;
        }

        // Change the address without pumping: the platform is still
        // attached to the field of the last frame.
        void go(String chat) {
          did.add('go $chat');
          if (active != chat) passing = true;
          active = chat;
          store.dispatch(SelectChat(active));
          expect(store.state.activeChat, active, reason: '$did');
        }

        void move(TextSelection at) {
          field = field.copyWith(selection: at);
          tester.testTextInput.updateEditingValue(field);
          if (!passing) drafts[active] = field;
        }

        void key(String put, {bool forward = false}) {
          final next = edit(field, put, forward: forward);
          // Nothing to delete at this edge of the platform's input.
          if (next == field) return;
          // Replacing a selection with itself gives the same report
          // as collapsing it. A selection move alone isn't passed on.
          if (next.text == field.text) {
            move(next.selection);
            return;
          }
          // With a selection the platform reports the same deletion
          // for either key. Where passed on to a caret it means BackSpace.
          final delete = forward && field.selection.isCollapsed;
          field = next;
          tester.testTextInput.updateEditingValue(field);
          drafts[active] = edit(drafts[active]!, put, forward: delete);
        }

        frame();
        // Often enter a gap immediately, even in short sequences.
        go(tc.draw(sampled(chats)));
        final steps = tc.draw(integers(min: 1, max: 14));
        for (var i = 0; i < steps; i++) {
          final step = tc.draw(integers(min: 0, max: 7));
          did.add('$step');
          switch (step) {
            case 0:
              key(tc.draw(sampled(letters)));
            case 1:
              key(
                tc.draw(lists(sampled(letters), minSize: 1, maxSize: 6)).join(),
              );
            case 2:
              key('');
            case 6:
              key('', forward: true);
            case 7:
              move(select(tc, field.text));
            case 3:
              await tester.sendKeyEvent(LogicalKeyboardKey.enter);
              final text = drafts[active]!.text;
              if (text.trim().isNotEmpty) {
                sent[active]!.add(text);
                drafts[active] = const TextEditingValue(
                  selection: TextSelection.collapsed(offset: 0),
                );
                if (!passing) field = drafts[active]!;
              }
            case 4:
              go(tc.draw(sampled(chats)));
            case 5:
              await tester.pump();
              await tester.pump();
              frame();
          }
          for (final c in chats) {
            final got = store.state.conv(c);
            final want = drafts[c]!;
            final at = want.selection;
            expect(
              (got.draft, got.selBase, got.selExtent),
              (want.text, at.baseOffset, at.extentOffset),
              reason: 'draft of $c after $did',
            );
            if (step == 5 || i == steps - 1) {
              expect(
                [
                  for (final r in store.state.rowsOf(c))
                    if (r.outgoing) r.text,
                ],
                sent[c],
                reason: 'sent in $c after $did',
              );
            }
          }
        }
        await tester.pump();
        await tester.pump();
        frame();
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    });
  });
}
