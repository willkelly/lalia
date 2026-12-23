import 'channel_choices.dart';
import 'model.dart';

// The browser reference core has no local profile.
class ChannelFile implements ChoiceStore {
  ChannelFile(String path, ChannelScope scope);
  @override
  Future<ChannelPreferences> read() async => const ChannelPreferences();
  @override
  Future<void> write(ChannelPreferences choices) async {}
}
