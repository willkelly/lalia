import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans, integers;
import 'package:lalia/core/extensions.dart';
import 'package:lalia/core/frb/api/extension_window.dart';
import 'package:lalia/core/protocol.dart' show FileUse, Row;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'app.dart';
import 'screen_devices.dart';
import 'screen_model.dart' show samplePane;
import 'screen_nodes.dart';
import 'screen_world.dart';

const _key = samplePane;

/// Chat and the other features use the real node. Only the extension's
/// frames and the destination of its controls belong to this fixture.
class DrawingCore extends SeenCore implements ExtensionHost {
  DrawingCore(super.inner, super.news, super.real, super.now);

  @override
  final extensionWindow = _Host();
  @override
  ExtensionCard? extensionCard(FileUse use) => null;
}

class _Host extends ExtensionWindow {
  _Host() : super(BigInt.zero);

  @override
  Future<bool> available() async => true;
  @override
  void visible(String key, Object owner, bool shown) => expect(key, _key);
  @override
  Iterable<ExtensionRunDto> get runs => [?run];
  ExtensionRunDto? run;

  var instance = BigInt.zero, exposure = BigInt.zero, revision = BigInt.zero;
  ExtensionViewDto? view;
  final sent = <(String, BigInt, ExtensionActionDto)>[];
  final actions = <String>{};

  @override
  Future<void> expose(
    String key,
    BigInt number,
    BigInt ticket,
    ExtensionViewDto? next,
  ) async {
    expect(key, _key);
    if (number != instance || ticket <= exposure) return;
    exposure = ticket;
    view = next;
  }

  @override
  Future<void> activate(
    String key,
    BigInt number,
    ExtensionActionDto action,
  ) async {
    sent.add((key, number, action));
  }

  Future<void> frame(
    Windowed d, {
    ExtensionDrawingDto? drawing,
    ExtensionPhaseDto? phase = ExtensionPhaseDto.on_,
    ExtensionStopDto? reason,
    bool allowed = true,
  }) async {
    run = phase == null
        ? null
        : ExtensionRunDto(
            grant: instance,
            instance: instance,
            copy: const ExtensionCopyDto(
              requestsRandom: false,
              requestsDate: false,
              cleanup: false,
              requestsPost: false,
              name: 'sample',
              publisher: 'Ada',
              pane: _key,
              digest: 'sample',
              bytes: 1,
            ),
            choices: ExtensionChoicesDto(
              postAnswer: false,
              channel: d.chat,
              random: false,
              localDate: false,
              records: ExtensionRecordAccessDto(read: allowed, save: allowed),
              spaceMb: 50,
              on_: phase == ExtensionPhaseDto.on_,
              read: false,
              mark: false,
            ),
            phase: phase,
            reason: reason,
            marked: const [],
            drawing: drawing,
          );
    d.store.dispatch(CoreSnapshot(d.store.state.core));
    await d.tester.pumpAndSettle();
  }
}

class ExtensionGestures extends ScreenFeature {
  const ExtensionGestures();
  @override
  List<String>? words(Device d, Row row) => null;

  @override
  List<Gesture<Object?>> get gestures => [
    _open,
    _type,
    ..._actions.values,
    _close,
  ];
}

Finder get _field =>
    find.descendant(of: pane(_key), matching: find.byType(TextField));

final _type = Gesture<String>(
  'type in an extension',
  window: (d, text) async {
    await d.tester.enterText(_field, text);
    await d.tester.pump();
  },
);

final _close = Gesture<void>(
  'close an extension',
  window: (d, _) async {
    d.store.dispatch(const CloseItem(_key));
    await d.tester.pumpAndSettle();
  },
);

enum _Act {
  press,
  tick,
  submit,
  cover,
  resize,
  focus,
  blur,
  off,
  remove,
  loseAccess,
  refuse,
  stop,
}

final _actions = {
  for (final action in _Act.values)
    action: Gesture<Future<void> Function()>(
      'extension ${action.name}',
      window: (d, perform) => perform(),
    ),
};

