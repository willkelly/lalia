import '../core/protocol.dart';

String? signInWarning(Snapshot snapshot) {
  if (!snapshot.hasSignInNotice) return null;
  final notice = snapshot.signInNotice;
  if (notice == null) return 'Could not read the new device alert.';
  final issued = notice.issued;
  final date = issued <= 8640000000000000
      ? _utc(DateTime.fromMillisecondsSinceEpoch(issued, isUtc: true))
      : '$issued ms since the Unix epoch';
  return 'New device added via sign-in · ${notice.endpoint.substring(0, 8)}… · $date';
}

/// The banner and its review describe the same saved evidence. In particular,
/// identifying a device says nothing about who was using it.
String? replacementWarning(ReplacementNotice? notice, {bool review = false}) {
  if (notice == null) return null;
  const lost = 'Live status lost.';
  const setup = 'Network setup → Replacement alerts';
  if (notice is! ReplacementAlert) {
    return [
      if (notice.liveStatusLost) lost,
      'Recovery code replacement status unavailable. Close chat and open '
          '$setup to check the latest signed status.',
    ].join(' ');
  }
  if (notice.phase == ReplacementPhase.cancelled &&
      !notice.liveStatusLost &&
      !review) {
    return null;
  }
  final id = review ? notice.device : '${notice.device.substring(0, 8)}…';
  final origin = notice.thisDevice ? 'this device' : 'another known device';
  return [
    if (!notice.knownInitiator)
      'Alert: unknown device ($id) started a recovery code replacement.'
    else
      'Recovery code replacement started on $origin ($id).',
    if (notice.liveStatusLost) '$lost Check the latest signed service status.',
    'Last verified status: ${notice.phase.name}.',
    'Started: ${_utc(notice.started)}.',
    'Earliest completion: ${_utc(notice.eligible)}.',
    if (review) 'Attempt ${notice.attempt} · Binding: ${notice.binding}',
    switch (notice.phase) {
      ReplacementPhase.pending when notice.thisDevice =>
        'If you started this, keep the new paper code. After the wait, use '
            '$setup to approve it. You can also cancel there.',
      ReplacementPhase.pending =>
        'Don’t recognize this? Close chat and open $setup to request cancellation now.',
      ReplacementPhase.finalized =>
        'The service finalized this attempt. Install the new code on the '
            'initiating device in $setup, then sync.',
      ReplacementPhase.superseded ||
      ReplacementPhase.cancelled => 'Check for a newer attempt in $setup.',
    },
    if (review && notice.phase == ReplacementPhase.pending)
      'To cancel, submit a signed request with a fresh login to the '
          'matching Discord account, or sign with your old recovery code '
          'in setup to skip Discord. If you submit the request yourself, '
          'paste the signed service status in setup to confirm cancellation.',
  ].join(review ? '\n\n' : ' ');
}

String _utc(DateTime time) => time
    .toIso8601String()
    .replaceFirst('T', ' ')
    .replaceFirst(RegExp(r'(\.000)?Z$'), ' UTC');
