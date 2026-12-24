import 'core.dart';
import 'devices.dart';
import 'sign_in.dart';

/// A browser cannot run the node, so there is nothing to sign in to.
SignInPort signInPort() => throw UnsupportedError('Sign in from the app.');

DevicesPort? devicesPort(Core core) => null;
