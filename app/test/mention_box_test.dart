import 'dart:ui' show PointerDeviceKind, Tristate;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/devices.dart' show NetworkDevice;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/voice.dart' show Hush, Talk;
import 'package:lalia/ui/mention_names.dart';
import 'package:lalia/ui/message_text.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart' show Look;

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/player.dart' show Staged;
import 'support/voice.dart' show StagedVoice, inVoice;

const _chat = '#general';
final _post = 'ab' * 32;
final _first = byId('mention:$_chat:0');
final _second = byId('mention:$_chat:1');

Snapshot _snapshot({
  int rev = 1,
  bool renamed = false,
  String here = 'a',
  Row? received,
}) {
  final devices = [
    for (final (endpoint, member, name) in [
      ('a', '1', 'Me'),
      ('b', '3', 'will'),
      ('c', '2', ' Will '),
      ('d', '2', ' Will '),
      ('e', '4', renamed ? 'Renamed' : 'Will Test'),
      ('f', '5', '你好'),
      ('0', '6', 'Former'),
      ('1', '7', 'İpek'),
      ('2', '8', '😀  Smiles'),
    ])
      NetworkDevice(
        id: endpoint * 64,
        code: endpoint * 8,
        member: member * 64,
        name: name,
        active: endpoint != '0',
        confirmed: true,
      ),
  ];
  return Snapshot(
    rev: rev,
    online: true,
    localEndpoint: here * 64,
    networkId: '9' * 64,
    devices: devices,
    networkMembers: {
      for (final d in devices)
        if (d.active) d.id: d.member,
      '3' * 64: '9' * 64,
    },
    networkNames: {
      for (final d in devices)
        d.id: NetworkName.fromJson({'account': d.member, 'self_name': d.name}),
      '3' * 64: NetworkName.fromJson({
        'account': '9' * 64,
        'self_name': 'Émile',
        'local_label': 'Private label',
      }),
    },
    defaultChat: _chat,
    chats: const [
      generalChannel,
      Chat(id: '#other', name: 'Other', kind: 'channel'),
    ],
    rows: [
      Row(
        chat: _chat,
        id: _post,
        eventId: _post,
        author: localMember,
        text: 'original',
        status: 'confirmed',
      ),
      ?received,
    ],
    extensions: const {
      'changes_posts': true,
      'answers_actions': true,
      'replies': true,
    },
  );
}

TextEditingValue _at(String text, [int? offset]) => TextEditingValue(
  text: text,
  selection: TextSelection.collapsed(offset: offset ?? text.length),
);

TextEditingController _field(WidgetTester tester) =>
    tester.widget<TextField>(composer(_chat)).controller!;

