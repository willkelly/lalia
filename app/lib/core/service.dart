import 'dart:convert';
import 'dart:typed_data';

/// Where people sign in. A rehearsal is built with another address.
const signInService = String.fromEnvironment(
  'LALIA_SIGN_IN',
  defaultValue: 'https://auth.wilk.dev',
);

/// The service gave no answer that says yes or no.
class Unanswered implements Exception {
  const Unanswered(this.reason);
  final String reason;
}

/// There was no connection, so the service has not heard the question.
class Unreached extends Unanswered {
  const Unreached(super.reason);
}

/// An answer, and the time that stood in it.
typedef TimedReply = ({Map<String, Object?> reply, DateTime? time});

abstract interface class ServicePort {
  /// Asks the service. Throws [Unanswered].
  Future<Map<String, Object?>> post(String what, Map<String, String> body);

  /// Ends a [post] that waits.
  void abort();
}

/// A question, signed over the roster that this computer has now. Without a
/// request it is answered already, by the word of a refusal or by nothing.
typedef Asked = ({Uint8List? request, String? refused});

/// Null when it holds, else the word of the refusal. Whoever asks on an old
/// roster gets the newest and asks again. [check] throws if nobody waits any
/// more.
Future<String?> askService(
  ServicePort service,
  String what, {
  required Future<Asked> Function() ask,
  required Future<void> Function(Uint8List roster) take,
  required void Function() check,
  void Function(Uint8List release)? offered,
}) async {
  String? last;
  while (true) {
    final asked = await ask();
    check();
    final request = asked.request;
    if (request == null) return asked.refused;
    final reply = await service.post(what, {'request': base64Encode(request)});
    check();
    final (refused, roster) = (reply['refused'], reply['roster']);
    if (roster is String) {
      await take(base64Decode(roster));
      check();
    }
    if (refused is String && refused != 'stale') return refused;
    // Without anything newer it would go round for ever.
    if (roster is! String ||
        (refused != null && refused is! String) ||
        (refused == 'stale' && roster == last)) {
      throw const Unanswered('The service gave an unexpected answer.');
    }
    if (refused == null) {
      // Only after the signed roster has been taken and this question is
      // still current. A damaged extra field cannot spoil the roster.
      final object = reply['release'];
      if (what == 'read' &&
          offered != null &&
          object is String &&
          object.length <= 87384) {
        final Uint8List bytes;
        try {
          bytes = base64Decode(object);
        } on FormatException {
          return null;
        }
        offered(bytes);
      }
      return null;
    }
    last = roster;
  }
}

/// Why the service hears nothing from this device or person. Null for a word
/// about what was asked.
String? askerRefused(String word) => switch (word) {
  'device_removed' ||
  'device_unknown' => 'This device was removed from the network.',
  'person_removed' => 'You were removed from this network.',
  'device_unconfirmed' => 'Confirm this device on your other one first.',
  'no_service' =>
    'This network does not belong to the sign-in service. Ask the person who '
        'made it.',
  'outdated' =>
    'This version of Lalia is too old for the network. Install the newest '
        'one.',
  _ => null,
};

String unknownRefusal(String word) =>
    'The network refused this ($word). Nothing was changed.';
