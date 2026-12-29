(use-modules (gnu packages linux) (guix gexp) (guix profiles))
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
        (manifest-entry (name "lalia-noise-model") (version "3")
                        (item noise-model))
        (package->manifest-entry desktop-mesa "bin")
        (package->manifest-entry subtitle-breaks)
        ;; Link to gst-libav's FFmpeg. Keep its programs out of the way
        ;; of the encoder-equipped ffmpeg used to make test films.
        (manifest-entry
         (name "player-ffmpeg") (version (package-version player-ffmpeg))
         (item (file-union "player-ffmpeg"
                           `(("lib/pkgconfig/libavcodec.pc"
                              ,(file-append player-ffmpeg "/lib/pkgconfig/libavcodec.pc"))
                             ("lib/pkgconfig/libavutil.pc"
                              ,(file-append player-ffmpeg "/lib/pkgconfig/libavutil.pc"))
                             ("lib/pkgconfig/libswresample.pc"
                              ,(file-append player-ffmpeg "/lib/pkgconfig/libswresample.pc"))))))
        ;; The servers, monitor and autospawn control are test tools only.
        ;; The runner links the client-only voice-pulse below.
        (manifest-entry
         (name "pulse-test-tools") (version (package-version pulse-base))
         (item (file-union "pulse-test-tools"
                           `(("bin/pulseaudio" ,(file-append pulseaudio "/bin/pulseaudio"))
                             ("bin/pactl" ,(file-append pulseaudio "/bin/pactl"))
                             ("bin/parec" ,(file-append pulseaudio "/bin/parec"))))))
        (manifest-entry
         (name "pipewire-test-tools") (version (package-version pipewire))
         (item (file-union "pipewire-test-tools"
                           `(("bin/pipewire" ,(file-append pipewire "/bin/pipewire"))
                             ("bin/pipewire-pulse" ,(file-append pipewire "/bin/pipewire-pulse"))
                             ("bin/wireplumber" ,(file-append wireplumber "/bin/wireplumber"))))))
        ;; Only lalia-share links this library, never the app. Its programs
        ;; stay out of the shell, because the tests start those above.
        (manifest-entry
         (name "pipewire-library") (version (package-version pipewire))
         (item (file-union "pipewire-library"
                           `(("lib/pkgconfig/libpipewire-0.3.pc"
                              ,(file-append pipewire "/lib/pkgconfig/libpipewire-0.3.pc"))
                             ("lib/pkgconfig/libspa-0.2.pc"
                              ,(file-append pipewire "/lib/pkgconfig/libspa-0.2.pc"))))))
        (map package->manifest-entry
             (cons* voice-apm voice-abseil voice-rnnoise voice-opus voice-pulse player-tempo desktop-gtk desktop-gst))))
