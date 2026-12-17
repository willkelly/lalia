import 'package:flutter/foundation.dart' show kIsWeb;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;

import '../core/protocol.dart';
import 'ident.dart';
import 'model.dart';
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

/// Controls that stand in for the network when the core is simulated:
/// each sends the core one of the contract's simulated events.  Shown
/// only when the core says it accepts them.
class ScenarioBar extends StatefulWidget {
  const ScenarioBar({super.key, required this.store});

  final Store store;

  @override
  State<ScenarioBar> createState() => _ScenarioBarState();
}

class _ScenarioBarState extends State<ScenarioBar> {
  int _next = 1;

  UiState get s => widget.store.state;

  void _send(Command c) => widget.store.dispatch(Inject(c));

  String _id() => 'sim-${s.clientId}-${_next++}';

  // A click on the simulator's example exercises the real launcher.
  // Keep the example itself available offline alongside the web client.
  static final _example = kIsWeb
      ? LinkPreview(
          Uri.base.resolve('example.html').toString(),
          'Lalia example',
          'A sample link from the chat simulator.',
        )
      : const LinkPreview(
          'https://example.org/',
          'Example Domain',
          'This domain is for use in documentation examples.',
        );

  void _incoming(String chat, String text, {LinkPreview? preview}) {
    final info = s.chat(chat);
    if (info == null) return;
    final id = _id();
    _send(
      Command.incoming(
        chat: chat,
        id: id,
        author: info.isDm && info.name.startsWith('@')
            ? info.name.substring(1)
            : 'mira',
        text: text,
        ts: DateTime.now().millisecondsSinceEpoch,
      ),
    );
    if (preview != null) _send(Command.preview(chat, id, preview));
  }

  /// The newest outgoing row that satisfies [test].
  Row? _latest(bool Function(Row) test) {
    for (final r in s.core.rows.reversed) {
      if (r.outgoing && test(r)) return r;
    }
    return null;
  }

  /// W02's sample: Mira's `case.zip` in `#dev`.
  static const FileKey _sample = (chat: '#dev', sender: 'mira', id: 'case');

  /// How far a simulated transfer goes at a step.
  static const int _stride = 8 * 1024 * 1024;

  /// W02: Mira offers the sample and its card is shown; again, the
  /// same card is shown again.  An offer is the same offer only with
  /// the time it was first made at.
  void _receiveFile() {
    final card = s.file(_sample);
    final post = card == null ? null : s.filePost(card);
    _send(
      Command.fileOffer(
        ts: card?.ts ?? post?.ts ?? DateTime.now().millisecondsSinceEpoch,
      ),
    );
    widget.store.dispatch(const RevealFile(_sample));
  }

  /// P03's sample: a file the local member shares with Mira in `#dev`.
  static const FileKey _own = (chat: '#dev', sender: localMember, id: 'notes');

  /// The local member shares the sample and its card is shown; again,
  /// the same card is shown again.
  void _shareFile() {
    _send(
      Command.fileOffer(
        sender: localMember,
        id: _own.id,
        filename: 'notes.zip',
        ts: s.file(_own)?.ts ?? DateTime.now().millisecondsSinceEpoch,
      ),
    );
    widget.store.dispatch(const RevealFile(_own));
  }

