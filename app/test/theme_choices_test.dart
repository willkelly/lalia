import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/appearance_file.dart';
import 'package:lalia/ui/book_text.dart';
import 'package:lalia/ui/channel_choices.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart';
import 'package:lalia/ui/theme_file.dart';

import 'support/app.dart';

const _original =
    '\uFEFF{\r\n "name":"Spring", "by":"Mira", "future":9e90,\r\n'
    ' "colours":{"background":"#ffffff"}\r\n}\r\n';

SharedTheme _theme([String source = _original]) =>
    SharedTheme.read(AppearanceFile.read('a.lalia-theme', utf8.encode(source)));

class _Device extends ReferenceCore implements DraftStore {
  List<int>? saved;
  Completer<void>? reading;
  bool refuse = false;

  @override
  Future<List<SavedDraft>> loadDrafts() async => [];
  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {}
  @override
  Future<bool> settled([Future<void> Function()? last]) async {
    await last?.call();
    return true;
  }

  @override
  Future<List<int>?> loadSettings() async {
    await reading?.future;
    return saved;
  }

  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) async {
    if (refuse) throw StateError('Full');
    saved = settings;
  }
}

void main() {
  test('an explicit choice replaces only its own unknown stored form', () {
    const source = '{"straightEdge":{"later":7},"hyphens":"auto","future":8}';
    for (final choice in LineChoice.values) {
      for (final value in [true, false]) {
        final old = readChoices(source);
        final next = old.choices.withLines({choice: value});
        final saved = readChoices(writeChoices(old.fields, next));
        expect(saved.choices.lines, {choice: value});
        expect(saved.fields['future'], 8);
        for (final other in LineChoice.values.where((c) => c != choice)) {
          expect(saved.fields[other.name], old.fields[other.name]);
        }
      }
    }
  });

  test(
    'an explicit reset during opening leaves the other line choice alone',
    () async {
      for (final option in LineChoice.values) {
        final disk = _Device()
          ..reading = Completer<void>()
          ..saved = utf8.encode(
            '{"straightEdge":true,"hyphens":false,"future":7}',
          );
        final store = Store(disk, clientId: 'flow');
        addTearDown(store.dispose);
        await store.flushDrafts();
        store.dispatch(SetLineChoice(store.state.channelScope, option, null));
        disk.reading!.complete();
        await store.flushChannelPreferences();
        final saved = readChoices(utf8.decode(disk.saved!));
        expect(saved.fields['future'], 7);
        final other = {LineChoice.straightEdge: true, LineChoice.hyphens: false}
          ..remove(option);
        expect(saved.choices.lines, other);
        expect(store.state.channelPrefs.lines, other);
        expect(store.state.toJson()['channelPrefs'], isNotNull);
      }
      final future = readChoices(
        '{"straightEdge":{"later":7},"hyphens":"auto"}',
      );
      expect(future.choices.lines, isEmpty);
      final saved = readChoices(writeChoices(future.fields, future.choices));
      expect(saved.fields['straightEdge'], {'later': 7});
      expect(saved.fields['hyphens'], 'auto');
    },
  );

  testWidgets(
    'Appearance chooses each line setting independently of a saved theme',
    (t) async {
      final disk = _Device();
      final store = await pumpApp(t, core: disk);
      await store.flushDrafts();
      await store.flushChannelPreferences();
      const text =
          '{"name":"Lines","text":{"edge":"ragged","hyphens":false,"width":45,"lines":1.8,"future":42}}';
      store.dispatch(UseTheme(_theme(text), tryFirst: false));
      final words = 'the garden and the morning sunlight ' * 5;
      say(store, '#general', 'words', words.trim());
      await t.pumpAndSettle();
      expect(find.byType(BookText), findsNothing);
      final body = find.text(words.trim());
      expect(t.getSize(body).width, lessThanOrEqualTo(45 * 15 / 2));
      expect(t.widget<Text>(body).strutStyle!.height, 1.8);
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenAppearance());
      await t.pumpAndSettle();
      Future<void> choose(LineChoice choice, String label) async {
        final button = find.byKey(ValueKey(choice));
        await t.ensureVisible(button);
        await t.pumpAndSettle();
        await t.tap(button);
        await t.pumpAndSettle();
        await t.tap(find.text(label).hitTestable().last);
        await t.pumpAndSettle();
        await store.flushChannelPreferences();
      }

      expect(find.text('Straight right edge'), findsOneWidget);
      expect(find.text('Hyphens'), findsOneWidget);
      await choose(LineChoice.straightEdge, 'On');
      await choose(LineChoice.hyphens, 'Off');
      final saved = readChoices(utf8.decode(disk.saved!)).choices;
      expect(saved.lines, {
        LineChoice.straightEdge: true,
        LineChoice.hyphens: false,
      });
      expect(saved.theme!.file.bytes, utf8.encode(text));
      await choose(LineChoice.straightEdge, 'As the theme says');
      await choose(LineChoice.hyphens, 'On');
      store.dispatch(const Escape());
      store.dispatch(const Escape());
      await t.pumpAndSettle();
      final shown = t.widget<BookText>(find.byType(BookText));
      expect(shown.flow, (
        straight: false,
        hyphens: true,
        lines: 1.8,
        width: 45.0,
      ));
      expect(readChoices(utf8.decode(disk.saved!)).choices.lines, {
        LineChoice.hyphens: true,
      });
    },
  );

  testWidgets('line choices fit a narrow dialog at twice the text size', (
    t,
  ) async {
    t.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(t, size: const Size(380, 740));
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenAppearance());
    await t.pumpAndSettle();
    for (final choice in LineChoice.values) {
      final button = find.byKey(ValueKey(choice));
      await t.ensureVisible(button);
      await t.pumpAndSettle();
      await t.tap(button);
      await t.pumpAndSettle();
      await t.tap(find.text('Off').hitTestable().last);
      await t.pumpAndSettle();
      expect(store.state.channelPrefs.lines[choice], isFalse);
    }
  });

  testWidgets('the built-in light look can be kept and undone', (t) async {
    final disk = _Device();
    final store = await pumpApp(t, core: disk);
    await store.flushDrafts();
    await store.flushChannelPreferences();
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenAppearance());
    await t.pumpAndSettle();
    final button = find.text('Use Lalia’s light look');
    await t.ensureVisible(button);
    await t.pumpAndSettle();
    await t.tap(button);
    await t.pumpAndSettle();
    await store.flushChannelPreferences();
    expect(store.state.themeTrial, isNull);
    expect(store.state.dialog, isNull);
    final input = composer('#general');
    expect(themeFields(Look.of(t.element(input))), themeFields(Look.light));
    final next = _Device()..saved = disk.saved;
    final reopened = Store(next, clientId: 'next');
    addTearDown(reopened.dispose);
    await reopened.flushDrafts();
    await reopened.flushChannelPreferences();
    for (final s in [store.state, reopened.state]) {
      final theme = s.visibleTheme!;
      expect(theme.corrected, isEmpty);
      expect(themeFields(theme.look), themeFields(Look.light));
      expect(theme.file.fields, {
        'name': 'Lalia light',
        'colours': {'background': '#E4EFE9'},
      });
    }
    expect(reopened.state.canUndoTheme, isFalse);
    store.dispatch(const UndoTheme());
    await t.pumpAndSettle();
    await store.flushChannelPreferences();
    expect(Look.of(t.element(input)), same(Look.standard));
    expect(readChoices(utf8.decode(disk.saved!)).choices.theme, isNull);
  });

  test('only the kept bytes survive a restart during a second try', () async {
    final disk = _Device();
    final store = Store(disk, clientId: 'first');
    addTearDown(store.dispose);
    await store.flushDrafts();
    await store.flushChannelPreferences();
    final spring = _theme();
    store.dispatch(UseTheme(spring, path: '/local/only.lalia-theme'));
    store.dispatch(EndThemeTrial(store.state.themeTrial!, keep: true));
    store.dispatch(UseTheme(_theme('{"name":"Autumn"}')));
    store.dispatch(SetChatFont(store.state.channelScope, variableWidth: false));
    await store.flushChannelPreferences();
    final bytes = disk.saved!;
    expect(utf8.decode(bytes), isNot(contains('/local/')));
    final next = _Device()..saved = bytes;
    final reopened = Store(next, clientId: 'next');
    addTearDown(reopened.dispose);
    await reopened.flushDrafts();
    await reopened.flushChannelPreferences();
    expect(reopened.state.themeTrial, isNull);
    expect(reopened.state.canUndoTheme, isFalse);
    expect(reopened.state.themePath, isNull);
    expect(reopened.state.visibleTheme!.file.bytes, utf8.encode(_original));
    expect(reopened.state.channelPrefs.variableWidth, isFalse);
    store.dispatch(const Escape());
    expect(store.state.visibleTheme, same(spring));
    expect(store.state.canUndoTheme, isTrue);
    store.dispatch(const UndoTheme());
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme, isNull);
    expect(readChoices(utf8.decode(disk.saved!)).choices.theme, isNull);
  });

  test('a settings answer during a try updates the return point', () async {
    final disk = _Device()
      ..reading = Completer<void>()
      ..saved = utf8.encode(
        writeChoices({}, ChannelPreferences(theme: _theme())),
      );
    final store = Store(disk, clientId: 'opening');
    addTearDown(store.dispose);
    await store.flushDrafts();
    final newTheme = _theme('{}');
    store.dispatch(UseTheme(newTheme));
    disk.reading!.complete();
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme, same(newTheme));
    store.dispatch(const Escape());
    expect(store.state.visibleTheme!.file.name, 'Spring');
    disk.refuse = true;
    store.dispatch(const UseLaliaLook());
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme, isNull);
    expect(store.channelError, contains('this session only'));
    expect(
      readChoices(utf8.decode(disk.saved!)).choices.theme!.file.name,
      'Spring',
    );
  });

  test('Keep and Undo can both precede the first settings answer', () async {
    const future = '{"v":12345678901234567890123456789}';
    for (final original in [
      writeChoices({}, ChannelPreferences(theme: _theme())),
      '{"theme":$future}',
    ]) {
      for (final undoEarly in [true, false]) {
        final disk = _Device()
          ..reading = Completer<void>()
          ..saved = utf8.encode(original);
        final store = Store(disk, clientId: 'opening');
        addTearDown(store.dispose);
        await store.flushDrafts();
        store.dispatch(UseTheme(_theme('{"name":"Autumn"}')));
        store.dispatch(EndThemeTrial(store.state.themeTrial!, keep: true));
        if (undoEarly) store.dispatch(const UndoTheme());
        disk.reading!.complete();
        await store.flushChannelPreferences();
        if (!undoEarly) {
          expect(store.state.visibleTheme!.file.name, 'Autumn');
          store.dispatch(const UndoTheme());
          await store.flushChannelPreferences();
        }
        expect(store.state.canUndoTheme, isFalse);
        final saved = readChoices(utf8.decode(disk.saved!)).choices;
        for (final prefs in [store.state.channelPrefs, saved]) {
          if (original.contains(future)) {
            expect(prefs.unknownTheme, future);
          } else {
            expect(prefs.theme!.file.bytes, utf8.encode(_original));
          }
        }
      }
    }
  });

  test('a second Keep before loading has its own Undo', () async {
    final disk = _Device()
      ..reading = Completer<void>()
      ..saved = utf8.encode(
        writeChoices({}, ChannelPreferences(theme: _theme())),
      );
    final store = Store(disk, clientId: 'opening');
    addTearDown(store.dispose);
    await store.flushDrafts();
    final first = _theme('{"name":"Autumn"}');
    store.dispatch(UseTheme(first, tryFirst: false, path: '/first'));
    store.dispatch(const UseLaliaLook());
    disk.reading!.complete();
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme, isNull);
    store.dispatch(const UndoTheme());
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme, same(first));
    expect(store.state.themePath, '/first');
    final saved = readChoices(utf8.decode(disk.saved!)).choices;
    expect(saved.theme!.file.name, 'Autumn');
  });

  test('unreadable theme and window survive unrelated writes', () {
    const future = '{"v":12345678901234567890123456789}';
    for (final raw in ['"not base64"', '"eA=="', future]) {
      final saved = readChoices('{"theme":$raw,"window":$future,"other":8}');
      expect(saved.choices.theme, isNull);
      expect(saved.choices.unreadableTheme, isTrue);
      final again = saved.encode(
        saved.choices.copyWith(variableWidth: true),
        replaceWindow: false,
      );
      expect(again, contains('"theme":$raw'));
      expect(again, contains('"window":$future'));
      final replaced = saved.encode(
        saved.choices.copyWith(theme: (_theme(), null)),
        replaceWindow: false,
        replaceTheme: true,
      );
      expect(replaced, contains('"window":$future'));
      expect(
        readChoices(replaced).choices.theme!.file.bytes,
        utf8.encode(_original),
      );
      expect(readChoices(replaced).fields['other'], 8);
    }
  });

  test('Undo restores a theme that was unreadable on opening', () async {
    const future = '{"v":12345678901234567890123456789}';
    final disk = _Device()..saved = utf8.encode('{"theme":$future}');
    final store = Store(disk, clientId: 'future');
    addTearDown(store.dispose);
    await store.flushDrafts();
    await store.flushChannelPreferences();
    expect(store.state.channelPrefs.unreadableTheme, isTrue);
    store.dispatch(UseTheme(_theme(), tryFirst: false));
    await store.flushChannelPreferences();
    expect(store.state.channelPrefs.unreadableTheme, isFalse);
    expect(readChoices(utf8.decode(disk.saved!)).choices.theme, isNotNull);
    store.dispatch(const UndoTheme());
    await store.flushChannelPreferences();
    expect(store.state.channelPrefs.unreadableTheme, isTrue);
    expect(utf8.decode(disk.saved!), contains('"theme":$future'));
  });

  test('a failed Keep is never saved by changing the font', () async {
    final disk = _Device()
      ..saved = utf8.encode(
        writeChoices({}, ChannelPreferences(theme: _theme())),
      );
    final store = Store(disk, clientId: 'full');
    addTearDown(store.dispose);
    await store.flushDrafts();
    await store.flushChannelPreferences();
    disk.refuse = true;
    final autumn = _theme('{"name":"Autumn"}');
    store.dispatch(UseTheme(autumn));
    store.dispatch(EndThemeTrial(store.state.themeTrial!, keep: true));
    await store.flushChannelPreferences();
    expect(store.channelError, contains('this session only'));
    disk.refuse = false;
    store.dispatch(SetChatFont(store.state.channelScope, variableWidth: false));
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme, same(autumn));
    final saved = readChoices(utf8.decode(disk.saved!)).choices;
    expect(saved.theme!.file.name, 'Spring');
    expect(saved.variableWidth, isFalse);
    store.dispatch(const UndoTheme());
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme!.file.name, 'Spring');
  });

  testWidgets('all theme corrections fit at 320 pixels and double text', (
    t,
  ) async {
    final store = await pumpApp(t, size: const Size(320, 640));
    t.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    final theme = _theme(
      '{"name":"Morning","by":"Me","colours":{"background":"#ffffff",'
      '"panel":"#000000","accent":"#ffffff"}}',
    );
    store.dispatch(UseTheme(theme));
    await t.pumpAndSettle();
    expect(find.text('2 colours made clearer.'), findsOneWidget);
    for (final label in ['Details', 'Keep', 'Save a copy', 'Go back']) {
      final button = find.text(label);
      await t.ensureVisible(button);
      await t.pumpAndSettle();
      expect(button.hitTestable(), findsOneWidget);
      expect(Look.of(t.element(button)), same(Look.standard));
      if (label == 'Details' || label == 'Go back') {
        await t.tap(button);
        await t.pumpAndSettle();
        if (label == 'Details') {
          expect(find.text('panel, accent'), findsOneWidget);
        }
      }
    }
    expect(store.state.visibleTheme, isNull);
    expect(store.state.canUndoTheme, isFalse);
  });

  testWidgets(
    'the way back works twice without closing the dialog',
    (t) async {
      final store = await pumpApp(t);
      final input = composer('#general');
      await t.enterText(input, 'My draft');
      final field = t.widget<TextField>(input);
      final spring = _theme();
      store.dispatch(UseTheme(spring));
      store.dispatch(EndThemeTrial(store.state.themeTrial!, keep: true));
      store.dispatch(UseTheme(_theme('{"name":"Autumn"}')));
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenAppearance());
      await t.pumpAndSettle();
      final dialog = t.element(byId('dialog'));
      final focus = FocusManager.instance.primaryFocus;
      final mac = defaultTargetPlatform == TargetPlatform.macOS;
      Future<void> back() async {
        final modifier = mac
            ? LogicalKeyboardKey.metaLeft
            : LogicalKeyboardKey.controlLeft;
        await t.sendKeyDownEvent(modifier);
        await t.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
        await t.sendKeyEvent(LogicalKeyboardKey.keyT);
        await t.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
        await t.sendKeyUpEvent(modifier);
        await t.pumpAndSettle();
        expect(t.element(byId('dialog')), same(dialog));
        expect(FocusManager.instance.primaryFocus, same(focus));
        expect(Look.of(dialog), same(Look.standard));
        expect(store.state.themeTrial, isNull);
        expect(field.controller!.text, 'My draft');
      }

      await back();
      expect(Look.of(t.element(input)), same(spring.look));
      expect(
        Look.of(t.element(find.text('Use Lalia’s look'))),
        same(Look.standard),
      );
      await back();
      expect(Look.of(t.element(input)), same(Look.standard));
      store.dispatch(const UndoTheme());
      await t.pumpAndSettle();
      expect(Look.of(t.element(input)), same(spring.look));
      expect(store.state.canUndoTheme, isFalse);
    },
    variant: TargetPlatformVariant.desktop(),
  );
}
