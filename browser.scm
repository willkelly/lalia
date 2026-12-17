(use-modules (guix profiles))

;; Pass Flutter separately, as for desktop.scm. ux/offline uses unshare,
;; ip and capsh to give the build and browser only loopback networking.
(specifications->manifest
 '("python" "node" "ungoogled-chromium"
   "bash" "coreutils" "findutils" "grep" "sed" "which" "git" "unzip"
   "nss-certs" "curl" "util-linux" "iproute2" "libcap"))
