import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, booleans, integers, sampled;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/player.dart';

final _chat = generalChannel.id;

/// A node that answers by action ID as T2 says: the same content again is
/// the same answer, other content is refused with the message it became.
class _Node {
  final core = Staged();
  final posts = <String, String>{};
  final _actions = <String, (String, String)>{};
  int rev = 0;

  void show({int? seq, String? error, String? alreadySent}) => core.out.add(
    Snapshot(
      rev: ++rev,
      seq: seq,
      error: error,
      online: false,
      chats: const [generalChannel],
      rows: [
        for (final (i, MapEntry(:key, :value)) in posts.entries.indexed)
          Row(
            chat: _chat,
            id: 'row-$i',
            eventId: key,
            author: localMember,
            text: value,
            status: 'sent',
          ),
      ],
      defaultChat: _chat,
      localEndpoint: '1' * 64,
      networkId: '2' * 64,
      extensions: {
        'changes_posts': true,
        'answers_actions': true,
        'already_sent': ?alreadySent,
      },
    ),
  );

  /// Handle what was sent. [saves] says whether the disk takes it, and
  /// [answers] whether the app hears about it.
  void handle({required bool saves, required bool answers}) {
    final (command, seq) = core.sent.removeLast();
    final edit = command.op == 'edit_post';
    expect(edit || command.op == 'submit', isTrue, reason: command.op);
    final id = command.args[edit ? 'opid' : 'id']! as String;
    final text = command.args['text']! as String;
    if (_actions[id] case (final item, final before)) {
      if (!answers) return show(seq: seq, error: 'No answer.');
      return before == text
          ? show(seq: seq)
          : show(seq: seq, error: 'Other content.', alreadySent: item);
    }
    if (saves) {
      final item = edit
          ? command.args['msg']! as String
          : '${posts.length + 1}'.padLeft(96, '0');
      posts[item] = text;
      _actions[id] = (item, text);
    }
    show(seq: seq, error: saves && answers ? null : 'No answer.');
  }
}

void main() {
  property('a text that is changed after a lost answer is never posted beside '
      'the old one unless the person says so', (TestCase tc) {
    final node = _Node();
    final store = Store(node.core, clientId: 'a');
    addTearDown(store.dispose);
    node.show();
    store.dispatch(const ViewportChanged(fit: 1, lines: 40));
    store.dispatch(SelectChat(_chat));
    node.core.sent.clear();

    var texts = 0;
    var expected = 0;
    for (var turn = tc.draw(integers(min: 1, max: 3)); turn > 0; turn--) {
      // One message, with as many lost answers and changes as drawn.
      var wanted = 'text ${++texts}';
      void type() =>
          store.dispatch(DraftChanged(_chat, wanted, wanted.length, 0));
      type();
      expected++;
      for (var tries = 0; ; tries++) {
        final conv = store.state.conv(_chat);
        if (store.state.dialog is PostDialog) {
          store.dispatch(const SavePost());
        } else if (conv.sentAs case final sent?) {
          // Enter does nothing here: the person has to choose.
          store.dispatch(Submit(_chat, nowMs: tries));
          expect(node.core.sent, isEmpty);
          expect(node.posts[sent], isNot(wanted));
          if (tc.draw(booleans())) {
            store.dispatch(ChangeSent(_chat));
            expect(conv.draft, isNotEmpty);
            continue;
          }
          expected++;
          store.dispatch(SendAsNew(_chat, nowMs: tries));
        } else {
          store.dispatch(Submit(_chat, nowMs: tries));
        }
        if (node.core.sent.isEmpty) {
          // Only an edit that first shows another text sends nothing.
          expect((store.state.dialog as PostDialog?)?.error, isNotNull);
          continue;
        }
        final (saves, answers) = tries > 4
            ? (true, true)
            : tc.draw(sampled([(true, true), (true, false), (false, false)]));
        node.handle(saves: saves, answers: answers);
        // An edit can go on by itself after "already saved".
        while (node.core.sent.isNotEmpty) {
          node.handle(saves: true, answers: true);
        }
        final open = store.state.dialog as PostDialog?;
        final now = store.state.conv(_chat);
        if (open == null && now.draft.isEmpty && now.copies.isEmpty) break;
        expect(open?.text ?? now.draft, wanted, reason: 'the text is kept');
        if (tc.draw(booleans())) {
          wanted = 'text ${++texts}';
          open == null ? type() : store.dispatch(PostTextChanged(wanted));
        }
      }
      expect(node.posts.values.where((t) => t == wanted), hasLength(1));
      expect(node.posts, hasLength(expected));
    }
  });

  testWidgets('the message field asks what the changed text is', (
    tester,
  ) async {
    await tester.runAsync(loadFontsForPictures);
    final node = _Node();
    final store = Store(node.core, clientId: 'a');
    node.show();
    await tester.pumpWidget(LaliaApp(store: store));
    store.dispatch(SelectChat(_chat));
    store.dispatch(DraftChanged(_chat, 'See you at 7', 0, 0));
    await tester.pump();
    node.core.sent.clear();
    store.dispatch(Submit(_chat, nowMs: 1));
    node.handle(saves: true, answers: false);
    store.dispatch(DraftChanged(_chat, 'See you at 8', 0, 0));
    store.dispatch(Submit(_chat, nowMs: 2));
    node.handle(saves: true, answers: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('“See you at 7”'), findsOneWidget);
    expect(find.text('Change that message'), findsOneWidget);
    expect(store.state.canSubmit(_chat), isFalse);
    await tester.runAsync(() => picture(tester, 'already-sent'));
    await tester.tap(find.text('Send as a new message'));
    node.handle(saves: true, answers: true);
    await tester.pumpAndSettle();
    expect(node.posts.values, ['See you at 7', 'See you at 8']);
    expect(find.text('Send as a new message'), findsNothing);
  });
}
