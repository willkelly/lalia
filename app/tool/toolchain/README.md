# Toolchain shims for the Linux build under Guix

Flutter finds the C toolchain for packages with build hooks (here
`hegeltest`) by resolving `clang++` on `PATH` through its symbolic links
and expecting `clang`, `ar` and `ld` in that same directory.  Guix keeps
each of those in its own store directory, so the lookup fails with
"Failed to find any of [ld.lld, ld]".

These four scripts are regular files that live together and hand over to
the tools of the current Guix shell.  Put this directory first on `PATH`
for `flutter build linux` and `flutter test -d linux`; `tool/linux-test`
does.
