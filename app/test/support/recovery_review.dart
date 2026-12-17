final lostEndpoint = 'aa' * 32;
final keptEndpoint = 'bb' * 32;
final revokedEndpoint = 'cc' * 32;
final helperEndpoint = 'dd' * 32;
final reviewedTip = 'ee' * 32;
const comparison = '0246 8ace 1357 9bdf abcd 0123';
const fingerprint = 'L-2345-6789-abcd-e012-3456-789a';
const displayedFingerprint = 'L‑2345‑6789‑abcd‑e012‑3456‑789a';
const replyComparison = '5678 abcd dcba 3210 7654 fedc';

Map<String, Object?> replyReview({bool ownHelper = false}) => {
  'account': '55' * 32,
  'account_fingerprint': fingerprint,
  'helper': ownHelper ? keptEndpoint : helperEndpoint,
  'endpoint': 'ff' * 32,
  'address': '[::1]:4455',
  'comparison': replyComparison,
};

String replacementPackageJson(String kind) =>
    '{"network":"$helperEndpoint","account":"$keptEndpoint",'
    '"membership":"$reviewedTip","proof":{"private":9007199254740995}, '
    '"operation":{"kind":"$kind","request":{"device":"$lostEndpoint",'
    '"network":"$helperEndpoint","account":"$keptEndpoint","attempt":7}}}';

Map<String, Object?> replacementAlertRow(String phase) => {
  'phase': phase,
  'attempt': 7,
  'known_initiator': false,
  'this_device': false,
  'started': 1798790400000,
  'eligible': 1800000000000,
  'binding': 'ff' * 32,
  'device': lostEndpoint,
  'future_field': true,
};

Map<String, Object?> recoveryReview({bool ownHelper = false}) => {
  'pin': {
    'network': '11' * 32,
    'genesis': '22' * 32,
    'safe_conversation': '33' * 32,
    'initial_key': '44' * 32,
  },
  'account': '55' * 32,
  'account_fingerprint': fingerprint,
  'helper': {
    'endpoint': ownHelper ? keptEndpoint : helperEndpoint,
    'address': '127.0.0.1:4242',
  },
  'tip': reviewedTip,
  'comparison': comparison,
  'retire_by_default': true,
  'devices': [
    {'endpoint': lostEndpoint, 'eligible': true},
    {'endpoint': keptEndpoint, 'eligible': true},
    {'endpoint': revokedEndpoint, 'eligible': false},
  ],
};