// As with the film, return to the chat that had the keyboard. Between
// opening and closing, any number of drawings can replace one another.
final _open = Gesture<void>(
  'open an extension',
  leadsTo: {_type.name, for (final g in _actions.values) g.name, _close.name},
  window: (d, _) async {
    d.store.dispatch(const ShowPage(_key));
    await d.tester.pumpAndSettle();
  },
  deed: (w, d, press) async {
    final window = w.window;
    final host = d.store.paneHost;
    if (host is! _Host) fail('No extension host');
    final visit = _Visit(window, host);
    w.note('Open sample beside ${d.chat}');
    await visit.start();
    await press(null);
    d.held.open(_key, beside: true);
    expect(d.store.state.activeChat, _key);
    await visit.draw();
    final steps = w.tc.draw(integers(min: 1, max: 6));
    for (var n = 0; n < steps; n++) {
      if (visit.text.isEmpty || w.tc.draw(booleans())) {
        visit.text = 'draft $n ${w.pick(['新しい', '🍎', 'words'])}';
        await _type.press(d, visit.text);
        visit.check();
      }
      final action = w.pickWanted(d, _Act.values, (a) => _actions[a]!.name);
      w.note(_actions[action]!.name);
      await visit.act(action);
    }
    await _close.press(d, null);
    d.held.panes.remove(_key);
    expect(host.view, isNull);
    expect(d.store.state.activeChat, d.chat);
    visit.late();
    await w.quiet();
  },
);

class _Visit {
  _Visit(this.d, this.host);
  final Windowed d;
  final _Host host;
  WidgetTester get tester => d.tester;
  World get w => d.world;
  String text = '';
  late ExtensionDrawingDto picture;
  late void Function(String) submit;
  late int field, button, tick;
  late bool checked;

  Future<void> start() async {
    host.instance += BigInt.one;
    host.view = null;
    text = '';
    await host.frame(d);
  }

  Future<void> draw() async {
    expect(host.view?.focused, isTrue);
    field = 1;
    button = w.tc.draw(integers(min: 2, max: 1000));
    tick = button + 1;
    checked = w.tc.draw(booleans());
    ExtensionLeafDto leaf(ExtensionRoleDto role, int key, String label) =>
        ExtensionLeafDto(
          role: role,
          key: key,
          label: label,
          enabled: key != 0,
          checked: role == ExtensionRoleDto.checkbox && checked,
        );
    final controls = [
      leaf(ExtensionRoleDto.button, button, 'Do $button'),
      leaf(ExtensionRoleDto.checkbox, tick, 'Choose $tick'),
    ];
    picture = ExtensionDrawingDto(
      exposure: host.exposure,
      revision: host.revision += BigInt.one,
      rows: [
        [leaf(ExtensionRoleDto.field, field, 'Send words')],
        if (w.tc.draw(booleans()))
          controls
        else
          for (final control in controls.reversed) [control],
        [
          leaf(ExtensionRoleDto.text, 0, '世' * w.pick([1, 24, 340])),
        ],
      ],
    );
    await host.frame(d, drawing: picture);
    check();
    submit = tester.widget<TextField>(_field).onSubmitted!;
  }

  void check() {
    final error = tester.takeException();
    if (error case Error(stackTrace: final stack?)) {
      Error.throwWithStackTrace(error, stack);
    }
    expect(error, isNull);
    expect(d.store.state.activeChat, _key);
    expect(tester.widget<TextField>(_field).controller!.text, text);
    expect(find.bySemanticsLabel('Do $button'), findsOneWidget);
    expect(find.bySemanticsLabel('Choose $tick'), findsOneWidget);
    expect(host.sent, isEmpty);
  }

  void late() {
    submit('old input');
    expect(host.sent, isEmpty, reason: 'expired Submit reached the host');
  }

