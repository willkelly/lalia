/// A browser has no access to the device's paths.
Future<bool> destinationExists(String path) async => false;

Future<String?> downloadPath(String? selected, String filename) async => null;

String displayPath(String path) => path;
