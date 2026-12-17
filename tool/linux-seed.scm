;; Import the verified fixed-output downloads by store basename. Let Guix
;; recompute each store name. Don't install .drv files or generated outputs.
(use-modules (guix store)
             (ice-9 match)
             (json))

(define inventory (cadr (command-line)))
(define directory (caddr (command-line)))
(define fixed (assoc-ref (call-with-input-file inventory json->scm) "fixed"))

(with-store store
  (for-each
   (match-lambda
     ((_ . expected)
      (unless (valid-path? store expected)
        (let* ((file (string-append directory "/" (basename expected)))
               (actual (add-to-store store (store-path-package-name expected)
                                     (file-is-directory? file) "sha256" file)))
          (unless (string=? actual expected)
            (error "Source does not reproduce store path" expected actual))))))
   fixed))
