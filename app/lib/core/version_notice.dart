/// A line above the chats about the versions of the app, and one thing that
/// the person can do about it.
class VersionNotice {
  const VersionNotice(this.text, {this.choice, this.choose, this.number});

  final String text;
  final int? number;

  /// The words of the button.
  final String? choice;

  /// Does it, and says what comes of it.
  final String Function()? choose;
}
