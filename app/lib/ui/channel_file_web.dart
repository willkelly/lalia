import 'model.dart';

// The browser reference core has no local profile.
class ChannelFile {
  ChannelFile(String path, ChannelScope scope);
  Future<ChannelPreferences> read() async => const ChannelPreferences();
  Future<void> write(ChannelPreferences choices) async {}
}
