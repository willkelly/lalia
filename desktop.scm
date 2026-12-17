(use-modules (guix gexp) (guix profiles))
(include "tool/linux-runtime.scm")

;; Use with -m manifest.scm and tool/linux-build. Before configuring CMake:
;;   export CPLUS_INCLUDE_PATH="$GUIX_ENVIRONMENT/include"
;;   export LDFLAGS="$(pkg-config --libs gtk+-3.0 epoxy fontconfig)"
;; Keep Linux headers but let Clang use its own matching libstdc++ headers.
;; Explicit -L/-l pairs let Guix's linker record the engine's runtime paths.
;; GTK's libtiff dependency needs liblzma.pc from xz.
(manifest-add
 (specifications->manifest
  '("cmake" "ninja" "clang-toolchain" "xz"
    "bash" "coreutils" "findutils" "grep" "sed" "which" "git" "unzip"
    "nss-certs" "curl" "util-linux" "patchelf" "python"
    "python-cbor2" "python-pynacl" "python-cryptography"))
 (cons* (manifest-entry (name "gst-plugins-good") (version good-version)
                        (item player-plugins))
        (package->manifest-entry desktop-mesa "bin")
        ;; The server, monitor and autospawn control are test tools only.
        ;; The runner links the client-only voice-pulse below.
        (manifest-entry
         (name "pulse-test-tools") (version (package-version pulse-base))
         (item (file-union "pulse-test-tools"
                           `(("bin/pulseaudio" ,(file-append pulseaudio "/bin/pulseaudio"))
                             ("bin/pactl" ,(file-append pulseaudio "/bin/pactl"))
                             ("bin/parec" ,(file-append pulseaudio "/bin/parec"))))))
        (map package->manifest-entry
             (cons* voice-apm voice-abseil voice-opus voice-pulse desktop-gtk desktop-gst))))