void main() {
  test('names come from active accounts, grouped and matched like posts', () {
    final directory = MentionNames(_snapshot());
    final all = directory.choices(_at('@'))!.names;
    expect(
      all.map((n) => n.name),
      unorderedEquals([
        'Me',
        'Will',
        'Will Test',
        '你好',
        'İpek',
        '😀  Smiles',
        'Émile',
      ]),
    );
    expect(all.singleWhere((n) => n.name == 'Will').count, 2);
    expect(directory.choices(_at('@😀  '))!.names.single.name, '😀  Smiles');
    expect(directory.choices(_at('@i\u0307p'))!.names.single.name, 'İpek');
    expect(directory.choices(_at('@😀', 2)), isNull);
    expect(directory.choices(_at('@Wi中', 3)), isNull);
    expect(directory.choices(_at('𐐀@Wi')), isNull);
    const links =
        '🍒 [@Will Test](https://example.org/@Me) https://a.example/@Will @Me';
    expect(directory.matches(links).single.start, links.lastIndexOf('@Me'));
    expect(directory.choices(_at(links, links.indexOf(' Test'))), isNull);
    expect(MentionNames(Snapshot.empty).choices(_at('@')), isNull);
    const text =
        '😀@WILL test, @Will testing @willow a@will @will2 @ÉMILE! @i\u0307pek';
    expect(directory.matches(text).map((r) => r.textInside(text)), [
      '@WILL test',
      '@Will',
      '@ÉMILE',
      '@i\u0307pek',
    ]);
    for (final here in ['b', 'c', 'd']) {
      final names = MentionNames(_snapshot(here: here));
      expect(names.matches(text, onlyMe: true).map((r) => r.textInside(text)), [
        '@Will',
      ]);
    }
    expect(directory.matches(text, onlyMe: true), isEmpty);
    final expanded = MentionNames(_snapshot(here: '1'));
    expect(
      expanded.matches(text, onlyMe: true).single.textInside(text),
      '@i\u0307pek',
    );
  });

  late Staged core;
  testWidgets('signed mentions and replies stand out over the whole line', (
    tester,
  ) async {
    await tester.runAsync(() async {
      await loadFontsForPictures();
      await loadPackedFonts();
    });
    core = Staged();
    final store = await pumpApp(tester, core: core);
    var rev = 0;
    Future<Row> show(
      String text, {
      bool names = false,
      bool answers = false,
      bool bold = false,
      bool own = false,
      bool renamed = false,
      List<String>? signed,
      List<String>? accent,
      String? shot,
    }) async {
      final id = (++rev).toRadixString(16).padLeft(64, '0');
      final row = Row(
        chat: _chat,
        id: id,
        eventId: id,
        author: own ? localMember : 'b' * 64,
        text: text,
        namesMe: names,
        mentionedMemberIds: signed,
        answersMe: answers,
        replyEvent: answers ? _post : null,
        status: 'confirmed',
      );
      core.out.add(_snapshot(rev: rev, received: row, renamed: renamed));
      await tester.pumpAndSettle();
      final line = byId('msg:$_chat:$id');
      expect(line, findsOneWidget);
      Finder within(Finder f) => find.descendant(of: line, matching: f);
      final tint = within(
        find.byWidgetPredicate(
          (w) => w is ColoredBox && w.color == Look.standard.accentTint,
        ),
      );
      if (names || answers) {
        expect(tester.getRect(tint), tester.getRect(line));
        expect(
          tester.getSemantics(line).label,
          names ? 'Mentioned you' : 'Replied to you',
        );
      } else {
        expect(tint, findsNothing);
      }
      final words = tester.widgetList<Text>(within(find.bySubtype<Text>()));
      final strong = [
        for (final word in words)
          if (word.textSpan case TextSpan(:final children?))
            for (final span in children)
              if (span.style?.fontWeight == FontWeight.bold) span.toPlainText(),
      ];
      expect(strong, [if (bold) '@Me']);
      final expected = accent ?? [if (bold) '@Me'];
      expect([
        for (final word in words)
          if (word.textSpan case TextSpan(:final children?))
            for (final span in children)
              if (span.style?.color == Look.standard.accent) span.toPlainText(),
      ], expected);
      for (final marks in [null, <({int start, int end})>[]]) {
        final pieces = store.excerpt(row, marks: marks);
        expect([
          for (final p in pieces)
            if (p.named) p.text,
        ], expected);
        expect(
          [
            for (final p in pieces)
              if (p.mine) p.text,
          ],
          [if (bold) '@Me'],
        );
      }
      expect(store.messageText(row).read(copying: true), text);
      expect(
        within(find.text('Mentioned you')),
        names && !bold ? findsOneWidget : findsNothing,
      );
      if (shot != null) await tester.runAsync(() => picture(tester, shot));
      return row;
    }

    Future<void> selectAcrossNames(Row row) async {
      final body = find.descendant(
        of: byId('msg:$_chat:${row.id}'),
        matching: find.text(row.text, findRichText: true),
      );
      final paragraph = tester.renderObject<RenderParagraph>(body);
      final selection = TextSelection(
        baseOffset: 1,
        extentOffset: row.text.length - 1,
      );
      final boxes = paragraph.getBoxesForSelection(selection);
      final drag = await tester.startGesture(
        paragraph.localToGlobal(boxes.first.toRect().centerLeft),
        kind: PointerDeviceKind.mouse,
      );
      await drag.moveTo(
        paragraph.localToGlobal(boxes.last.toRect().centerRight),
      );
      await tester.pump();
      await drag.up();
      await drag.removePointer();
      await tester.pump();
      String? copied;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pump();
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      );
      expect(copied, selection.textInside(row.text));
    }

    await show('A different person once used @Me.');
    final me = '1' * 64, will = '2' * 64, otherWill = '3' * 64, full = '4' * 64;
    await show('@Me and @Will', own: true);
    await show('@Me and @Will', names: true, bold: true);
    await show('@Me and @Will', signed: []);
    await show('@Will Test', signed: [will]);
    await show('@Will Test', signed: [full], renamed: true);
    await show('@Will', signed: [otherWill], accent: ['@Will']);
    final hit = await show(
      'A long lead before this word @Will and @Me.',
      names: true,
      bold: true,
      signed: [will, me],
      accent: ['@Will', '@Me'],
    );
    final start = hit.text.indexOf('Me');
    final excerpt = store.excerpt(hit, marks: [(start: start, end: start + 2)]);
    expect(excerpt.first.text, '…');
    expect(
      [
        for (final p in excerpt)
          if (p.named) p.text,
      ],
      ['@Will', '@', 'Me'],
    );
    expect(
      [
        for (final p in excerpt)
          if (p.mine) p.text,
      ],
      ['@', 'Me'],
    );
    expect(
      [
        for (final p in excerpt)
          if (p.marked) p.text,
      ],
      ['Me'],
    );
    await show('`@Me` ```@Will``` ||@Will||', signed: [me, will], names: true);
    await show(
      '@Old Name and @Will',
      signed: [me, will],
      names: true,
      accent: ['@Will'],
    );
    await show('Thanks, @Old Name!', names: true);
    await show('Guess who: ||@Me||', names: true, answers: true);
    expect(find.textContaining('@Me', findRichText: true), findsNothing);
    for (final width in [1100, 320]) {
      tester.view.physicalSize = Size(width.toDouble(), 800);
      await show(
        'Thanks, @Will Test!',
        own: true,
        signed: [full],
        accent: ['@Will Test'],
        shot: 'colour-own-$width',
      );
      await show(
        'I’m @Me.',
        own: true,
        signed: [me],
        accent: ['@Me'],
        shot: 'colour-self-$width',
      );
      await show('Did @nobody reply?', own: true, shot: 'colour-plain-$width');
      final called = await show(
        '@Me, can you bring @Will?',
        names: true,
        bold: true,
        signed: [me, will, otherWill],
        accent: ['@Me', '@Will'],
        shot: 'colour-called-$width',
      );
      await selectAcrossNames(called);
      await show(
        'Ready, @Me?',
        names: true,
        bold: true,
        shot: 'mention-$width',
      );
      await show('Yes, see you there.', answers: true, shot: 'reply-$width');
      await show(
        'The river path is closed this weekend, so we’ll meet outside the '
        'library on Saturday. Could you bring the maps, @Me? '
        'I’ll bring lunch and a spare jacket. We should be back by five.',
        names: true,
        bold: true,
        shot: 'long-mention-$width',
      );
    }
    await tester.enterText(composer(_chat), 'Thanks, @');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    final choiceOfWill = byId('mention:$_chat:2');
    for (final width in [1100, 320]) {
      tester.view.physicalSize = Size(width.toDouble(), 800);
      await tester.pumpAndSettle();
      for (var i = 0; i < 5; i++) {
        expect(byId('mention:$_chat:$i').hitTestable(), findsOneWidget);
      }
      final choice = tester.getSemantics(choiceOfWill);
      expect(choice.flagsCollection.isSelected, Tristate.isTrue);
      expect(choice.label, contains('mentions both'));
      expect(find.text(' · mentions both').hitTestable(), findsOneWidget);
      await tester.runAsync(() => picture(tester, 'mention-menu-$width'));
    }
  });

  Future<Store> open(WidgetTester tester) async {
    core = Staged();
    final store = await pumpApp(tester, core: core);
    core.out.add(_snapshot());
    await tester.pumpAndSettle();
    expect(typingIn(tester), [_chat]);
    return store;
  }

  testWidgets('arrows announce the choice; Enter inserts, then sends', (
    tester,
  ) async {
    await open(tester);
    tester.testTextInput.enterText('Hello @wi');
    await tester.pumpAndSettle();
    final first = tester.getSemantics(_first);
    expect(first.label, contains('mentions both'));
    expect(first.flagsCollection.isSelected, Tristate.isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump();
    final selected = tester.getSemantics(_second);
    expect(selected.label, contains('Will Test'));
    expect(selected.flagsCollection.isSelected, Tristate.isTrue);
    expect(selected.flagsCollection.isLiveRegion, isTrue);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(_first, findsNothing);
    expect(typingIn(tester), [_chat]);
    expect(core.asked('submit'), isEmpty);
    expect(_field(tester).value, _at('Hello @Will Test'));
    final editor = tester.state<EditableTextState>(
      find.descendant(of: composer(_chat), matching: find.byType(EditableText)),
    );
    final bold = <String>[];
    editor.renderEditable.text!.visitChildren((span) {
      if (span.style?.fontWeight == FontWeight.bold) {
        bold.add(span.toPlainText());
      }
      return true;
    });
    expect(bold, ['@Will Test']);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(core.asked('submit').single.$1.args['text'], 'Hello @Will Test');
  });

  testWidgets('Tab inserts the selection once, then moves focus', (
    tester,
  ) async {
    await open(tester);
    tester.testTextInput.enterText('Hello @wi');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pump();
    expect(tester.getSemantics(_second).hint, contains('Enter or Tab'));
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(_field(tester).value, _at('Hello @Will Test'));
    expect(_first, findsNothing);
    expect(typingIn(tester), [_chat]);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(typingIn(tester), isEmpty);
    expect(_field(tester).text, 'Hello @Will Test');
    expect(core.asked('submit'), isEmpty);
  });

  testWidgets('an unpainted suggestion cannot take Enter', (tester) async {
    await open(tester);
    tester.testTextInput.enterText('@wi');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(core.asked('submit').single.$1.args['text'], '@wi');
  });

  testWidgets('keyboard wrap reveals the last name above a soft keyboard', (
    tester,
  ) async {
    await open(tester);
    tester.view.viewInsets = const FakeViewPadding(bottom: 420);
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('@');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    final last = byId('mention:$_chat:6');
    expect(last.hitTestable(), findsOneWidget);
    expect(tester.getBottomLeft(last).dy, lessThanOrEqualTo(380));
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(_field(tester).text, '@😀  Smiles');
    expect(core.asked('submit'), isEmpty);
  });

  testWidgets(
    'click replaces only the spaced prefix, as one undoable edit',
    (tester) async {
      await open(tester);
      final before = _at('😀 @will t, ok😀', '😀 @will t'.length);
      tester.testTextInput.updateEditingValue(before);
      // Give Flutter's undo history its typing interval on each side.
      const interval = Duration(milliseconds: 500);
      await tester.pump(interval);
      await tester.tap(_first);
      await tester.pump(interval);
      expect(
        _field(tester).value,
        _at('😀 @Will Test, ok😀', '😀 @Will Test'.length),
      );
      expect(typingIn(tester), [_chat]);
      expect(_first, findsNothing);
      await chord(tester, LogicalKeyboardKey.keyZ, control: true);
      expect(_field(tester).value, before);
      expect(_first, findsNothing);
      expect(core.asked('submit'), isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  for (final editing in [false, true]) {
    final mode = editing ? 'edit' : 'reply';
    testWidgets('Escape keeps the $mode; the next edit reopens choices', (
      tester,
    ) async {
      final store = await open(tester);
      store.dispatch(editing ? EditPost(_chat, _post) : Reply(_chat, _post));
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('@w');
      await tester.pump();
      expect(_first, findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(_first, findsNothing);
      final conversation = store.state.conv(_chat);
      expect(editing ? conversation.editing?.msg : conversation.quote, _post);
      expect(_field(tester).text, '@w');
      tester.testTextInput.enterText('@wi');
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(_field(tester).text, '@Will Test');
      expect(core.asked('edit_post'), isEmpty);
      expect(core.asked('submit'), isEmpty);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      final sent = core.asked(editing ? 'edit_post' : 'submit').single.$1;
      expect(sent.args['text'], '@Will Test');
      if (!editing) expect(sent.args['reply'], _post);
    });
  }

  testWidgets('selection, blur, roster and destination changes close choices', (
    tester,
  ) async {
    final store = await open(tester);
    tester.testTextInput.enterText('@w');
    await tester.pump();
    expect(_first, findsOneWidget);
    _field(tester).selection = const TextSelection(
      baseOffset: 2,
      extentOffset: 1,
    );
    await tester.pump();
    expect(_first, findsNothing);
    tester.testTextInput.enterText('@wi');
    await tester.pump();
    expect(_first, findsOneWidget);
    await chord(tester, LogicalKeyboardKey.tab, shift: true);
    await tester.pumpAndSettle();
    expect(_first, findsNothing);
    expect(_field(tester).text, '@wi');
    expect(typingIn(tester), isEmpty);
    await tester.enterText(composer(_chat), '@will t');
    await tester.pump();
    expect(_first, findsOneWidget);
    core.out.add(_snapshot(rev: 2, renamed: true));
    await tester.pump();
    expect(_first, findsNothing);
    tester.testTextInput.enterText('@r');
    await tester.pump();
    expect(_first, findsOneWidget);
    store.dispatch(const SelectChat('#other'));
    await tester.pumpAndSettle();
    expect(_first, findsNothing);
    expect(typingIn(tester), ['#other']);
    expect(store.state.conv(_chat).draft, '@r');
    expect(core.asked('submit'), isEmpty);
  });

  testWidgets(
    'the talk key and Escape take priority over mention suggestions',
    (tester) async {
      final voice = StagedVoice();
      final store = await pumpApp(tester, core: voice);
      voice.out.add(_snapshot());
      voice.told.add(inVoice(_chat));
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('@w');
      await tester.pumpAndSettle();
      expect(_first, findsOneWidget);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.f9);
      expect(store.state.talking, PhysicalKeyboardKey.f9);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      expect(store.state.talking, isNull);
      expect(voice.done, [isA<Talk>(), isA<Hush>()]);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.f9);
      expect(voice.asked('submit'), isEmpty);

      final preview = _at(
        '@w',
      ).copyWith(composing: const TextRange(start: 1, end: 2));
      tester.testTextInput.updateEditingValue(preview);
      await tester.pump();
      expect(_first, findsNothing);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.f9);
      expect(store.state.talking, PhysicalKeyboardKey.f9);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.f9);
      expect(store.state.talking, isNull);
      expect(voice.done, [isA<Talk>(), isA<Hush>(), isA<Talk>(), isA<Hush>()]);
      expect(_field(tester).value, preview);
      expect(voice.asked('submit'), isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  for (final commitFirst in [false, true]) {
    testWidgets(
      'IME owns arrows and Enter with commit first: $commitFirst',
      (tester) async {
        await open(tester);
        tester.testTextInput.enterText('@');
        await tester.pump();
        expect(_first, findsOneWidget);
        final preview = _at(
          '@ni',
        ).copyWith(composing: const TextRange(start: 1, end: 3));
        tester.testTextInput.updateEditingValue(preview);
        await tester.pump();
        expect(_first, findsNothing);
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        expect(typingIn(tester), [_chat]);
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
        expect(_field(tester).value, preview);
        if (commitFirst) tester.testTextInput.enterText('@你');
        expect(
          await tester.sendKeyDownEvent(LogicalKeyboardKey.enter),
          isFalse,
        );
        if (!commitFirst) tester.testTextInput.enterText('@你');
        await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
        await tester.pump();
        expect(_field(tester).text, '@你');
        expect(_first, findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        expect(_field(tester).text, '@你好');
        expect(core.asked('submit'), isEmpty);
      },
      variant: TargetPlatformVariant({
        TargetPlatform.linux,
        TargetPlatform.windows,
      }),
    );
  }

  for (final text in ['mail@wi', '@absent', '@wi']) {
    testWidgets('closed menu leaves Enter to "$text"', (tester) async {
      await open(tester);
      tester.testTextInput.enterText(text);
      await tester.pump();
      if (text == '@wi') {
        expect(_first, findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pump();
      }
      expect(_first, findsNothing);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(core.asked('submit').single.$1.args['text'], text);
    });
  }
}
