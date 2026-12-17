;; Build with the channel in channels.scm: guix build -f tool/sqlcipher.scm
;; Keep this provider distinct from libsqlite3 in the desktop closure.
(use-modules (gnu packages compression)
             (gnu packages tcl)
             (gnu packages tls)
             (guix build-system gnu)
             (guix download)
             (guix gexp)
             ((guix licenses) #:prefix license:)
             (guix modules)
             (guix packages))

;; As for the player plugins in linux-runtime.scm, rewrite self-references
;; so the full package stays a build input, not a runtime dependency.
;; The replacement name must have the same length as "openssl".
(define provider (or (package-replacement openssl) openssl))
(define crypto-only
  (computed-file (string-append "crypto3-" (package-version provider))
    (with-imported-modules (source-module-closure '((guix build graft)))
      #~(begin
          (use-modules (guix build graft) (guix build utils))
          (install-file (string-append #$provider "/lib/libcrypto.so.3") "stage/lib")
          (install-file (string-append #$provider "/share/doc/openssl-"
                                       #$(package-version provider) "/LICENSE.txt")
                        "stage/share/doc/openssl")
          (rewrite-directory "stage" #$output (list (cons #$provider #$output)))))))

(define sqlcipher-community
  (package
    (name "sqlcipher")
    (version "4.22.0")
    (source
     (origin
       (method url-fetch)
       (uri (string-append "https://codeload.github.com/sqlcipher/sqlcipher/"
                           "tar.gz/refs/tags/v" version))
       (file-name (string-append name "-" version ".tar.gz"))
       (sha256
        (base32 "12bhh3cz8fvcmwf03zl0lydjgdnf9dbbxva9xbxrazrb6l0gldys"))))
    (build-system gnu-build-system)
    (native-inputs (list tcl zlib))
    (arguments
     (list
      #:phases
      #~(modify-phases %standard-phases
          (replace 'configure
            (lambda _
              (invoke "./configure" (string-append "--prefix=" #$output)
                      (string-append "--with-tcl=" #$tcl "/lib")
                      "--with-tempstore=always" "--enable-fts5"
                      "--disable-readline" "--disable-load-extension"
                      (string-append "CFLAGS=-O2 -I" #$provider "/include"
                                     " -DSQLITE_HAS_CODEC"
                                     " -DSQLITE_EXTRA_INIT=sqlcipher_extra_init"
                                     " -DSQLITE_EXTRA_SHUTDOWN=sqlcipher_extra_shutdown")
                      (string-append "LDFLAGS=-L" #$crypto-only "/lib"
                                     " -Wl,-rpath," #$crypto-only "/lib"
                                     " -l:libcrypto.so.3"))))
          (replace 'build
            (lambda _
              (invoke "make" "libsqlcipher.so.4"
                      "libsqlite3.DLL=libsqlcipher.so.4"
                      "LDFLAGS.libsqlite3.soname=-Wl,-soname,libsqlcipher.so.4"
                      "LDFLAGS.zlib="
                      "OPTS=-DSQLCIPHER_OMIT_LOG")))
          (replace 'check
            (lambda* (#:key tests? #:allow-other-keys)
              (when tests?
                ;; Upstream's SQLCipher suite uses its own instrumented
                ;; amalgamation, including the log API. Never install it.
                (invoke "make" "testfixture" "OPTS=-DSQLCIPHER_TEST")
                (invoke "./testfixture" "test/sqlcipher.test"))))
          (replace 'install
            (lambda _
              (use-modules (ice-9 rdelim))
              (let ((doc (string-append #$output "/share/doc/sqlcipher-" #$version))
                    (lib (string-append #$output "/lib"))
                    (include (string-append #$output "/include/sqlcipher")))
                (install-file "LICENSE.md" doc)
                (call-with-input-file "src/sqlite.h.in"
                  (lambda (header)
                    (with-output-to-file (string-append doc "/LICENSE.sqlite")
                      (lambda ()
                        (do ((i 0 (+ i 1))) ((= i 10))
                          (display (read-line header 'concat)))))))
                (install-file "libsqlcipher.so.4" lib)
                (symlink "libsqlcipher.so.4" (string-append lib "/libsqlcipher.so"))
                (install-file "sqlite3.h" include)
                (install-file "sqlite3ext.h" include)
                (rename-file "sqlite3.pc" "sqlcipher.pc")
                (substitute* "sqlcipher.pc"
                  (("Name: SQLite") "Name: SQLCipher")
                  (("Version: .*") (string-append "Version: " #$version "\n"))
                  (("-lsqlite3") "-lsqlcipher")
                  (("-I\\$\\{includedir\\}") "-I${includedir}/sqlcipher -DSQLITE_HAS_CODEC"))
                (install-file "sqlcipher.pc" (string-append lib "/pkgconfig"))))))))
    (home-page "https://www.zetetic.net/sqlcipher/")
    (synopsis "Encrypted SQLite with FTS5 for Lalia")
    (description "SQLCipher Community encrypts SQLite database pages and WAL
page payloads.  This build uses OpenSSL and in-memory temporary storage.")
    (license (list license:public-domain license:bsd-3))))

sqlcipher-community
