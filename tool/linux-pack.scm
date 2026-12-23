;; Pack the installed Flutter tree from tool/linux-build.
(use-modules (gnu compression)
             (gnu packages base)
             (gnu packages commencement)
             (gnu packages elf)
             (gnu packages ibus)
             (gnu packages shells)
             (guix build gremlin)
             (guix build utils)
             (guix gexp)
             (guix profiles)
             (guix scripts pack)
             (guix store)
             (ice-9 regex)
             (ice-9 textual-ports)
             (srfi srfi-1))

(include "linux-runtime.scm")

;; The desktop runs its own IBus daemon. Keep the GTK client, its library,
;; dictionaries, translations and notices without the Python setup tools.
(define ibus-client (client-only ibus-minimal))
(define desktop-ibus
  (computed-file (package-full-name (effective-package ibus-client) "-")
    (with-imported-modules (source-module-closure '((guix build graft)))
      #~(begin
          (use-modules (guix build graft) (guix build utils))
          (rewrite-directory #$ibus-client #$output (list (cons #$ibus-client #$output)))
          (chdir #$output)
          (for-each
           (lambda (file)
             (unless (or (string-prefix? "./lib/libibus-1.0.so" file)
                         (string-suffix? "/im-ibus.so" file)
                         (string-prefix? "./share/doc/" file)
                         (string-prefix? "./share/locale/" file)
                         (string-prefix? "./share/ibus/dicts/" file))
               (delete-file file)))
           (find-files "." (lambda (file st) (not (eq? 'directory (stat:type st))))
                       #:stat lstat))))))

(define bundle
  (canonicalize-path (or (getenv "LALIA_BUNDLE")
                         (error "Set LALIA_BUNDLE to the Linux bundle directory"))))

;; Refuse before local-file can put the asset tree in the shared store.
(when (or (file-exists? (string-append bundle "/data/flutter_assets/typefaces.pack"))
          (file-exists? (string-append bundle "/data/flutter_assets/private-fonts")))
  (error "Private font builds cannot enter the Guix store"))

(define drivers '("lalia-core" "lalia-peer"))
(define files (append drivers '("lalia" "lib" "data")))

(define (path name)
  (let ((file (string-append bundle "/" name)))
    (when (eq? 'symlink (stat:type (lstat file)))
      (error "Unexpected bundle symlink" file))
    file))

(define (source name)
  (local-file (path name) #:recursive? #t))

(define (binary-contents file)
  (call-with-input-file file
    (lambda (port)
      (set-port-encoding! port "ISO-8859-1")
      (get-string-all port))))

;; Debug has no AOT library. Profile does, but only release has a product
;; snapshot (the Dart snapshot version hash followed by its build flags).
(unless (and (file-exists? (string-append bundle "/lib/libapp.so"))
             (elf-file? (path "lib/libapp.so"))
             (not (file-exists?
                   (string-append bundle "/data/flutter_assets/kernel_blob.bin")))
             (let* ((aot (binary-contents (path "lib/libapp.so")))
                    (flags (string-contains aot "product ")))
               (and flags (>= flags 32)
                    (string-match "^[0-9a-f]{32}$"
                                  (substring aot (- flags 32) flags)))))
  (error "Expected a Flutter release bundle from tool/linux-build" bundle))

;; The checked drivers already have their final RUNPATH. Declare the
;; libraries as inputs without rewriting either executable after testing.
(define driver-path
  (delete-duplicates
   (map (compose dirname canonicalize-path)
        (append-map (compose file-needed/recursive path) drivers))))

;; Guix only scans for references to declared inputs. Include the store
;; items named by the runner and plugins, including glibc for the loader.
(define app-path
  (append-map (lambda (file) (filter store-path? (or (file-runpath file) '())))
              (cons (path "lalia") (filter elf-file? (find-files (path "lib"))))))

(define runner-strings
  (string-split (binary-contents (path "lalia")) #\nul))

;; The runner dlopens these modules by absolute path. They need not appear
;; in any ELF dependency or RUNPATH (notably gst-plugins-good and libav).
;; Check the actual NUL-terminated LALIA_GST_PLUGINS list, independently
;; of the environment used to pack the bundle.
(define modules
  (let ((lists (filter (lambda (s)
                         (and (store-path? s)
                              (string-contains s "/lib/gstreamer-1.0/libgst")
                              (string-suffix? ".so" s)))
                       runner-strings)))
    (unless (= (length lists) 1)
      (error "Expected one embedded GStreamer module list" lists))
    (string-split (car lists) #\:)))

(for-each (lambda (required)
            (unless (member required (map basename modules))
              (error "Bundle missing required playback module" required)))
          (cons "libgstlibav.so" good-modules))

(for-each (lambda (file)
            (unless (and (store-path? file) (file-exists? file) (elf-file? file))
              (error "Missing GStreamer module" file)))
          modules)

(define runtime
  (delete-duplicates (map direct-store-path (append driver-path app-path modules))))

;; guix pack expands the hard links in glibc-locales to nearly a GiB.
;; Include Guix's small UTF-8 set plus the locales targeted by im-ibus.
(define locales
  (make-glibc-utf8-locales glibc
    #:locales '("C" "de_DE" "el_GR" "en_US" "fr_FR" "tr_TR"
                "ja_JP" "ko_KR" "zh_CN" "zh_HK" "zh_SG" "zh_TW")))

;; The pinned Fontconfig already names DejaVu in fonts.conf. GTK ships
;; a pixbuf cache including librsvg, but needs an input method cache for
;; the modules we ship. The host supplies the running IBus daemon.
(define immodules
  (computed-file "immodules.cache"
    (with-imported-modules '((guix build utils))
      #~(begin
          (use-modules (guix build utils) (ice-9 popen) (ice-9 textual-ports))
          (define dir "/lib/gtk-3.0/3.0.0/immodules")
          (define query
            ;; The cache header records argv[0]. An absolute path here
            ;; would include GTK's tools and demo applications in the pack.
            (with-directory-excursion (string-append #$desktop-gtk:bin "/bin")
              (apply open-pipe* OPEN_READ "./gtk-query-immodules-3.0"
                     (string-append #$desktop-ibus dir "/im-ibus.so")
                     (find-files (string-append #$desktop-gtk dir) "\\.so$"))))
          (define cache (get-string-all query))
          (unless (and (zero? (close-pipe query))
                       (string-contains cache "\"ibus\"")
                       (string-contains cache "\"wayland\""))
            (error "Failed to register GTK input methods"))
          (with-output-to-file #$output (lambda () (display cache)))))))

;; Generate each save and override together. Check the actual runner,
;; which may have been built from another checkout.
(define pixbuf-cache
  (file-append desktop-gtk "/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache"))

(define overrides
  (list (cons "GUIX_GTK3_IM_MODULE_FILE" immodules)
        (cons "GTK_IM_MODULE_FILE" immodules)
        (cons "GDK_PIXBUF_MODULE_FILE" pixbuf-cache)
        (cons "GUIX_LOCPATH"
              #~(string-append "${GUIX_LOCPATH:+$GUIX_LOCPATH:}" #$locales "/lib/locale"))
        ;; Use the desktop's icon theme, falling back to GTK's built-in
        ;; resources for the header bar and file chooser.
        (cons "XDG_DATA_DIRS"
              #~(string-append "${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:"
                               #$desktop-gtk "/share:" #$(client-only gsettings-desktop-schemas) "/share:"
                               #$(client-only shared-mime-info) "/share:" #$output "/share"))))

;; The static wrapper saves these before Guix can mask the host store.
(define trust-keys '("SSL_CERT_FILE" "SSL_CERT_DIR"))
(define keys (append (map car overrides) trust-keys))
(unless (member (string-join keys ":") runner-strings)
  (error "Runner launch keys do not match pack overrides" keys))

(define installed
  (computed-file "lalia"
    (with-imported-modules '((guix build utils))
      #~(begin
          (use-modules (guix build utils) (ice-9 popen) (ice-9 rdelim))
          (use-modules (srfi srfi-1))
          (define patchelf #$(file-append patchelf "/bin/patchelf"))
          (define bin (string-append #$output "/bin"))
          (unless (and (member #$desktop-gtk '#$runtime)
                       (member #$voice-apm '#$runtime)
                       (member #$voice-abseil '#$runtime)
                       (member #$voice-opus '#$runtime)
                       (member #$voice-pulse '#$runtime)
                       (lset= string=? '#$(map direct-store-path modules)
                                       '#$(cons player-plugins desktop-gst)))
            (error "Rebuild the Linux bundle with this desktop.scm"))
          (unless (file-exists? #$pixbuf-cache)
            (error "Missing GTK image loader cache" #$pixbuf-cache))
          (let ((backends (map basename
                               (find-files #$(file-append desktop-gtk
                                                         "/lib/gtk-3.0/3.0.0/printbackends")
                                           "\\.so$"))))
            (unless (lset= string=? backends
                           '("libprintbackend-file.so" "libprintbackend-lpr.so"))
              (error "Unexpected GTK print backends" backends)))
          (for-each (lambda (item)
                      (when (string-suffix? "-profile" item)
                        (error "Unexpected build profile dependency" item))
                      (unless (file-exists? item) (error "Missing runtime" item)))
                    '#$runtime)
          (mkdir-p bin)
          ;; Keep GTK's resource directories discoverable in the fallback
          ;; theme, with our own places icons when the desktop supplies none.
          (mkdir-p (string-append #$output "/share/icons"))
          (copy-recursively #$(local-file "linux-icons" #:recursive? #t)
                            (string-append #$output "/share/icons/hicolor"))
          (chdir bin)
          (for-each (lambda (src name)
                      (unless (copy-recursively src name)
                        (error "Cannot copy bundle component" name)))
                    '#$(map source files) '#$files)
          ;; Fail in the sandbox if a loader or library escaped the closure.
          (for-each (lambda (program)
                      (let* ((port (open-pipe* OPEN_READ patchelf
                                               "--print-interpreter" program))
                             (loader (read-line port)))
                        (unless (zero? (close-pipe port))
                          (error "No ELF interpreter" program))
                        (invoke loader "--list" (string-append "./" program))))
                    (cons "lalia" '#$drivers))
          ;; Save the host values (including unset vs empty) for GIO's
          ;; external launch context before loading our own GTK modules.
          (with-output-to-file "../launch"
            (lambda ()
              (display (string-append "#!" #$dash "/bin/dash\n"))
              (for-each
               (lambda (key value)
                 (format #t "unset LALIA_HOST_~a~%" key)
                 (format #t "if [ \"${~a+x}\" ]; then export LALIA_HOST_~a=\"$~a\"; fi~%"
                         key key key)
                 (format #t "export ~a=\"~a\"~%" key value))
               '#$(map car overrides) (list #$@(map cdr overrides)))
              (display "export LALIA_PACKED=1\n")
              (format #t "exec \"~a/lalia\" \"$@\"~%" bin)))
          (chmod "../launch" #o555)))))

;; Check the complete closure, including indirect dependencies of GTK
;; modules. Expose only the three entry points to the Guix wrappers.
(define lalia
  (computed-file "lalia-launchers"
    #~(begin
        (use-modules (ice-9 regex))
        (use-modules (srfi srfi-1))
        (let ((closure (call-with-input-file #$(references-file installed) read)))
          (for-each (lambda (item)
                      (when (and (string-match "^[a-z0-9]+-mesa-[0-9]" (basename item))
                                 (not (string=? item #$(client-only mesa))))
                        (error "Expected Mesa built without AMD VPE" item))
                      (when (or (string-match "-(cups|libcups|ghostscript|jack2?|bdb|fftwf)-"
                                              (basename item))
                                (file-exists? (string-append item "/lib/libcups.so.2"))
                                (string-match "-(avahi|bluez|sbc|tdb)-" (basename item))
                                (file-exists? (string-append item "/bin/pulseaudio"))
                                (file-exists? (string-append item "/lib/pulseaudio/modules"))
                                (string-match "-(libbluray|libaacs|libbdplus|libudfread|openjdk)-"
                                              (basename item))
                                (string-match "-(cdparanoia|libcdio|libvisual|libx264|x265|xvid|vidstab|twolame)-"
                                              (basename item))
                                (string-match "-(rav1e|svt-av1|libaom)-"
                                              (basename item))
                                (string-match "-(libcaca|libgme|libwebp|openal|sdl2|ftgl|glu|freeglut|imlib2)-"
                                              (basename item))
                                (string-match "-(gnome-backgrounds|adwaita-icon-theme|hicolor-icon-theme)-"
                                              (basename item))
                                (string-match "-(elogind|kexec-tools|libgc)-"
                                              (basename item))
                                (string-match "^[a-z0-9]+-(python|rust)-" (basename item))
                                (file-exists? (string-append item "/bin/gtk-query-immodules-3.0"))
                                (file-exists? (string-append item "/lib/libVkLayer_MESA_overlay.so"))
                                (file-exists? (string-append item "/share/vulkan/explicit_layer.d/VkLayer_MESA_overlay.json"))
                                (and (string-match "^[a-z0-9]+-gcc-" (basename item))
                                     (not (string-suffix? "-lib" item)))
                                (any (lambda (plugin)
                                       (file-exists?
                                        (string-append item "/lib/gstreamer-1.0/" plugin)))
                                     '("libgstrtp.so" "libgstjack.so"
                                       "libgstcdparanoia.so" "libgstlibvisual.so")))
                        (error "Unexpected Linux runtime dependency" item)))
                    closure)
          (for-each (lambda (pattern)
                      (unless (any (lambda (item) (string-match pattern (basename item)))
                                   closure)
                        (error "Missing Linux runtime dependency" pattern)))
                    '("-ffmpeg-[0-9]" "-gst-libav-[0-9]" "-pulseaudio-[0-9]" "-font-dejavu-")))
        (mkdir #$output)
        (mkdir (string-append #$output "/bin"))
        (chdir (string-append #$output "/bin"))
        (symlink (string-append #$installed "/launch") "lalia")
        (for-each (lambda (driver)
                    (symlink (string-append #$installed "/bin/" driver) driver))
                  '#$drivers))))

;; Use the same wrapped-manifest as guix pack -RR. Extend the pinned
;; launcher before compilation, while it can still see the host store.
;; Use only the supported engines (user namespaces and PRoot). The
;; optional fakechroot engine would also build and link an audit module.
(define launcher-compiler
  (program-file "compile-launcher"
    (with-imported-modules '((guix build utils))
      #~(begin
          (use-modules (guix build utils))
          (let ((calls 0) (saves 0))
            (substitute* "run.c"
              (("^static const struct engine \\*" line)
               (string-append "#include \"" #$(local-file "linux-trust.h") "\"\n" line))
              (("^  if \\(strcmp \\(store, original_store\\)" line)
               (set! saves (+ 1 saves))
               (string-append
                (string-concatenate
                 (map (lambda (key)
                        (format #f "  save_host_variable (\"~a\", \"LALIA_HOST_~a\");\n" key key))
                      '#$trust-keys))
                line))
              (("^      engine->exec \\(store, argc, argv\\);" line)
               (set! calls (+ 1 calls))
               (string-append "      preserve_host_trust ();\n" line)))
            (unless (= calls saves 1)
              (error "Unexpected Guix relocation launcher")))
          (setenv "PATH" (string-append #$gcc-toolchain "/bin"))
          (setenv "C_INCLUDE_PATH" (string-append #$gcc-toolchain "/include"))
          (setenv "LIBRARY_PATH" (string-append #$gcc-toolchain "/lib:"
                                                #$gcc-toolchain:static "/lib"))
          (apply invoke "gcc" "-s" (cdr (command-line)))))))

;; guix pack only makes profile links relative when it adds its own
;; wrappers. Build the same tarball directly, with our wrappers and a
;; relative profile/bin link that works before the store is mounted.
(lambda ()
  (self-contained-tarball
   "lalia-tarball-pack"
   (profile
    (content
     (wrapped-manifest
      (manifest (list (manifest-entry (name "lalia") (version "local") (item lalia))))
      launcher-compiler #:proot? #t #:fakechroot? #f))
    (relative-symlinks? #t)
    (locales? #t))
   #:compressor (lookup-compressor "gzip")
   #:symlinks '(("/bin" -> "bin"))))
