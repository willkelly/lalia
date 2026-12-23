Fixed examples from `ssh-keygen` (OpenSSH 10.0p2).

- `release.txt`, `offline.*`: signed with a key made for this and deleted at once.
  `offline.sig` is as the app demands it; the others have another namespace or hash.
- `openssh-sk.*`, `openssh-signed-data.txt`: a signature of a security key with
  touch, from OpenSSH's own tests (`regress/unittests/sshsig/testdata`, tag
  `V_10_0_P2`), namespace `unittest`.
