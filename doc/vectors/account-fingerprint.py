"""Independent paper fingerprint example. See doc/recovery.md."""
from blake3 import blake3

network = bytes(range(32))
genesis = bytes(range(32, 64))
safe_conversation = bytes(range(64, 96))
initial_key = bytes(range(96, 128))
account = bytes(range(128, 160))

digest = blake3(
    b"lalia/network/account-fingerprint\0"
    + network + genesis + safe_conversation + initial_key + account
).digest(length=12)
fingerprint = "L-" + digest.hex("-", 2)
assert fingerprint == "L-c8bb-4948-a6e0-e422-c4fb-e5fd"
print(fingerprint)
