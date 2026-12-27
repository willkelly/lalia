import 'package:flutter/widgets.dart';

import '../core/alerts.dart';
import '../core/links.dart';
import 'calendar_time.dart';

sealed class DesktopCall {
  const DesktopCall(this.chat);
  final String chat;
}

/// Without [fresh] it only changes a notification that is still there.
class ShowAlert extends DesktopCall {
  const ShowAlert(
    super.chat,
    this.title,
    this.body, {
    required this.number,
    required this.item,
    required this.fresh,
    required this.ring,
  });
  final String title;
  final String body;
  final int number;
  final String item;
  final bool fresh;
  final bool ring;
}

class CloseAlert extends DesktopCall {
  const CloseAlert(super.chat);
}

final _breaks = RegExp(
  r'[\s\p{Cc}\u200e\u200f\u202a-\u202e\u2066-\u2069]+',
  unicode: true,
);

/// One line without anything that could disguise the rest of it.
String alertLine(String text) => text.replaceAll(_breaks, ' ').trim();

/// The words of a message as a notification may show them. Channels get their
/// names after the spoilers are gone: a name can hold the marks of one.
String alertText(
  String text, [
  Map<String, String> channels = const {},
  String Function(String chat) label = _same,
  Map<String, String?>? writers,
  SignTime? time,
]) {
  final message = MessageText(
    text,
    channels: channels,
    channel: label,
    writers: writers,
    time:
        time ??
        (ms, style) => messageTime(
          ms,
          style,
          deviceOffset,
          DateTime.now().millisecondsSinceEpoch,
        ),
  );
  final line = alertLine(message.read(hideSpoilers: true));
  final all = line.characters;
  return all.length <= 200 ? line : '${all.take(199)}…';
}

String _same(String chat) => chat;

/// Turns what the core announces into calls to the desktop. It remembers
/// only what it asked for last, never what the desktop shows.
class DesktopAlerts {
  // GTK resolves the target at click time. A token instead names one item,
  // even when the replacement has exactly the same excerpt.
  DesktopAlerts({this.bindItem = false});
  final bool bindItem;
  final _shown =
      <String, ({int number, String item, String? title, String body})>{};
  int? _rings;
  bool _open = true;

  /// Once [open] is false, all of it goes. While it stays so, nothing is
  /// announced. If Lalia stays open after all, only newer calls come back.
  /// Without [describe], consume numbers and rings without preparing or
  /// keeping a preview. Even after permission changes, skip those numbers.
  List<DesktopCall> follow(
    Alerts now, {
    required bool open,
    bool describe = true,
    required bool sound,
    required bool showText,
    required String Function(Alert) title,
    required String Function(String chat) channel,
    Map<String, String?> writers = const {},
    SignTime? time,
  }) {
    final closing = _open && !open;
    _open = open;
    if (!open) return [if (closing) ..._shown.keys.map(CloseAlert.new)];
    // The rings before this window existed were for somebody else.
    final ring = sound && _rings != null && now.rings > _rings!;
    _rings = now.rings;
    final calls = <DesktopCall>[
      for (final chat in _shown.keys.toList())
        if (!now.chats.any((a) => a.chat == chat)) ...[CloseAlert(chat)],
    ];
    for (final call in calls) {
      _shown.remove(call.chat);
    }
    // One ring for each frame, with the newest call.
    final fresh = now.chats
        .where((a) => a.number > (_shown[a.chat]?.number ?? 0))
        .fold<Alert?>(
          null,
          (best, a) => best == null || a.number > best.number ? a : best,
        );
    for (final alert in now.chats) {
      final before = _shown[alert.chat];
      if (before != null &&
          before.title == null &&
          alert.number <= before.number) {
        continue;
      }
      final next = (
        number: alert.number,
        item: describe && bindItem ? alert.item : '',
        title: describe ? alertLine(title(alert)) : null,
        body: describe ? _body(alert, showText, channel, writers, time) : '',
      );
      if (next == before) continue;
      _shown[alert.chat] = next;
      final newer = next.number > (before?.number ?? 0);
      if (!newer && before?.item != next.item) {
        calls.add(CloseAlert(alert.chat));
        continue;
      }
      calls.add(
        ShowAlert(
          alert.chat,
          next.title ?? '',
          next.body,
          number: alert.number,
          item: describe ? alert.item : '',
          fresh: newer,
          ring: ring && alert.chat == fresh?.chat,
        ),
      );
    }
    return calls;
  }

  static String _body(
    Alert alert,
    bool showText,
    String Function(String chat) channel,
    Map<String, String?> writers,
    SignTime? time,
  ) => [
    if (alert.count > 1) '${alert.count} new messages',
    if (showText && alert.text.isNotEmpty)
      alertText(
        alert.text,
        alert.channels,
        channel,
        alert.outside == null ? null : writers,
        time,
      )
    else if (alert.count <= 1)
      'New message',
  ].join('\n');
}
