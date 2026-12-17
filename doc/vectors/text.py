"""From the repository root (replace --check with > doc/vectors/text.json to regenerate):
guix shell python python-cbor2 python-pynacl -- python3 doc/vectors/text.py --check
"""

import json
import sys
from hashlib import sha256, sha512
from pathlib import Path

from cbor2 import dumps
from nacl.bindings import crypto_scalarmult_ed25519_base_noclamp
from nacl.exceptions import BadSignatureError
from nacl.signing import SigningKey


def digest(tag, value):
    return sha256(dumps(["lalia/history", tag, value])).digest()


def key(byte):
    return SigningKey(bytes([byte]) * 32)


author, other = key(1), key(2)
post = dict(chat="#safe-mode", id="m1", text="Hello", reply=None, ts=1735689600000)
timestamp = post["ts"].to_bytes(8, "big", signed=True)


def network(peer):
    return digest("safe-pair", sorted([bytes(author.verify_key), bytes(peer.verify_key)]))


def alternate_signature(message):
    # RFC 8032 §5.1.6 with a distinct nonce prefix for this test key.
    order = 2**252 + 27742317777372353535851937790883648493
    expanded = sha512(bytes(author)).digest()
    secret = int.from_bytes(expanded[:32], "little")
    secret = (secret & (2**254 - 8)) | 2**254
    nonce = sha512(b"alternate" + expanded[32:] + message).digest()
    r = int.from_bytes(nonce, "little") % order
    point = crypto_scalarmult_ed25519_base_noclamp(r.to_bytes(32, "little"))
    challenge = sha512(point + bytes(author.verify_key) + message).digest()
    s = (r + int.from_bytes(challenge, "little") * secret) % order
    return point + s.to_bytes(32, "little")


def wire(statement, signature):
    return {"safe": dumps([*statement, [signature]]).hex()}


def statement(*, signer=author, pair=network(other), kind="safePost", message_id=post["id"],
              text=post["text"], time=timestamp, requires=(), extensions=None):
    fields = [pair, message_id, text, time, requires, extensions or {}]
    return ["Ed25519", [bytes(signer.verify_key)], kind, dumps(fields, canonical=True)]


def signing_message(record):
    return dumps(["lalia/history/sign", *record])


def sign(record, signer=author, *, alternate=False):
    message = signing_message(record)
    signature = alternate_signature(message) if alternate else signer.sign(message).signature
    signer.verify_key.verify(message, signature)
    return signature


def signed(signer=author, **changes):
    record = statement(signer=signer, **changes)
    return wire(record, sign(record, signer))


def forged(record, signature):
    try:
        author.verify_key.verify(signing_message(record), signature)
    except BadSignatureError:
        return wire(record, signature)
    raise AssertionError("unexpected valid signature")


def compact(value):
    return json.dumps(value, separators=(",", ":"))


def large_post(size):
    # Keep both signed ends, eliding only the run of ASCII 'x' in between.
    frame = signed(text="x" * size)
    prefix, suffix = frame["safe"].split("78" * size)
    return dict(prefix=prefix, x_count=size, suffix=suffix,
                wire_sha256=sha256(compact(frame).encode()).hexdigest())


def nested(depth):
    value = None
    for _ in range(depth - 2):  # The field array and extension map count too.
        value = [value]
    return signed(extensions={"future": value})


original = statement()
signature = sign(original)
altered = bytearray(signature)
altered[32] ^= 1  # Change S without changing R or the statement.
required = ["sealed_v2"]
entries = {str(i): None for i in range(256)}
cases = {
    "signed": ("accepted", wire(original, signature)),
    "extended": ("accepted", signed(extensions={"future": b"\x00\xff"})),
    "alternate_signature": ("accepted", wire(original, sign(original, alternate=True))),
    "unknown_requirement": ("deferred", signed(requires=required)),
    "wrong_network": ("deferred", signed(pair=network(key(3)))),
    "wrong_signer": ("deferred", signed(signer=other)),
    "wrong_kind": ("rejected", signed(kind="otherPost")),
    "colon_id": ("rejected", signed(message_id="a:m1")),
    "blank_text": ("rejected", signed(text=" \ufeff\t")),
    "short_timestamp": ("rejected", signed(time=timestamp[1:])),
    "short_network": ("rejected", signed(pair=network(other)[1:])),
    "altered_text": ("rejected", forged(statement(text="hello"), signature)),
    "altered_signature": ("rejected", forged(original, bytes(altered))),
    "altered_requires": ("rejected", forged(statement(requires=required), signature)),
    "uppercase_hex": ("rejected", {"safe": wire(original, signature)["safe"].upper()}),
    "extra_field": ("invalid_wrapper", {**wire(original, signature), "text": "fallback"}),
    "max_extensions": ("accepted", signed(extensions=entries)),
    "excess_extensions": ("rejected", signed(extensions={**entries, "256": None})),
    "max_depth": ("accepted", nested(16)),
    "excess_depth": ("rejected", nested(17)),
    "negative_extension": ("rejected", signed(extensions={"future": -1})),
    "float_extension": ("rejected", signed(extensions={"future": 1.5})),
    "at_limit": ("accepted", large_post(32587)),
    "over_limit": ("rejected", large_post(32588)),
}
vectors = {
    "generation": "00000001",
    "author_seed_byte": 1,
    "other_seed_byte": 2,
    "post": post,
    "statement_id": digest("record", original).hex(),
    **{name: frame for name, (_, frame) in cases.items()},
    "expected": {name: result for name, (result, _) in cases.items()},
    "acks": [{"result": "accepted"}, {"result": "deferred", "reason": "text only"},
             {"result": "rejected", "reason": "conflict"}],
}

output = "{\n" + ",\n".join(f'  "{k}": {compact(v)}' for k, v in vectors.items()) + "\n}\n"
if sys.argv[1:] == ["--check"]:
    if Path(__file__).with_suffix(".json").read_bytes() != output.encode():
        sys.exit("text.json differs from the generated vectors")
elif len(sys.argv) == 1:
    sys.stdout.write(output)
else:
    sys.exit(__doc__)
