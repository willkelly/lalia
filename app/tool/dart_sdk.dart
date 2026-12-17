import 'dart:io';

// Resolve through SDK launchers (including the Guix shell wrapper).
void main() =>
    stdout.writeln(File(Platform.resolvedExecutable).parent.parent.path);
