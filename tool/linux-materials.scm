;; Inventory the builder's actual store objects for linux-materials.py.
;; The pack's .drv alone is insufficient: linux-pack.scm passes runtime
;; store paths as sources, cutting the edges to their derivations.
(use-modules (gnu packages)
             (guix base16)
             (guix derivations)
             ((guix licenses) #:select (license-name license?))
             (guix packages)
             (guix store)
             (ice-9 match)
             (json)
             (srfi srfi-1))

(include "sqlcipher.scm")

(define roots (cdr (command-line)))

;; Follow grafts to the actual compile inputs. An original crate elsewhere
;; in the closure (e.g. under rustc) is not evidence this library used it.
(define (report-crates component path)
  (define (inputs drv)
    (map derivation-input-path (derivation-inputs (read-derivation-from-file drv))))
  (define (crates drv)
    (filter (lambda (child)
              (let ((name (store-path-package-name child)))
                (and (string-prefix? "rust-" name) (string-contains name ".tar."))))
            (inputs drv)))
  (define (report drv repack)
    (match (derivation-outputs (read-derivation-from-file drv))
      ((("out" . output))
       (unless (and (eq? 'sha256 (derivation-output-hash-algo output))
                    (not (derivation-output-recursive? output)))
         (error "Expected a flat Rust archive" drv))
       (format #t "crate\t~a\t~a\t~a\t~a~%" component (derivation-output-path output)
               (bytevector->base16-string (derivation-output-hash output)) repack))))
  (match (filter (lambda (child)
                   (string=? (store-path-package-name child) (store-path-package-name path)))
                 (inputs path))
    ((original) (report-crates component original))
    (()
     (for-each
      (lambda (child)
        (if (fixed-output-derivation? (read-derivation-from-file child))
            (report child "-")
            (match (crates child)
              ((original) (report original (string-drop-right (store-path-package-name child) 4))))))
      (crates path)))))

;; License metadata lives on packages, not on derivations. Look for an
;; exact name/version, including replacements such as gst-libav/fixed.
;; The .drv name avoids output suffixes like "-lib". Treat these as hints:
;; a private variant can share the public package's name and version.
(define (license-hints drv)
  (define full (string-drop-right (store-path-package-name drv) 4))
  (define (matches package)
    (filter (lambda (p) (and p (string=? (package-full-name p "-") full)))
            (list package (package-replacement package))))
  (define (names package)
    (let ((terms (package-license package)))
      (map license-name (filter license? (if (list? terms) terms (list terms))))))
  (define candidates
    (append-map (lambda (i)
                  (if (and (char=? #\- (string-ref full i))
                           (char-numeric? (string-ref full (+ i 1))))
                      (append-map matches (find-packages-by-name (substring full 0 i)))
                      '()))
                (iota (- (string-length full) 1))))
  ;; The channel registry does not contain the local SQLCipher recipe or
  ;; the libcrypto-only projection of its OpenSSL input.
  (define local
    (cond ((string=? full (package-full-name sqlcipher-community "-"))
           (names sqlcipher-community))
          ((string=? full (computed-file-name crypto-only)) (names provider))
          (else '())))
  (list->vector (sort (delete-duplicates (append local (append-map names candidates))) string<?)))

(with-store store
  (define (deriver path)
    (match (valid-derivers store path)
      ((drv)
       (format #t "root\t~a\t~a~%" path drv)
       (format #t "licenses\t~a\t~a~%" path (scm->json-string (license-hints drv)))
       (let ((component (store-path-package-name path)))
         (when (file-exists? (string-append "tool/notice-supplements/guix/" component
                                            "/RUST-SOURCES.json"))
           (report-crates component drv)))
       drv)
      (other (error "Expected one live derivation; check builder store" path other))))

  (for-each
   (lambda (path)
     (cond
      ((derivation-path? path)
       (format #t "input\t~a~%" path)
       (let* ((drv (read-derivation-from-file path))
              (env (derivation-builder-environment-vars drv)))
         (when (fixed-output-derivation? drv)
           ;; Don't redistribute the bootstrap executables as "source".
           (format #t "~a\t~a\t~a~%"
                   (if (string-contains (or (assoc-ref env "url") "")
                                        "/guix/bootstrap/")
                       "bootstrap" "fixed")
                   path (derivation->output-path drv)))))
      ;; Exclude the runtime itself and the five local-file bundle inputs.
      ;; Keep the other plain store inputs: patches, builders, imported
      ;; modules, the Guix relocator's C source, etc.
      ((not (or (member path roots)
                (member (store-path-package-name path)
                        '("lib" "data" "lalia" "lalia-core" "lalia-peer"))))
       (format #t "input\t~a~%" path))))
   (requisites store (map deriver roots))))
