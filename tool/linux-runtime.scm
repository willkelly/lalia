;; Both manifests must use the same grafts, including the transitive
;; GTK dependencies of IBus and the player.
(use-modules (gnu packages audio)
             ((gnu packages base) #:select (tar))
             ((gnu packages compression) #:select (gzip))
             (gnu packages cpp)
             (gnu packages freedesktop)
             (gnu packages gl)
             (gnu packages gnome)
             (gnu packages gstreamer)
             (gnu packages gtk)
             (gnu packages pulseaudio)
             (gnu packages video)
             (gnu packages xiph)
             (gnu packages xml)
             (gnu packages xorg)
             (guix base16)
             (guix build-system gnu)
             (guix build-system meson)
             (guix download)
             ((guix licenses) #:prefix license:)
             (guix modules)
             (guix packages)
             (guix utils))

;; A channel update may carry a security fix as a replacement rather
;; than a revision of the original package. Never graft over that fix
;; with a variant of the original source.
(define (effective-package p)
  (or (package-replacement p) p))

(define (runtime-variant upstream variant)
  (let ((fixed (effective-package upstream)))
    (unless (and (equal? (package-source fixed) (package-source variant))
                 (string=? (package-version fixed) (package-version variant)))
      (error "Runtime variant does not match the current Guix source"
             fixed variant))
    (list (cons upstream variant) (cons fixed variant))))

;; Only the optional harfbuzz-icu binding uses the system ICU. Keep
;; HarfBuzz's built-in Unicode data and the GLib and Graphite bindings.
(define shaping-base (effective-package harfbuzz))
(define desktop-shaping
  (package
    (inherit shaping-base)
    (propagated-inputs (modify-inputs (package-propagated-inputs shaping-base)
                         (delete "icu4c")))
    (arguments
     (substitute-keyword-arguments (package-arguments shaping-base)
       ((#:configure-flags flags) #~(cons "-Dicu=disabled" #$flags))))))

;; Only GTK's CUPS print module needs libcups and colord. Keep the
;; native file and lpr backends without loading a print service.
;; Lalia selects local paths, not accounts in the cloud provider sidebar.
(define gtk-base (effective-package gtk+))
(define gtk-icons (local-file "gtk-icons.py"))
(define gtk-local-print
  (package
    (inherit gtk-base)
    (inputs (modify-inputs (package-inputs gtk-base)
              (delete "cups" "colord-minimal")))
    (propagated-inputs (modify-inputs (package-propagated-inputs gtk-base)
                         (delete "libcloudproviders-minimal")))
    (native-inputs (modify-inputs (package-native-inputs gtk-base)
                     (replace "xorg-server" xorg-server)))
    (arguments
     (substitute-keyword-arguments (package-arguments gtk-base)
       ((#:configure-flags flags)
        #~(cons* "-Dprint_backends=file,lpr" "-Dcolord=no" "-Dcloudproviders=false"
                 (delete "-Dcloudproviders=true" (delete "-Dcolord=yes" #$flags))))
       ((#:phases phases)
        #~(modify-phases #$phases
            (add-after 'unpack 'replace-fallback-icons
              (lambda _
                (invoke "python3" #$gtk-icons)))))))))

;; The stock Abseil output installs GoogleTest helpers alongside the
;; production libraries. Build just the shared libraries for voice.
(define abseil-base (effective-package abseil-cpp))
(define voice-abseil
  (package
    (inherit abseil-base)
    (native-inputs (modify-inputs (package-native-inputs abseil-base)
                     (delete "googletest")))
    (arguments
     (substitute-keyword-arguments (package-arguments abseil-base)
       ((#:tests? _ #t) #f)
       ((#:configure-flags flags)
        #~(cons "-DABSL_BUILD_TESTING=OFF"
                (delete "-DCMAKE_EXE_LINKER_FLAGS=-lgtest -lpthread -lgmock"
                        (delete "-DABSL_BUILD_TESTING=ON" #$flags))))))))

;; Keep libstdc++ assertions, but not a runtime reference to the compiler
;; through __FILE__ in their diagnostics.
(define apm-base (effective-package webrtc-audio-processing))
(define voice-apm
  (package
    (inherit apm-base)
    (propagated-inputs (modify-inputs (package-propagated-inputs apm-base)
                         (replace "abseil-cpp" voice-abseil)))
    (arguments
     (substitute-keyword-arguments (package-arguments apm-base)
       ((#:phases phases #~%standard-phases)
        #~(modify-phases #$phases
            (add-before 'configure 'map-compiler-path
              (lambda _
                (setenv "CXXFLAGS"
                        (string-append (or (getenv "CXXFLAGS") "")
                                       " -ffile-prefix-map="
                                       (dirname (dirname (canonicalize-path (which "g++"))))
                                       "=gcc"))))
            (add-after 'unpack 'add-echo-factory
              (lambda _
                (invoke "sh" #$(local-file "echo-factory.sh") "."
                        #$(local-file "../backend/voice" "voice-echo-factory"
                                      #:recursive? #t
                                      #:select?
                                      (lambda (file stat)
                                        (or (string-suffix? "/echo_factory.cc" file)
                                            (string-suffix? "/echo_factory.h" file)))))))))))))

;; GStreamer's pulsesink uses PA_CONTEXT_NOAUTOSPAWN. The desktop runs
;; the server; the private null sink in the playback gate is test-only.
(define pulse-base (effective-package pulseaudio))
(define playback-pulse
  (package
    (inherit pulse-base)
    (inputs
     (modify-inputs (package-inputs pulse-base)
       (delete "alsa-lib" "bluez" "sbc" "speexdsp" "jack" "libltdl" "fftwf"
               "avahi" "webrtc-audio-processing" "libice" "libsm" "libxtst" "elogind" "eudev")
       ;; Keep X11 server discovery without relying on libXtst to bring Xlib.
       (prepend libx11)))
    (propagated-inputs '())
    ;; The offline runtime build omits the upstream Check suite and
    ;; documentation tools. Exercise the playback path in the release gate.
    (native-inputs
     (modify-inputs (package-native-inputs pulse-base)
       (delete "check" "doxygen" "perl-xml-parser")))
    (arguments
     (substitute-keyword-arguments (package-arguments pulse-base)
       ((#:configure-flags flags)
        #~(cons* "-Ddaemon=false" "-Dx11=enabled" "-Dtests=false" "-Ddoxygen=false"
                 "-Dman=false" "-Dbashcompletiondir=no" "-Dzshcompletiondir=no" #$flags))
       ((#:phases phases)
        #~(modify-phases #$phases
            (add-after 'install 'remove-client-tools
              (lambda _
                (delete-file-recursively (string-append #$output "/bin"))))))))))

;; Films keep their pitch at another speed. The player needs only the
;; library, with its own Fourier transform and resampler, which are also
;; its defaults: so it brings no other library. The command and the plugins
;; for other programs would bring libsndfile with all its formats. A debug
;; build would measure its own time while it plays.
(define tempo-base (effective-package rubberband))
(define tempo-library
  (package
    (inherit tempo-base)
    (inputs '())
    (propagated-inputs '())
    (arguments
     (substitute-keyword-arguments (package-arguments tempo-base)
       ((#:build-type _ #f) "release")
       ((#:configure-flags _ #~'())
        #~(list "-Dfft=builtin" "-Dresampler=builtin" "-Ddefault_library=shared"
                "-Dcmdline=disabled" "-Dladspa=disabled" "-Dlv2=disabled"
                "-Dvamp=disabled" "-Djni=disabled" "-Dtests=disabled"))))))

;; Lalia loads neither the audio CD reader nor the visualizer. Remove
;; their inputs from the same base libraries used by good and libav.
(define gst-base (effective-package gst-plugins-base))
(define playback-base
  (package
    (inherit gst-base)
    ;; Use the same Xvfb as the native playback gate for upstream tests.
    (native-inputs (modify-inputs (package-native-inputs gst-base)
                     (replace "xorg-server" xorg-server)))
    (inputs (modify-inputs (package-inputs gst-base)
              (delete "cdparanoia" "libvisual")))))

(define subtitle-breaks
  (package
    (name "libunibreak")
    (version "8.0.1")
    (home-page "https://github.com/adah1972/libunibreak")
    (source (origin
              (method url-fetch)
              (uri (string-append home-page "/releases/download/libunibreak_8_0_1/"
                                  "libunibreak-" version ".tar.gz"))
              (sha256
               (base16-string->bytevector
                "ac0dcc96c395bc86ff7f86f6b91d8b45bc8c39db775f3f1e73f947a11520737b"))))
    (build-system gnu-build-system)
    (arguments
     ;; check-am and its recursive make write the same test objects.
     (list #:parallel-tests? #f
           #:configure-flags #~(list "--disable-shared" "--enable-static" "--with-pic")))
    (synopsis "Unicode line and word breaking")
    (description "Libunibreak finds places where a line of text can wrap.")
    (license license:zlib)))

;; Only the player renders subtitles. Keep FFmpeg's filter from bringing
;; another libass. Use the same static library and provider as player-libs.sh.
(define subtitle-library
  (package
    (inherit libass)
    (version "0.17.5")
    (source (origin
              (method url-fetch)
              (uri (string-append "https://github.com/libass/libass/releases/download/"
                                  version "/libass-" version ".tar.xz"))
              (sha256
               (base16-string->bytevector
                "2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc"))))
    (build-system meson-build-system)
    (inputs (modify-inputs (package-inputs libass)
              (delete "libunibreak")
              (prepend subtitle-breaks)))
    (arguments
     (list #:build-type "release"
           #:configure-flags
           #~(list "-Ddefault_library=static" "-Dauto_features=disabled"
                   "-Dfontconfig=enabled" "-Dasm=enabled"
                   "-Dlibunibreak=enabled")))))

;; FFmpeg's own H.264, HEVC, WebP and MPEG-4 Part 2 decoders do not need the
;; external encoders. Keep dav1d for AV1 and leave the encoder-equipped
;; fixture generator in the test shell. Neither optical input is used.
;; GStreamer selects the video container and handles output. Omit the
;; game music demuxer, ffplay, OpenAL capture and libcaca's text display.
;; The player supplies local files or appsrc bytes, never network URLs.
;; Select GPLv3 for the combination with Apache-2.0 shaderc.
(define ffmpeg-base (effective-package ffmpeg))
(define playback-ffmpeg
  (package
    (inherit ffmpeg-base)
    (inputs (modify-inputs (package-inputs ffmpeg-base)
              (delete "libass" "libbluray" "libcdio-paranoia" "libx264" "x265" "xvid"
                      "vidstab" "twolame" "rav1e" "svt-av1" "libaom"
                      "libcaca" "libgme" "libwebp" "openal" "sdl2" "gnutls" "srt")))
    (arguments
     (substitute-keyword-arguments (package-arguments ffmpeg-base)
       ((#:configure-flags flags)
        #~((@ (srfi srfi-1) fold)
           delete (cons* "--enable-version3" "--disable-sdl2" "--disable-network"
                         "--disable-gnutls" "--disable-libsrt" #$flags)
           '("--enable-libass" "--enable-libbluray" "--enable-libcdio" "--enable-libx264"
             "--enable-libx265" "--enable-libxvid" "--enable-libvidstab"
             "--enable-libtwolame" "--enable-librav1e" "--enable-libsvtav1"
             "--enable-libaom" "--enable-libcaca" "--enable-libgme"
             "--enable-libwebp" "--enable-openal" "--enable-gnutls" "--enable-libsrt")))))))

;; GDK reads desktop settings, and AT-SPI references the same schema
;; directory. Don't point the wallpaper defaults at a whole image set.
(define schemas-base (effective-package gsettings-desktop-schemas))
(define desktop-schemas
  (package
    (inherit schemas-base)
    (inputs (modify-inputs (package-inputs schemas-base) (delete "gnome-backgrounds")))
    (arguments
     (substitute-keyword-arguments (package-arguments schemas-base)
       ((#:phases phases)
        #~(modify-phases #$phases
            (replace 'patch-schemas
              (lambda _
                (substitute* (find-files "schemas" "\\.gschema\\.xml\\.in$")
                  (("file://@datadir@/backgrounds/gnome/[^']*") "")
                  (("'Source Code Pro 10'") "'Monospace 11'"))))))))))

;; Keep the generated MIME database. Its updater is a C++ program whose
;; RUNPATH also pulls the full compiler into every GdkPixbuf closure.
(define mime-base (effective-package shared-mime-info))
(define desktop-mime
  (package
    (inherit mime-base)
    (arguments
     (substitute-keyword-arguments (package-arguments mime-base)
       ((#:phases phases)
        #~(modify-phases #$phases
            (add-after 'install 'remove-updater
              (lambda _
                (delete-file (string-append #$output "/bin/update-mime-database"))))))))))

;; Wayland and librsvg use the C library. Graphene installs an extra
;; Python introspection test even with installed_tests=false.
(define xml-base (effective-package libxml2))
(define desktop-xml
  (package
    (inherit xml-base)
    (inputs (modify-inputs (package-inputs xml-base) (delete "python-minimal")))
    (arguments
     (substitute-keyword-arguments (package-arguments xml-base)
       ((#:configure-flags flags #~'()) #~(cons "--without-python" #$flags))))))

(define graphene-base (effective-package graphene))
(define desktop-graphene
  (package
    (inherit graphene-base)
    (arguments
     (substitute-keyword-arguments (package-arguments graphene-base)
       ((#:phases phases #~%standard-phases)
        #~(modify-phases #$phases
            (add-after 'install 'remove-installed-tests
              (lambda _
                (delete-file-recursively (string-append #$output "/libexec/installed-tests"))))))))))

;; Keep RadeonSI, RADV and device selection. Lalia uses software video
;; decoding. Some VPE inputs lack clear redistribution terms; remove
;; them before configuration, even on hosts without AMD hardware.
(define mesa-base (effective-package mesa))
(define mesa-no-vpe (local-file "mesa-no-vpe.patch"))
(define mesa-cache-list (local-file "mesa-cache-list.patch"))
(define desktop-mesa
  (package
    (inherit mesa-base)
    (arguments
     (substitute-keyword-arguments (package-arguments mesa-base)
       ((#:configure-flags flags)
        #~(cons "-Dvulkan-layers=device-select"
                (delete "-Dvulkan-layers=device-select,overlay" #$flags)))
       ((#:phases phases)
        #~(modify-phases #$phases
            (add-after 'unpack 'remove-vpe
              (lambda _
                (invoke "patch" "-p1" "--fuzz=0" "--input" #$mesa-no-vpe)
                (delete-file-recursively "src/amd/vpelib")))
            (add-after 'unpack 'check-cache-test-prerequisite
              (lambda _
                (invoke "patch" "-p1" "--fuzz=0" "--input" #$mesa-cache-list)))
            ;; To run the same test outside the Guix sandbox.
            ;; Only the build shell uses Mesa's separate tools output.
            (add-after 'split-outputs 'install-cache-test
              (lambda _
                (install-file "src/util/util_tests" (string-append #$output:bin "/bin"))))
            ;; The inherited phase also edits the now absent overlay.
            (replace 'set-layer-path-in-manifests
              (lambda _
                (substitute* (string-append #$output "/share/vulkan/implicit_layer.d/"
                                            "VkLayer_MESA_device_select.json")
                  (("\"libVkLayer_MESA_device_select\\.so\"")
                   (string-append "\"" #$output "/lib/libVkLayer_MESA_device_select.so\"")))))))))))

;; Map the entire graph once. Cutting traversal at PulseAudio gives
;; FFmpeg a second GTK. Index both original and replacement: the fixed
;; good and libav packages depend directly on the fixed gst-plugins-base.
(define variants
  (append (runtime-variant gtk+ gtk-local-print)
          (runtime-variant harfbuzz desktop-shaping)
          (runtime-variant mesa desktop-mesa)
          (runtime-variant pulseaudio playback-pulse)
          (runtime-variant gst-plugins-base playback-base)
          (runtime-variant ffmpeg playback-ffmpeg)
          (runtime-variant gsettings-desktop-schemas desktop-schemas)
          (runtime-variant shared-mime-info desktop-mime)
          (runtime-variant libxml2 desktop-xml)
          (runtime-variant graphene desktop-graphene)))

(define client-only
  (package-mapping
   (lambda (p)
     (let ((variant (assq-ref variants p)))
       (if variant (package (inherit p) (replacement variant)) p)))
   #:deep? #t))

(define desktop-gtk (client-only gtk+))
(define voice-opus (client-only opus))
;; The release brings its trained model along as source. It chooses the
;; fastest code for the processor when it starts.
(define voice-rnnoise
  (package
    (inherit rnnoise)
    (version "0.2")
    (source (origin
              (method url-fetch)
              (uri (string-append "https://github.com/xiph/rnnoise/releases/download/v"
                                  version "/rnnoise-" version ".tar.gz"))
              (sha256
               (base32 "0dqd3jqs5c18dmkkamawv21y7fj3zlpvhcgyvc44rwlz1fqf9z4h"))))
    (native-inputs '())
    (arguments
     (list #:configure-flags
           #~(list "--enable-x86-rtcd" "--disable-examples" "--disable-doc"
                   "--disable-static")))))
;; The model of the noise suppression that a person hears. MIT or Apache-2.0:
;; "all code and model weights", as the README of this commit says.
(define noise-model
  (computed-file "lalia-noise-model"
    (with-imported-modules '((guix build utils))
      #~(begin
          (use-modules (guix build utils))
          (let ((to (string-append #$output "/share/lalia/noise")))
            (setenv "PATH" (string-append #$tar "/bin:" #$gzip "/bin"))
            (mkdir-p to)
            (invoke "tar" "-xzf"
                    #$(origin
                        (method url-fetch)
                        (uri (string-append
                              "https://raw.githubusercontent.com/Rikorose/DeepFilterNet/"
                              "7b14b895fe7fc42cab72b4a4c1e49c982bd6404b"
                              "/models/DeepFilterNet3_ll_onnx.tar.gz"))
                        (sha256 (base32 "0fnga4r1wd1g4ahx90pj3rbml1ps9aw9gvw6d6vrpq50if7fb62r")))
                    "-C" to "--no-same-owner" "--transform=s|.*/||"
                    "--wildcards" "*.onnx"))))))
(define voice-pulse (client-only pulseaudio))
(define player-tempo (client-only tempo-library))
(define player-ffmpeg (client-only ffmpeg))
(define desktop-gst
  (map client-only (list gstreamer gst-plugins-base gst-libav subtitle-library)))

;; Keep only the gst-plugins-good modules used by app/linux/runner.
;; Use the grafted version for a same-length rewrite of share/locale
;; references, or the full output (including RTP) comes along too.
(define good (client-only gst-plugins-good))
(define good-version (package-version (effective-package good)))
(define good-modules
  '("libgstautodetect.so" "libgstpulseaudio.so" "libgstmatroska.so"
    "libgstisomp4.so" "libgstvpx.so" "libgstavi.so"
    "libgstaudioparsers.so"))
(define player-plugins
  (computed-file (string-append "gst-plugins-good-" good-version)
    (with-imported-modules (source-module-closure '((guix build graft)))
      #~(begin
          (use-modules (guix build graft) (guix build utils))
          (rewrite-directory #$good #$output (list (cons #$good #$output)))
          (chdir (string-append #$output "/lib/gstreamer-1.0"))
          (for-each (lambda (file)
                      (unless (member (basename file) '#$good-modules)
                        (delete-file file)))
                    (find-files "." "\\.so$"))))))
