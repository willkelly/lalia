import 'dart:io';

import 'version_notice.dart';

/// What an app ends with that could not open for a reason outside of it, so
/// that the next start tries the same version again.
const tryAgainCode = 75;

/// How an app ends that could not open because of [reason]. A full disk,
/// missing rights and a faulty disk are not the fault of this version.
int codeOf(String reason, {bool? windows}) =>
    (windows ?? Platform.isWindows) &&
            RegExp(r'\(os error (39|112)\)').hasMatch(reason) ||
        RegExp(
          r'\(os error (5|13|28|30|122)\)|disk is full|disk I/O error'
          '|readonly database|unable to open database file|read or write',
        ).hasMatch(reason)
    ? tryAgainCode
    : 1;

/// The marks of the versions in the desktop downloads, which their
/// starters go by. The rules are in doc/design/releases.md. A
/// program that lies anywhere else has none, and marks nothing.
class VersionMarks {
  VersionMarks._(this._versions, this._own, Map<String, String> environment)
    : hasOlder = environment['LALIA_OLDER'] == '1',
      _ended = [
        for (final word in (environment['LALIA_FAILED'] ?? '').split(' '))
          if (word.split(':').map(int.tryParse).toList() case [
            final version?,
            final code?,
          ] when version > _own)
            (version, code),
      ];

  static VersionMarks? of(String program, Map<String, String> environment) {
    if (Platform.isMacOS && program.endsWith('/Contents/MacOS/Lalia')) {
      final folder = environment['LALIA_VERSIONS'];
      if (folder == null) return null;
      final contents = File(program).parent.parent;
      final number = File('${contents.path}/Resources/lalia-release-number');
      return VersionMarks._(
        folder,
        int.parse(number.readAsStringSync().trim()),
        environment,
      );
    }
    final version = File(program).parent;
    final name = version.path.split(Platform.pathSeparator).last;
    if (Platform.isWindows &&
        name == 'app' &&
        File.fromUri(version.parent.uri.resolve('lalia.exe')).existsSync()) {
      final own = _windowsNumber(version);
      if (own == null) return null;
      return VersionMarks._(
        version.parent.uri.resolve('versions').toFilePath(),
        own,
        environment,
      );
    }
    final own = int.tryParse(name);
    if (own == null ||
        version.parent.path.split(Platform.pathSeparator).last != 'versions' ||
        Platform.isWindows && _windowsNumber(version) != own ||
        !File('${version.path}/$_program').existsSync()) {
      return null;
    }
    return VersionMarks._(version.parent.path, own, environment);
  }

  static int? _windowsNumber(Directory folder) {
    try {
      final file = File.fromUri(folder.uri.resolve('lalia-release-number'));
      final text = file.readAsStringSync().trim();
      final n = int.tryParse(text);
      return n != null && n >= 0 && '$n' == text ? n : null;
    } on FileSystemException {
      return null;
    }
  }

  final String _versions;
  static final _program = Platform.isWindows
      ? 'lalia.exe'
      : Platform.isMacOS
      ? 'Lalia.app/Contents/MacOS/Lalia'
      : 'start.sh';
  final int _own;

  /// The newer versions that ended badly just before this one started, and how.
  final List<(int, int)> _ended;

  /// Each happens once in a run, because the app can open its profile again.
  bool _judged = false, _told = false;

  /// Whether the starter opens an older version if this one ends badly.
  final bool hasOlder;

  File _mark(int version, String name) => File('$_versions/$version.$name');

  /// Neither killed nor kept from opening by something else.
  static bool _atFault(int code) =>
      code != tryAgainCode && code != 128 + ProcessSignal.sigkill.signalNumber;

  /// This version works here. So the starter never goes back from it, and a
  /// newer one that has just failed on the same computer was itself at fault.
  ///
  /// Without the mark, as after a power cut, the next run is watched again.
  void opened(void Function(String line) log) {
    try {
      if (!_mark(_own, 'opened').existsSync()) {
        _mark(_own, 'opened').createSync();
        log('first run of this version went well');
      }
      if (_judged) return;
      _judged = true;
      for (final (version, code) in _ended) {
        if (_atFault(code) &&
            _mark(version, 'chosen').existsSync() &&
            // Another copy of it may have opened since.
            !_mark(version, 'opened').existsSync()) {
          putAside(version);
          log('version $version did not start here $code');
        }
      }
    } on FileSystemException catch (e) {
      log('versions not marked ${e.osError?.errorCode}');
    }
  }

  /// What the starter's going back means for the person. [failed] is what this
  /// version ends with if it could not open either.
  VersionNotice? notice({int? failed}) {
    if (failed != null) {
      if (failed == 0 || !hasOlder) return null;
      return const VersionNotice(
        'When you close this window, the version before opens.',
      );
    }
    if (_told || _ended.isEmpty) return null;
    _told = true;
    // The highest one is the one that the person wanted.
    final (version, code) = _ended.first;
    if (_atFault(code)) {
      return _didNotStart(version, ' This is the one before.');
    }
    return VersionNotice(
      'Version $version could not open yet. This is the one before. The next '
      'start tries version $version again.',
      choice: 'Not again',
      choose: () => _done(
        () => putAside(version),
        'Lalia stays at this version until a newer one comes.',
      ),
    );
  }

  /// For the settings: the highest newer version that was put aside.
  VersionNotice? putAsideNotice() {
    bool present(int version) =>
        File('$_versions/$version/$_program').existsSync() ||
        Platform.isWindows &&
            _windowsNumber(Directory('$_versions/../app')) == version &&
            File('$_versions/../app/$_program').existsSync();
    final failed = [
      for (final entry in Directory(_versions).listSync())
        if (entry.uri.pathSegments.last.split('.') case [final name, 'failed'])
          if (int.tryParse(name) case final version? when version > _own)
            if (!_mark(version, 'chosen').existsSync() && present(version))
              version,
    ]..sort();
    return failed.isEmpty ? null : _didNotStart(failed.last);
  }

  VersionNotice _didNotStart(int version, [String more = '']) => VersionNotice(
    'Version $version did not start here.$more',
    number: version,
    choice: 'Try again',
    choose: () => _done(
      () => tryAgain(version),
      'The next start of Lalia tries version $version again.',
    ),
  );

  String _done(void Function() change, String text) {
    try {
      change();
      return text;
    } on FileSystemException {
      return 'Lalia cannot write to $_versions.';
    }
  }

  /// No start takes [version] any more.
  void putAside(int version) =>
      _mark(version, 'chosen').renameSync(_mark(version, 'failed').path);

  /// The next start takes [version].
  void tryAgain(int version) {
    _judged = true; // The person has decided.
    if (_mark(version, 'chosen').existsSync()) return;
    _mark(version, 'failed').renameSync(_mark(version, 'chosen').path);
  }
}