  Future<void> act(_Act action) async {
    final before = picture;
    final old = submit;
    Future<void> press(Future<void> Function() perform) =>
        _actions[action]!.press(d, perform);
    switch (action) {
      case _Act.press || _Act.tick || _Act.submit:
        final control = action == _Act.tick
            ? tick
            : action == _Act.press
            ? button
            : field;
        await press(() async {
          if (control == field) {
            await tester.tap(_field);
            await chord(tester, LogicalKeyboardKey.enter);
          } else {
            await d.tap(
              find.text(control == button ? 'Do $button' : 'Choose $tick'),
            );
          }
        });
        expect(host.sent, hasLength(1));
        final id = host.sent.single.$3.actionId;
        expect(id, isNotEmpty);
        expect(host.actions.add(id), isTrue, reason: 'reused action ID');
        expect(host.sent, [
          (
            _key,
            host.instance,
            ExtensionActionDto(
              actionId: id,
              exposure: before.exposure,
              revision: before.revision,
              control: control,
              text: control == field ? text : null,
              checked: control == tick ? !checked : null,
            ),
          ),
        ]);
        host.sent.clear();
        if (control == field) text = '';
        late();
        await host.frame(d);
        check();
      case _Act.cover:
        final key = w.pick([LogicalKeyboardKey.keyK, LogicalKeyboardKey.space]);
        await press(() => chord(tester, key, control: true));
        await tester.pumpAndSettle();
        expect(host.view, isNull);
        late();
        await chord(tester, LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(d.store.state.dialog, isNull);
        await host.frame(d, drawing: before);
        expect(_field, findsNothing, reason: 'late drawing after cover');
      case _Act.resize:
        final size = Size(w.pick([320.0, 1100.0]), w.pick([360.0, 800.0]));
        final scale = w.pick([1.0, 1.5, 2.0]);
        w.note('Resize to $size at $scale');
        try {
          await press(() async {
            tester.platformDispatcher.textScaleFactorTestValue = scale;
            tester.view.physicalSize = size;
            await tester.pumpAndSettle();
          });
          expect(host.exposure, greaterThan(before.exposure));
          expect(host.view?.scale, (scale * 1000).round());
          late();
          await draw();
          await tester.ensureVisible(find.text('Choose $tick'));
          await tester.pumpAndSettle();
          expect(find.text('Choose $tick').hitTestable(), findsOneWidget);
        } finally {
          tester.platformDispatcher.clearTextScaleFactorTestValue();
          tester.view.physicalSize = d.size;
          await tester.pumpAndSettle();
        }
        late();
      case _Act.focus:
        await press(
          () => chord(tester, LogicalKeyboardKey.arrowLeft, alt: true),
        );
        await tester.pumpAndSettle();
        expect(d.store.state.activeChat, d.chat);
        expect(host.view?.focused, d.held.narrow ? isNull : isFalse);
        late();
        await w.quiet();
        w.compare();
        await chord(tester, LogicalKeyboardKey.arrowRight, alt: true);
        await tester.pumpAndSettle();
      case _Act.blur:
        final lifecycle = tester.binding.handleAppLifecycleStateChanged;
        await press(() async => lifecycle(AppLifecycleState.inactive));
        await tester.pumpAndSettle();
        expect(host.view?.focused, isFalse);
        check();
        late();
        lifecycle(AppLifecycleState.resumed);
        await tester.pumpAndSettle();
      case _Act.refuse:
        final error = w.pick(ExtensionDrawingErrorDto.values);
        await press(
          () => host.frame(
            d,
            drawing: ExtensionDrawingDto(
              exposure: host.exposure,
              revision: host.revision += BigInt.one,
              rows: const [],
              error: error,
            ),
          ),
        );
        expect(_field, findsNothing);
        expect(
          find.text(switch (error) {
            ExtensionDrawingErrorDto.invalid =>
              'Lalia couldn’t display this pane.',
            ExtensionDrawingErrorDto.newer => 'This pane needs a newer Lalia.',
            ExtensionDrawingErrorDto.tooMuch => 'Too much to show here',
          }),
          findsOneWidget,
        );
        late();
        text = '';
      case _Act.off || _Act.loseAccess || _Act.remove || _Act.stop:
        final reason = action == _Act.stop
            ? w.pick(ExtensionStopDto.values)
            : null;
        await press(
          () => host.frame(
            d,
            allowed: action != _Act.loseAccess,
            phase: switch (action) {
              _Act.off => ExtensionPhaseDto.off,
              _Act.stop => ExtensionPhaseDto.failed,
              _Act.loseAccess => ExtensionPhaseDto.on_,
              _ => null,
            },
            reason: reason,
          ),
        );
        expect(_field, findsNothing);
        expect(
          find.descendant(
            of: pane(_key),
            matching: find.text(switch (action) {
              _Act.off => 'Off',
              _Act.loseAccess => 'Permission needed',
              _Act.stop => switch (reason) {
                ExtensionStopDto.tooSlow =>
                  'Off · The extension took too long.',
                ExtensionStopDto.crashed =>
                  'Off · The extension stopped unexpectedly.',
                _ => 'Off · Check the extension in Settings.',
              },
              _ => 'Unavailable',
            }),
          ),
          findsOneWidget,
        );
        late();
        await start();
    }
    await draw();
    old('delayed');
    expect(
      host.sent,
      isEmpty,
      reason: 'a later drawing accepted an old action',
    );
  }
}
