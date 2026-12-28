Fixed examples from `ssh-keygen` (OpenSSH 10.0p2).

- `release.txt`, `offline.*`: signed with a key made for this and deleted at once.
  `offline.sig` is as the app demands it; the others have another namespace or hash.
- `extension.txt`: the first six lines signed with `ssh-keygen -Y sign -n
  lalia-extension` and a separate disposable Ed25519 key. Append the eight
  bytes `00 61 73 6d 0d 00 01 00` (empty component) to form the package.
- `friends.txt`: signed like `extension.txt` with another disposable Ed25519
  key. Append `experiments/highlights/friends.wat` byte for byte, including
  its LF line endings, to form the package.
- `openssh-sk.*`, `openssh-signed-data.txt`: a signature of a security key with
  touch, from OpenSSH's own tests (`regress/unittests/sshsig/testdata`, tag
  `V_10_0_P2`), namespace `unittest`.
