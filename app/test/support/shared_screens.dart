import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'app.dart';
import 'shared_peer.dart';

/// Event cards are built as they scroll into view.
Future<void> scrollToEvent(
  WidgetTester tester,
  Finder target, {
  bool back = false,
}) async {
  if (target.evaluate().isNotEmpty) return;
  await tester.scrollUntilVisible(
    target,
    back ? -250 : 250,
    scrollable: find.descendant(
      of: byId('dialog'),
      matching: find.byType(Scrollable),
    ),
  );
  await tester.pumpAndSettle();
}

/// Paths through the real controls. Each stop has a witness (including
/// the last button, which can be several viewports below the first).
enum SharedScreen {
  agenda,
  eventEditor,
  reply,
  catalog,
  listingEditor,
  listingReview,
  folder,
  entries,
  shareReview;

  bool available(SharedSize size) =>
      size != SharedSize.empty || this != reply && this != shareReview;

  Future<void> visit(
    WidgetTester tester,
    String chat, {
    required SharedPeer peer,
    required void Function(String) check,
    String title = 'Meetup planning',
    bool allDay = false,
  }) async {
    final empty = peer.size == SharedSize.empty;
    final large = peer.size == SharedSize.large;
    Future<void> reach(Finder target, {bool enabled = true}) async {
      await tester.pumpAndSettle();
      expect(target, findsOneWidget, reason: name);
      await Scrollable.ensureVisible(tester.element(target), alignment: 0.5);
      await tester.pumpAndSettle();
      if (enabled) {
        expect(target.hitTestable(), findsOneWidget, reason: '$name: $target');
      }
      check('$name: $target');
    }

    Future<void> press(Finder target) async {
      await reach(target);
      await click(tester, target);
      await tester.pumpAndSettle();
    }

    Future<void> type(Finder field, String text) async {
      await reach(field);
      // enterText(field, ...) would give the field focus even if opening
      // the editor left the keyboard in the chat.
      final input = find.descendant(
        of: field,
        matching: find.byType(EditableText),
      );
      final editor = tester.widget<EditableText>(input);
      expect(editor.focusNode.hasPrimaryFocus, isTrue, reason: '$name: $field');
      tester.testTextInput.enterText(text);
      await tester.pumpAndSettle();
      expect(editor.controller.text, text);
    }

    switch (this) {
      case agenda || eventEditor || reply:
        await press(await headerAction(tester, chat, 'calendar'));
        if (empty) {
          expect(find.text('No events in this chat yet.'), findsOneWidget);
        }
        if (large) {
          final preview = find.text(SharedPeer.longTitle);
          await scrollToEvent(tester, preview);
          await reach(preview, enabled: false);
        }
        final editEvent = find.text(empty ? 'New event' : 'Edit');
        final dinner = byId('event:$chat:${SharedPeer.remote}:dinner');
        await scrollToEvent(
          tester,
          !empty && (this == reply || this == agenda) ? dinner : editEvent,
          back: large,
        );
        Finder invitation(String text) =>
            find.descendant(of: dinner, matching: find.text(text));
        if (this == reply) {
          // An earlier visit in the same story may have saved Going.
          Finder selected(String label) => find.descendant(
            of: dinner,
            matching: find.widgetWithText(FilledButton, label),
          );
          final answer = selected('Going').evaluate().isEmpty
              ? 'Going'
              : 'Maybe';
          await press(invitation(answer));
          if (peer.acceptWrites) {
            await reach(
              find.text('Your reply was saved here.'),
              enabled: false,
            );
            expect(selected(answer), findsOneWidget);
            return;
          }
          await reach(find.textContaining('Check disk space'), enabled: false);
          return reach(invitation(answer));
        }
        if (this == agenda) {
          return reach(empty ? find.text('New event') : invitation('Decline'));
        }
        await press(editEvent);
        await type(
          find.byWidgetPredicate(
            (w) => w is TextField && w.decoration?.labelText == 'Title',
          ),
          title,
        );
        if (allDay) await press(find.text('All day'));
        final save = find.text('Save');
        if (!peer.acceptWrites) {
          await press(save);
          await reach(find.textContaining('Check disk space'), enabled: false);
          expect(textIn('dialog', title), findsOneWidget);
        }
        await reach(save);
      case catalog || listingEditor || listingReview:
        await press(await headerAction(tester, chat, 'files'));
        await press(byId('catalog:$chat'));
        expect(
          find.text(empty ? 'No titles listed.' : 'Mountain walks'),
          findsOneWidget,
        );
        if (large) await reach(find.text(SharedPeer.longTitle), enabled: false);
        final resume = byId('catalog-resume');
        final edit = resume.evaluate().isNotEmpty
            ? resume
            : empty
            ? byId('catalog-new')
            : byId('catalog-edit:$chat:${SharedPeer.local}:title');
        if (this == catalog) return reach(edit);
        await press(edit);
        await type(byId('catalog-title'), title);
        if (this == listingEditor) return reach(byId('catalog-review'));
        await press(byId('catalog-review'));
        expect(find.text('Title: $title'), findsOneWidget);
        await reach(byId('catalog-confirm'));
      case folder || entries || shareReview:
        await press(byId('attach:$chat'));
        await press(byId('library-open'));
        await type(byId('library-path'), SharedPeer.folder);
        if (this == folder) return reach(byId('library-save'));
        await press(byId('library-save'));
        if (empty) {
          expect(find.textContaining('No entries here'), findsOneWidget);
          expect(byId('library-entry-0'), findsNothing);
          expect(byId('library-next'), findsNothing);
          return reach(byId('library-refresh'));
        }
        // Scroll the disabled row into the semantics tree too, so the
        // browser click checks cover both enabled and disabled entries.
        await reach(find.textContaining('Too large'), enabled: false);
        if (large) {
          await press(byId('library-next'));
          await reach(find.text(SharedPeer.longName), enabled: false);
        }
        if (this == entries) return reach(byId('library-entry-0'));
        await press(byId('library-entry-0'));
        expect(
          find.textContaining(
            large ? SharedPeer.longName : SharedPeer.filename,
          ),
          findsOneWidget,
        );
        expect(find.textContaining('Recipient: '), findsOneWidget);
        expect(find.textContaining(SharedPeer.remote), findsNothing);
        expect(find.text('c3' * 32), findsOneWidget);
        await reach(byId('library-confirm'));
    }
  }
}
