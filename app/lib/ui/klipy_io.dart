import 'dart:io';

import 'package:http/http.dart' as http;
import 'package:http/io_client.dart';

import '../core/trust_roots_io.dart';

String? get klipyKey => Platform.environment['KLIPY_API_KEY'];

http.Client klipyClient() {
  final client = windowsHttpClient();
  return client == null ? http.Client() : IOClient(client);
}
