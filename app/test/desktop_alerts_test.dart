// The desktop shows what the core announces, minus what the person closed.

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' hide text;
import 'package:lalia/core/alerts.dart';
import 'package:lalia/ui/desktop_alerts.dart';

import 'support/hegel.dart';

void main() {
  test('only the newest fresh call can ring, once per frame', () {
    var alerts = DesktopAlerts(bindItem: true);
    Alert message(String chat, int n, [String text = 'hello']) => (
      chat: chat,
      number: n,
      count: 1,
      item: 'item $n',
      author: 'Mira',
      outside: null,
      text: text,
      channels: const {},
    );
    List<(String, bool, bool)> follow(
      int rings,
      List<Alert> chats, {
      bool sound = true,
    }) => [
      for (final call in alerts.follow(
        (rings: rings, chats: chats),
        open: true,
        sound: sound,
        showText: true,
        title: (_) => 'Mira',
        channel: (chat) => chat,
      ))
        if (call is ShowAlert) (call.chat, call.fresh, call.ring),
    ];

    final a = message('A', 5), b = message('B', 6);
    expect(follow(4, []), isEmpty);
    expect(follow(7, [b, a]), [('B', true, true), ('A', true, false)]);
    expect(follow(7, [b, a]), isEmpty);
    final edit = message('A', 5, 'edited');
    expect(follow(7, [edit, b]), [('A', false, false)]);
    final next = [edit, message('B', 7)];
    expect(follow(8, next, sound: false), [('B', true, false)]);
    expect(follow(8, next), isEmpty);
    expect(follow(9, [a, next.last]), [('A', false, false)]);
    alerts = DesktopAlerts(bindItem: true);
    expect(follow(7, [a]), [('A', true, false)]);
  });

  test(
    'a mirrored alert hides spoilers before naming writers and updates silently',
    () {
      final alerts = DesktopAlerts();
      ShowAlert show(
        Map<String, String?> names, {
        bool mirrored = true,
        bool visible = true,
      }) => alerts
          .follow(
            (
              rings: 1,
              chats: [
                (
                  chat: 'room',
                  number: 1,
                  count: 1,
                  item: 'a',
                  author: 'bot',
                  outside: mirrored ? '' : null,
                  text: '<@!1> ||secret <@2>|| `<@1>` <t:0:t> <#7>',
                  channels: const {'<#7>': 'here'},
                ),
              ],
            ),
            open: true,
            sound: true,
            showText: visible,
            title: (_) => 'title',
            channel: (_) => '#room',
            writers: names,
            time: (_, _) => '08:00',
          )
          .whereType<ShowAlert>()
          .single;
      expect(show({}).body, '@… (spoiler) `<@1>` 08:00 #room');
      const names = {'1': 'A||B\u202e', '2': 'private'};
      final update = show(names);
      expect(update.body, '@A||B (spoiler) `<@1>` 08:00 #room');
      expect((update.fresh, update.ring), (false, false));
      expect(show({'1': null}).body, '@someone (spoiler) `<@1>` 08:00 #room');
      expect(
        show(names, mirrored: false).body,
        '<@!1> (spoiler) `<@1>` <t:0:t> #room',
      );
      expect(show(names, visible: false).body, 'New message');
    },
  );

  property('the desktop follows every announcement once', (tc) {
    var alerts = DesktopAlerts();
    // What the desktop shows, and the last number that it was told.
    final desk = <String, String>{};
    var told = <String, int>{};
    var now = <String, Alert>{};
    var number = 0, rings = 0;
    // People rename channels for fun, also while a notification stands.
    var den = 'den';
    // The rings of the last frame. A new program has heard none of its own.
    int? heard;
    var sound = true, showText = true, open = true;
    void apply(List<DesktopCall> calls) {
      for (final call in calls) {
        switch (call) {
          case CloseAlert(:final chat):
            expect(told, contains(chat));
            desk.remove(chat);
          case ShowAlert(:final chat, :final body, :final fresh):
            expect(call.title, 'title of $chat');
            if (fresh || desk.containsKey(chat)) desk[chat] = body;
        }
      }
    }

    for (var i = tc.draw(integers(min: 1, max: 25)); i > 0; i--) {
      List<DesktopCall> follow() => alerts.follow(
        (rings: rings, chats: now.values.toList()),
        open: open,
        sound: sound,
        showText: showText,
        title: (a) => 'title of\n${a.chat}',
        channel: (chat) => '#$den in $chat',
      );
      final chat = tc.draw(sampled(['a', 'b', 'c']));
      switch (tc.draw(integers(min: 0, max: 9))) {
        case 0 || 1 || 2:
          // A frame can bring messages in several chats. It rings once, with
          // the newest.
          final other = tc.draw(sampled(['a', 'b', 'c']));
          for (final chat in [if (tc.draw(booleans())) other, chat]) {
            if (tc.draw(booleans())) rings++;
            now = {
              ...now,
              chat: (
                chat: chat,
                number: ++number,
                count: (now[chat]?.count ?? 0) + 1,
                item: '$number',
                author: 'Mira',
                outside: null,
                text: tc.draw(booleans()) ? 'words $number' : 'to <#7> $number',
                channels: const {'<#7>': 'g'},
              ),
            };
          }
        case 3:
          now = {...now}..remove(chat);
        case 4:
          if (now[chat] case final a?) {
            now = {
              ...now,
              chat: (
                chat: chat,
                number: a.number,
                count: a.count,
                item: a.item,
                author: a.author,
                outside: a.outside,
                text: '${a.text}, edited',
                channels: a.channels,
              ),
            };
          }
        case 5:
          // The person closes it. Only a newer call brings it back.
          desk.remove(chat);
          continue;
        case 6:
          tc.draw(booleans()) ? sound = !sound : showText = !showText;
        case 7:
          // Lalia begins to close, or stays open after all.
          open = !open;
        case 8:
          // Another profile in this window, or a new Dart program. What rang
          // before is not its own.
          open = false;
          apply(follow());
          expect(desk, isEmpty, reason: 'the profile before');
          open = true;
          alerts = DesktopAlerts();
          told = {};
          if (tc.draw(booleans())) now = {};
          heard = null;
        case 9:
          den = 'den ${tc.draw(integers(min: 0, max: 3))}';
      }
      final calls = follow();
      expect(follow(), isEmpty, reason: 'the same frame again');
      apply(calls);
      final sounds = calls.whereType<ShowAlert>().where((c) => c.ring);
      if (!open) {
        expect(desk, isEmpty);
        expect(sounds, isEmpty);
        continue;
      }
      final fresh =
          now.values.where((a) => a.number > (told[a.chat] ?? 0)).toList()
            ..sort((a, b) => a.number - b.number);
      expect(
        sounds.map((c) => c.chat),
        rings > (heard ?? rings) && sound && fresh.isNotEmpty
            ? [fresh.last.chat]
            : isEmpty,
      );
      heard = rings;
      told = {for (final a in now.values) a.chat: a.number};
      for (final a in now.values) {
        final body = [
          if (a.count > 1) '${a.count} new messages',
          if (showText)
            a.text.replaceAll('<#7>', '#$den in g')
          else if (a.count == 1)
            'New message',
        ].join('\n');
        // What the person or a begun close took away stays away.
        if (fresh.contains(a) || desk.containsKey(a.chat)) {
          expect(desk[a.chat], body);
        }
      }
      expect(now.keys, containsAll(desk.keys));
    }
  });

  test('a notification hides spoilers and shows one plain line', () {
    expect(alertText('it was ||the\nbutler|| again'), 'it was (spoiler) again');
    expect(alertText('||a|| and ||b||'), '(spoiler) and (spoiler)');
    expect(alertText('it was ||the\nbutler'), 'it was (spoiler)');
    expect(alertText('||a|| and ||b'), '(spoiler) and (spoiler)');
    expect(alertText('a ||'), 'a ||');
    expect(alertLine('Mira\n\u202eadmin\u0007'), 'Mira admin');
    expect(alertText('👩‍👩‍👧' * 300).length, lessThan(8 * 200 + 1));
    expect(alertText('x' * 201), '${'x' * 199}…');
  });

  test('a channel in a notification has its name and opens no spoiler', () {
    String read(String text) =>
        alertText(text, const {'<#7>': 'g'}, (chat) => '#a||b');
    expect(read('see <#7>, not <#8>'), 'see #a||b, not <#8>');
    expect(read('||<#7> the butler||'), '(spoiler)');
    expect(read('<#7> ||the butler||'), '#a||b (spoiler)');
    expect(read('${'x' * 198}<#7>'), '${'x' * 198}#…');
  });
}
