import 'package:flutter_test/flutter_test.dart';

import '../tool/watch_check.dart'
    show
        Display,
        checkLag,
        compareDisplays,
        comparePlayers,
        displayedFrame,
        measureDisplay,
        sample;

Display read(
  int? pts, {
  int position = 490000000,
  int atUs = 1000000,
  int? copiedUs = 960000,
  int rate = 1000,
  Display? previous,
}) => displayedFrame({
  'player': 1,
  'revision': 2,
  'position_ns': position,
  'at_us': atUs - 10000,
  'displayed_ns': ?pts,
  'displayed_at_us': atUs,
  'copied_at_us': ?copiedUs,
  'rate_milli': rate,
}, previous: previous);

void main() {
  test('matching playback clocks cannot excuse different paused frames', () {
    const event = {
      'position_ms': 500,
      'at_us': 1000000,
      'playing': false,
      'rate_milli': 1000,
      'pts_ns': 500000000,
      'rgba': 'first',
    };
    void compare(Map<String, Object> other) => comparePlayers([
      sample(event, false, 1000),
      sample({...event, ...other}, false, 1000),
    ]);

    compare({});
    expect(() => compare({'rgba': 'second'}), throwsStateError);
    expect(() => compare({'pts_ns': 540000000}), throwsStateError);
    expect(() => compare({'rgba': ''}), throwsStateError);
  });

  test('each copied picture must stay within 250 ms', () {
    expect(read(250000001).pts, 250000001);
    expect(read(749999999).pts, 749999999);
    expect(() => read(null), throwsStateError);
    expect(() => read(500000000, copiedUs: null), throwsStateError);
    expect(() => read(500000000, copiedUs: 1000001), throwsStateError);
    expect(() => read(250000000), throwsStateError);
    expect(() => read(750000000), throwsStateError);
  });

  test('fresh copies must still advance strictly as the clock moves', () {
    final previous = read(500000000);
    Display next(int pts) => read(
      pts,
      position: 530000000,
      atUs: 1040000,
      copiedUs: 1000000,
      previous: previous,
    );
    expect(next(500000001).pts, 500000001);
    for (final pts in [500000000, 460000000]) {
      expect(
        () => next(pts),
        throwsA(
          isA<StateError>().having(
            (e) => e.message,
            'reason',
            startsWith('Displayed frame did not advance'),
          ),
        ),
      );
    }
  });

  test('copy offset and frame age diagnose but do not excuse stale PTS', () {
    final frame = read(420000000, rate: 1500);
    expect(frame.atUs, 1000000);
    expect(frame.ageUs, 40000);
    expect(frame.copyOffsetNs, -25000000);
    // Exactly on time at copy, exactly 250 ms behind at readback.
    expect(
      () => read(250000000, copiedUs: 750000),
      throwsA(
        isA<StateError>().having(
          (e) => e.message,
          'diagnostic',
          allOf(
            startsWith(
              'Displayed frame out of sync: player 1 revision 2 PTS 250000000 ns;',
            ),
            contains('ageUs: 250000'),
            contains('copyOffsetNs: 0'),
          ),
        ),
      ),
    );
  });

  test('the lag injection needs two moving pictures already late at copy', () {
    Map<String, int> event(int ms, int pts, {int age = 40}) => {
      'player': 1,
      'revision': 2,
      'position_ns': ms * 1000000,
      'at_us': ms * 1000,
      'displayed_ns': pts * 1000000,
      'displayed_at_us': ms * 1000,
      'copied_at_us': (ms - age) * 1000,
      'rate_milli': 1000,
    };

    final control = displayedFrame(event(600, 400));
    expect(control.copyOffsetNs, -160000000);
    expect(control.readOffsetNs, -200000000);
    compareDisplays([control, displayedFrame(event(600, 560))]);

    final first = measureDisplay(event(600, 280));
    final last = event(920, 600);
    checkLag(first, measureDisplay(last));
    expect(() => displayedFrame(last, previous: first), throwsStateError);
    for (final wrong in [
      event(640, 280), // Another copy of the same picture.
      event(920, 600, age: 300), // Nearly on time at copy.
      event(920, 880), // Fresh.
      event(920, 480), // Outside the injected range.
    ]) {
      expect(() => checkLag(first, measureDisplay(wrong)), throwsStateError);
    }
  });

  test('compare pictures at one instant even when reads are far apart', () {
    final first = read(500000000);
    Display later(int pts) => read(pts, atUs: 1300000, position: 780000000);
    compareDisplays([first, later(800000000)]);
    compareDisplays([later(800000000), first]);
    compareDisplays([first, later(550000001)]);
    // The raw timestamps differ by only 50 ms, but the second view
    // trails the projected first by exactly 250 ms.
    final behind = later(550000000);
    expect(() => compareDisplays([first, behind]), throwsStateError);
    expect(() => compareDisplays([behind, first]), throwsStateError);
    final faster = read(500000000, rate: 1500);
    expect(() => compareDisplays([first, faster]), throwsStateError);
  });
}