  @override
  Widget build(BuildContext context) {
    // The copy Mira is saving at the local member's request: the
    // sample's if she is, else the first.
    final saving = [
      for (final f in s.core.files ?? const <FileRow>[])
        if (f.outgoing && f.retention == 'saving' && f.recorderOnline) f,
    ];
    final kept =
        saving
            .where((f) => f.sameKey(_own.chat, _own.sender, _own.id))
            .firstOrNull ??
        saving.firstOrNull;
    VoidCallback? recorder(String report, {int? bytes}) => kept == null
        ? null
        : () => _send(
            Command.fileRecorder(
              report,
              bytes: bytes,
              chat: kept.chat,
              id: kept.id,
            ),
          );
    // The transfer the steps act on: the sample's if it is under way,
    // else the first that is.
    final moving = [
      for (final f in s.core.files ?? const <FileRow>[])
        if (f.download == 'fetching' || f.download == 'verifying') f,
    ];
    final transfer =
        moving.where((f) => f.sameKey('#dev', 'mira', 'case')).firstOrNull ??
        moving.firstOrNull;
    final shared = s.core.files != null;
    final active = s.notes[s.activeChat]?.chat ?? s.activeChat;
    final sending = _latest((r) => r.status == 'sending');
    final waiting = _latest(
      (r) => !r.confirmed && r.status != 'queued' && r.status != 'rejected',
    );
    final unsaved = _latest((r) => !r.history && r.status != 'queued');
    final last = active == null ? null : s.rowsOf(active).lastOrNull;
    final dm = s.dms.firstOrNull;
    // The note on screen, or failing that the first there is.
    final doc = s.docAt(s.activeChat ?? '') ?? s.core.docs?.firstOrNull;
    final hidden = s.more.firstOrNull;
    // The receipt controls can act on a post in a hidden conversation.
    // Identify the latest text submission independently of the open panes.
    var count = 0;
    String? destination;
    for (final row in s.core.rows) {
      if (row.outgoing && row.file == null) {
        count++;
        destination = row.chat;
      }
    }

    Widget button(String id, String label, VoidCallback? onPressed) =>
        Semantics(
          identifier: 'sim:$id',
          container: true,
          child: OffButton(
            off: onPressed == null,
            label: label,
            child: TextButton(onPressed: onPressed, child: Text(label)),
          ),
        );

    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 2),
      decoration: const BoxDecoration(
        color: Lalia.titleBar,
        border: Border(top: BorderSide(color: Lalia.line)),
      ),
      child: m.Row(
        children: [
          Semantics(
            container: true,
            identifier: ident('outgoing', '$count', destination),
            label: destination == null
                ? 'Simulate'
                : 'Simulate. Outgoing messages: $count. Latest in ${s.labelName(destination)}.',
            excludeSemantics: true,
            child: const Text(
              'SIMULATE',
              style: TextStyle(
                fontFeatures: Lalia.privateFonts ? Lalia.capitals : null,
                fontSize: 11,
                letterSpacing: 1.1,
                color: Lalia.soft,
              ),
            ),
          ),
          Expanded(
            child: SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: m.Row(
                children: [
                  button(
                    'online',
                    s.online ? 'Go offline' : 'Reconnect',
                    () => _send(Command.online(!s.online)),
                  ),
                  button(
                    'dm',
                    'Receive DM',
                    dm == null ? null : () => _incoming(dm.id, 'Need a lift?'),
                  ),
                  button(
                    'hidden',
                    'Post in hidden channel',
                    hidden == null
                        ? null
                        : () => _incoming(hidden.id, 'anyone around?'),
                  ),
                  button(
                    'two',
                    'Receive 2 messages',
                    active == null
                        ? null
                        : () {
                            _incoming(active, 'one more thing');
                            _incoming(active, 'never mind, found it');
                          },
                  ),
                  button(
                    'link',
                    'Receive link',
                    active == null
                        ? null
                        : () => _incoming(
                            active,
                            'See ${_example.url}',
                            preview: _example,
                          ),
                  ),
                  button(
                    'react',
                    'Others react',
                    last == null
                        ? null
                        : () => _send(
                            Command.reacted(
                              chat: last.chat,
                              msg: last.id,
                              emoji: '❤️',
                              member: 'noah',
                              want: true,
                              opid: _id(),
                            ),
                          ),
                  ),
                  button(
                    'note',
                    'Mira edits the note',
                    doc == null
                        ? null
                        : () => _send(
                            Command.edited(
                              chat: doc.chat,
                              id: doc.id,
                              author: 'mira',
                              at: 0,
                              delete: 0,
                              insert: 'Mira was here.\n',
                            ),
                          ),
                  ),
                  button(
                    'timeout',
                    'Time out send',
                    sending == null
                        ? null
                        : () => _send(
                            Command.timeout(
                              chat: sending.chat,
                              id: sending.id,
                              attempt: sending.attempt,
                            ),
                          ),
                  ),
                  button(
                    'confirm',
                    'Confirm send',
                    waiting == null
                        ? null
                        : () => _send(
                            Command.receipt(
                              chat: waiting.chat,
                              id: waiting.id,
                              kind: s.chat(waiting.chat)?.isDm ?? false
                                  ? 'device'
                                  : 'peer',
                            ),
                          ),
                  ),
                  if (shared) ...[
                    button('file-share', 'Share file', _shareFile),
                    button(
                      'file-kept-step',
                      'Copy saved 8 MB',
                      kept == null ||
                              kept.blob.size - (kept.savedBytes ?? 0) <= _stride
                          ? null
                          : recorder(
                              'progress',
                              bytes: (kept.savedBytes ?? 0) + _stride,
                            ),
                    ),
                    button('file-kept', 'Copy kept', recorder('retained')),
                    button('file-refused', 'Copy refused', recorder('policy')),
                    button('file', 'Receive file', _receiveFile),
                    button(
                      'file-step',
                      'Transfer 8 MB',
                      transfer == null ||
                              transfer.blob.size - transfer.bytes <= _stride
                          ? null
                          : () => _send(
                              Command.fileProgress(
                                bytes: transfer.bytes + _stride,
                                chat: transfer.chat,
                                id: transfer.id,
                              ),
                            ),
                    ),
                    button(
                      'file-finish',
                      'Finish transfer',
                      transfer == null
                          ? null
                          : () => _send(
                              Command.fileProgress(
                                bytes: transfer.blob.size,
                                chat: transfer.chat,
                                id: transfer.id,
                              ),
                            ),
                    ),
                    button(
                      'file-lost',
                      'Source lost',
                      () => _send(Command.fileSource(reachable: false)),
                    ),
                    button(
                      'file-back',
                      'Peer returns',
                      () => _send(Command.fileSource(reachable: true)),
                    ),
                  ],
                  button(
                    'history',
                    'History saved',
                    unsaved == null
                        ? null
                        : () => _send(
                            Command.receipt(
                              chat: unsaved.chat,
                              id: unsaved.id,
                              kind: 'history',
                            ),
                          ),
                  ),
                  // W03, with no timers: each is one of the simulator's
                  // watch events (`doc/sim-watch.md`).
                  if (s.core.watches)
                    for (final (id, label, command) in [
                      (
                        'watch-offer',
                        'Mira invites to watch',
                        Command.watchOffer(
                          active != null &&
                                  (active == '@mira' ||
                                      !(s.chat(active)?.isDm ?? true))
                              ? active
                              : null,
                        ),
                      ),
                      for (final (id, label, op) in const [
                        ('watch-join', 'Mira joins', 'watch_join'),
                        ('watch-leave', 'Mira leaves', 'watch_leave'),
                        ('watch-escape', 'Mira stops watching', 'watch_escape'),
                        (
                          'watch-request',
                          'Mira requests control',
                          'watch_request',
                        ),
                        ('watch-grant', 'Mira grants', 'watch_grant'),
                        ('watch-drop', 'Connection drops', 'watch_disconnect'),
                        ('watch-stall', 'Connection stalls', 'watch_negotiate'),
                        ('watch-ready', 'Connection ready', 'watch_ready'),
                        ('watch-end', 'Host ends', 'watch_end'),
                        ('watch-finish', 'Media ends', 'watch_finish'),
                      ])
                        (id, label, Command.watchEvent(op)),
                      (
                        'watch-advance',
                        'Advance 10 s',
                        Command.watchAdvance(10000),
                      ),
                    ])
                      button(id, label, () => _send(command)),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}
