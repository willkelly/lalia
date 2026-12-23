import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/model.dart' show SelectChat;

import 'scale_test.dart' show checkFit, longWord;
import 'support/app.dart';
import 'support/shared_peer.dart';
import 'support/shared_screens.dart';

void main() {
  const chat = '#dev';
  for (final (screen, progress, result) in const [
    (SharedScreen.eventEditor, 'Saving change…', 'Event saved here.'),
    (
      SharedScreen.listingReview,
      'Saving on this device…',
      'Listing saved on this device.',
    ),
    (SharedScreen.shareReview, 'Saving the shared copy…', null),
    (SharedScreen.agenda, null, null),
  ]) {
    testWidgets(
      '${screen.name} fits through ${progress == null ? 'expanded details' : 'the receipt'} at 320px and 3x text',
      (tester) async {
        tester.platformDispatcher.textScaleFactorTestValue = 3;
        addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
        final peer = SharedPeer(size: SharedSize.large, acceptWrites: true);
        final store = await pumpApp(
          tester,
          size: const Size(320, 480),
          core: peer,
        );
        store.dispatch(const SelectChat(chat));
        await screen.visit(
          tester,
          chat,
          peer: peer,
          title: longWord,
          allDay: true,
          check: (step) => checkFit(tester, step),
        );

        Future<void> reveal(Finder finder, String why) async {
          await Scrollable.ensureVisible(tester.element(finder), alignment: .5);
          await tester.pumpAndSettle();
          expect(finder.hitTestable(), findsOneWidget, reason: why);
          checkFit(tester, why);
        }

        if (progress == null) {
          final card = byId('event:$chat:${SharedPeer.remote}:meet-0');
          final details = find.descendant(
            of: card,
            matching: find.byTooltip('Event details'),
          );
          await scrollToEvent(tester, details);
          await reveal(details, 'long invitation');
          await click(tester, details);
          await tester.pumpAndSettle();
          final description = find.byWidgetPredicate(
            (w) => w is SelectableText && w.data == 'x' * 8192,
          );
          expect(description, findsOneWidget);
          final scroll = Scrollable.of(tester.element(description)).position;
          expect(scroll.maxScrollExtent, greaterThan(0));
          scroll.jumpTo(scroll.maxScrollExtent);
          await tester.pumpAndSettle();
          expect(scroll.extentAfter, 0);
          await reveal(
            find.byTooltip('Show less'),
            'collapse expanded description',
          );
          return;
        }
        final confirm = switch (screen) {
          SharedScreen.eventEditor => find.text('Save'),
          SharedScreen.listingReview => byId('catalog-confirm'),
          _ => byId('library-confirm'),
        };
        peer.hold = true;
        final seq = store.state.nextSeq;
        await click(tester, confirm);
        await tester.pumpAndSettle();
        expect(store.state.nextSeq, seq + 1);
        expect(confirm, findsNothing);
        await reveal(find.text(progress), progress);
        // The new view may already show the change, but cannot unlock it.
        peer.announce({});
        await tester.pumpAndSettle();
        if (screen == SharedScreen.shareReview) {
          expect(store.state.offering, {seq});
          expect(
            textIn('dialog', 'Reading ${SharedPeer.longName}…'),
            findsOneWidget,
          );
        } else {
          expect(find.text(progress), findsOneWidget);
        }
        checkFit(tester, 'overtaking push');
        peer.release();
        await tester.pumpAndSettle();
        expect(find.text(progress), findsNothing);
        if (result != null) {
          await reveal(find.text(result), result);
          if (screen == SharedScreen.eventEditor) {
            await scrollToEvent(tester, find.text(longWord));
            checkFit(tester, 'saved event');
          }
          expect(find.text(longWord), findsOneWidget);
        } else {
          expect(store.state.dialog, isNull);
          expect(store.state.core.filePending?.seq, seq);
          checkFit(tester, 'accepted copy');
          peer.announce({'file_pending': null});
          await tester.pumpAndSettle();
          expect(store.state.diskBusy, isFalse);
          expect(typingGoesTo(tester, chat), isTrue);
          checkFit(tester, 'back in chat');
        }
      },
    );
  }
}
