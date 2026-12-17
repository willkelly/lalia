;; Read the recipe copies without evaluating builders, importing anything
;; into the store, or needing the builder's Guix daemon.
(use-modules (gcrypt hash)
             (guix base16)
             (guix derivations)
             ((guix serialization) #:select (write-file))
             (guix store)
             (ice-9 match)
             (json)
             (rnrs io ports)
             (srfi srfi-1)
             (srfi srfi-11))

(define plan (cadr (command-line)))
(define directory (caddr (command-line)))
(define inventory (call-with-input-file plan json->scm))
(define recipes (make-hash-table))
(define roots (assoc-ref inventory "root"))
(define inputs (make-hash-table))

(define (report path drv output)
  (define file (derivation-output-path output))
  (define hash (derivation-output-hash output))
  (define tree? (derivation-output-recursive? output))
  (define env (derivation-builder-environment-vars drv))
  (unless (and (eq? 'sha256 (derivation-output-hash-algo output))
               (string=? file (fixed-output-path (store-path-package-name file)
                                                 hash #:recursive? tree?)))
    (error "Wrong fixed-output hash or store path" path))
  (format #t "~a\t~a\t~a\t~a~%" path file
          (cond ((string-contains (or (assoc-ref env "url") "") "/guix/bootstrap/")
                 "bootstrap")
                (tree? "tree")
                (else "file"))
          (bytevector->base16-string hash)))

;; A .drv is a Guix text object. Its name commits to both the exact
;; bytes and the sorted union of input derivations and source paths.
;; In particular, changing a URL to claim a bootstrap exclusion must
;; change the object's name and every parent up to a verified root.
(define (recipe path)
  (match (hash-ref recipes path)
    ('reading (error "Cyclic recipe" path))
    (#f
     (hash-set! recipes path 'reading)
     (hash-set! inputs path #t)
     (let* ((copy (string-append directory "/" (basename path)))
            (bytes (call-with-input-file copy get-bytevector-all #:binary #t))
            (port (open-bytevector-input-port bytes)))
       (set-port-filename! port path)
       ;; Guix's default reader follows absolute paths in the local store.
       ;; Resolve those references only from the recipient's copies.
       (let* ((drv (read-derivation port recipe))
              (refs (append (map derivation-input-path (derivation-inputs drv))
                            (derivation-sources drv)))
              (type (string-join (cons "text" (sort (delete-duplicates refs) string<?)) ":"))
              (actual (store-path type (sha256 bytes) (store-path-package-name path))))
         (unless (string=? path actual)
           (error "Recipe does not reproduce its store path" path actual))
         ;; The application recipe takes the compiled bundle as five raw
         ;; store inputs. Other runtime references have their own roots.
         ;; Keep every other source, including builders, modules and patches.
         (for-each
          (lambda (source)
            (unless (or (assoc-ref roots source)
                        (and (string=? (store-path-package-name path) "lalia.drv")
                             (member (store-path-package-name source)
                                     '("lib" "data" "lalia" "lalia-core" "lalia-peer"))))
              (hash-set! inputs source #t)))
          (derivation-sources drv))
         (hash-set! recipes path drv)
         drv)))
    (drv drv)))

(for-each
 (match-lambda
   ((output . path)
    (unless (member output (map cdr (derivation->output-paths (recipe path))))
      (error "Recipe does not produce the requested root" output path))))
 roots)
(unless (equal? (sort (hash-map->list (lambda (path _) path) inputs) string<?)
                (sort (vector->list (assoc-ref inventory "input")) string<?))
  (error "Guix recipe inventory differs from the root derivations"))
(hash-for-each
 (lambda (path _)
   (let ((copy (string-append directory "/" (basename path))))
     (unless (file-exists? copy)
       (error "Missing Guix recipe input" path))
     ;; The plan names a directory once. Its recursive store hash also
     ;; binds the exact names and bytes of every module or icon inside.
     (when (file-is-directory? copy)
       (let-values (((port digest) (open-sha256-port)))
         (write-file copy port)
         (force-output port)
         (unless (string=? path (fixed-output-path (store-path-package-name path)
                                                   (digest) #:recursive? #t))
           (error "Guix recipe directory differs from store path" path))))))
 inputs)
(hash-for-each
 (lambda (path drv)
   (when (fixed-output-derivation? drv)
     (match (derivation-outputs drv)
       ((("out" . output)) (report path drv output)))))
 recipes)
