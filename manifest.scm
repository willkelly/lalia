(use-modules (guix profiles))
(include "tool/sqlcipher.scm")

(manifest-add
 (specifications->manifest
  '("rust" "rust:cargo" "rust:tools" "gcc-toolchain" "pkg-config"))
 (list (package->manifest-entry sqlcipher-community)))
