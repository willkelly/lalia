import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/player.dart';

void main() {
  test('one edit is one action until the node has answered it', () {
    final core = Staged();
    final store = Store(core, clientId: 'a');
    addTearDown(store.dispose);
    final chat = generalChannel.id, msg = 'e' * 96;
    var rev = 0;
    var now = 'first';
    String? gap;
    void show({int? seq, String? error}) => core.out.add(
      Snapshot(
        rev: ++rev,
        seq: seq,
        error: error,
        online: false,
        chats: const [generalChannel],
        rows: [
          Row(
            chat: chat,
            id: 'm',
            eventId: msg,
            author: localMember,
            text: now,
            status: 'sent',
            gap: gap,
          ),
        ],
        defaultChat: chat,
        localEndpoint: '1' * 64,
        networkId: '2' * 64,
        extensions: const {'changes_posts': true},
      ),
    );
    show();
    store.dispatch(const ViewportChanged(fit: 1, lines: 40));
    store.dispatch(SelectChat(chat));
    expect(store.state.visible(chat), isTrue);
    (String, Object?, Object?, int) save() {
      final before = core.sent.length;
      store.dispatch(const SavePost());
      // While it waits for its answer, pressing again does nothing.
      store.dispatch(const SavePost());
      final (command, seq) = core.sent.skip(before).single;
      return (command.op, command.args['text'], command.args['opid'], seq);
    }

    store.dispatch(OpenPost(chat, msg, delete: false));
    store.dispatch(const PostTextChanged('second'));
    expect(store.state.dialog, isA<PostDialog>());
    final first = save();
    expect((first.$1, first.$2), ('edit_post', 'second'));
    show(seq: first.$4, error: 'Not saved yet.');
    expect(store.state.dialog, isA<PostDialog>());
    final again = save();
    expect((again.$2, again.$3), ('second', first.$3));
    show(seq: again.$4, error: 'Not saved yet.');
    store.dispatch(const PostTextChanged('third'));
    final other = save();
    expect(other.$2, 'third');
    expect(other.$3, first.$3);
    show(seq: other.$4);
    expect(store.state.dialog, isNull);

    store.dispatch(OpenPost(chat, msg, delete: true));
    final gone = save();
    expect(gone.$1, 'withdraw_post');
    show(seq: gone.$4, error: 'Not saved yet.');
    final last = save();
    expect(last.$3, gone.$3);
    show(seq: last.$4);

    // Escape is also the close button and a click beside the dialog.
    PostDialog open() => store.state.dialog! as PostDialog;
    store.dispatch(OpenPost(chat, msg, delete: false));
    store.dispatch(const PostTextChanged('mine'));
    store.dispatch(const Escape());
    expect(open().text, 'mine');
    expect(open().error, isNotNull);

    // Another device edits it: the first Save only says so.
    now = 'theirs';
    show();
    final before = core.sent.length;
    store.dispatch(const SavePost());
    expect(core.sent.length, before);
    expect(open().text, 'mine');
    expect(open().error, contains('theirs'));
    store.dispatch(const PostTextChanged('mine  '));
    final mine = save();
    expect(mine.$2, 'mine  ', reason: 'as typed, like a new message');
    store.dispatch(const Escape());
    store.dispatch(const DiscardPost());
    expect(open().sent, mine.$4, reason: 'its answer is still to come');
    show(seq: mine.$4, error: 'Not saved yet.');
    expect(open().error, 'Not saved yet.');
    store.dispatch(const DiscardPost());
    expect(store.state.dialog, isNull);

    // Without a change there is nothing to ask and nothing to send.
    store.dispatch(OpenPost(chat, msg, delete: false));
    store.dispatch(const Escape());
    expect(store.state.dialog, isNull);
    store.dispatch(OpenPost(chat, msg, delete: false));
    store.dispatch(const SavePost());
    expect(store.state.dialog, isNull);
    expect(core.sent.last.$2, mine.$4);

    // The deletion worked, but its answer was lost.
    store.dispatch(OpenPost(chat, msg, delete: true));
    show(seq: save().$4, error: 'No answer.');
    gap = 'deleted';
    show();
    final sent = core.sent.length;
    store.dispatch(const SavePost());
    expect(store.state.dialog, isNull);
    expect(core.sent.length, sent);
  });
}
