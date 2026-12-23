"""From the repository root (replace --check with > doc/vectors/general.json to regenerate):
guix time-machine -C channels.scm -- shell --pure python python-cbor2 python-pynacl -- python3 doc/vectors/general.py --check

The inner packets here precede encryption. All keys, certificates, policies,
conversation IDs and author grants are derived here, without a Rust fixture.
"""

import json
import sys
from hashlib import sha256
from pathlib import Path

from cbor2 import dumps
from nacl.signing import SigningKey


def encode(value):
    return dumps(value, canonical=True)


def digest(tag, value):
    return sha256(encode(["lalia/history", tag, value])).digest()


def pin(byte):
    return bytes([byte]) * 32


def public(key):
    return bytes(key.verify_key)


def signed(kind, fields, *keys):
    keys = sorted(keys, key=public)
    statement = ["Ed25519", list(map(public, keys)), kind, encode(fields)]
    message = encode(["lalia/history/sign", *statement])
    signatures = []
    for key in keys:
        signature = key.sign(message).signature
        key.verify_key.verify(message, signature)
        signatures.append(signature)
    return encode([*statement, signatures]), digest("record", statement)


seeds = dict(root=1, endpoint=2, author=3)
root, endpoint, author = (SigningKey(pin(seed)) for seed in seeds.values())
network, safe, incarnation = pin(40), pin(41), pin(42)
stable = digest("account", public(root))
certificate, device = signed("device", [
    network, stable, incarnation, public(endpoint), public(author), None,
    ["invite", "post"], [], {},
], root, endpoint, author)
pins = dict(network=network.hex(), safe=safe.hex(), incarnation=incarnation.hex(),
            seeds=seeds, root=public(root).hex(), endpoint=public(endpoint).hex(),
            author=public(author).hex(), stable=stable.hex(), device=device.hex(),
            certificate=certificate.hex())


def account(name=None, *, ignored=False):
    extensions = {} if name is None else {"displayName": name}
    record, revision = signed("account", [
        network, stable, 1, None, public(root), digest("devices", [device]),
        digest("archiveKeys", []), [], extensions,
    ], root)
    return dict(record=record.hex(), revision=revision.hex(), name=name,
                display_name=None if ignored else name)


# Invalid optional hints are ignored on authenticated remote revisions, not
# emitted locally. The same root and certificate survive every name change.
accounts = {
    "named": account("Café 🎵"),
    "unnamed": account(),
    "at_limit": account("x" * 124 + "🎵"),
    "over_limit": account("x" * 125 + "🎵", ignored=True),
    "bidi": account("A\u202eB", ignored=True),
    "padded": account("Jun ", ignored=True),
    "unknown": account(["Jun"], ignored=True),
}
default = ["#general", ["read", "post"]]


def policy(member="named", grant=default, *, features=True):
    admin = bytes.fromhex(accounts[member]["revision"])
    extensions = dict(
        memberCapabilities=["invite"],
        founderCapabilities=["remove", "trust", "withdrawTrust"],
        trustedCapabilities=["remove", "trust", "withdrawTrust"],
        trustedThreshold=3,
        safeCapabilities=["edit", "hide", "invite", "post", "react", "reply",
                          "summarize", "unhide"],
    )
    if grant is not None:
        extensions["defaultChannel"] = grant
    if features:
        extensions.update(
            generalFiles=["#general", ["offer", "fetch", "serve"]],
            generalNotes=["#general", ["edit"]],
            generalCalendar=["#general", ["create", "edit", "cancel", "rsvp"]],
            generalReactions=["#general", ["react"]],
            generalReplies=["#general", ["reply"]],
            generalWatch=["#general", ["host", "join", "control"]],
            generalFolders=["#general", ["list", "fetch", "serve", "stop"]],
            generalChannels=["#general", ["create", "post"]],
        )
    record, genesis = signed("genesis", [
        network, admin, digest("directory", [admin]), safe,
        ["channel-roles", "network-trust"], extensions,
    ], root)
    conversation = digest("general", genesis).hex() if grant == default else None
    return dict(account=member, record=record.hex(), genesis=genesis.hex(),
                conversation=conversation)


policies = {name: policy(name) for name in accounts}
policies.update(
    legacy=policy(grant=None, features=False),
    chat_only=policy(features=False),
    other_channel=policy(grant=["#other", ["read", "post"]]),
    read_only=policy(grant=["#general", ["read"]]),
    extra_right=policy(grant=["#general", ["read", "post", "invite"]]),
    reordered=policy(grant=["#general", ["post", "read"]]),
)


def tamper(record, old, new):
    raw = bytes.fromhex(record)
    assert raw.count(encode(old)) == 1 and len(encode(old)) == len(encode(new))
    return raw.replace(encode(old), encode(new)).hex()


# Both replacements remain valid CBOR and plausible optional extensions.
tampered = dict(
    account=tamper(accounts["named"]["record"], "Café 🎵", "Café 🎶"),
    genesis=tamper(policies["named"]["record"], default, ["#another", ["read", "post"]]),
)

conversation = bytes.fromhex(policies["named"]["conversation"])
admission = bytes.fromhex(policies["named"]["genesis"])
revision = bytes.fromhex(accounts["named"]["revision"])
now = 1735689600000
post = dict(chat="#general", id="m1", text="音楽 🎵", reply=None, ts=now)


def body(message):
    return encode([message["id"], message["text"], [], {}])


def event(scope=conversation, kind="channelPost", *, message=post, previous=None,
          membership=admission, account_id=revision, signer=author):
    sequence = 1 if previous is None else 2
    return signed(kind, [
        network, scope, membership, account_id, device, sequence, previous, [], sequence,
        message["ts"].to_bytes(8, "big", signed=True), digest("body", body(message)), [], {},
    ], signer)


def case(result, record, *objects, tag="lalia/channel", trailing=(), **expected):
    packet = encode([tag, record, list(objects), *trailing])
    return dict(result=result, inner=packet.hex(), **expected)


record, first = event()
data = body(post)
next_post = dict(post, id="m2", text="Cafe\u0301", ts=now + 1)
continuation, second = event(message=next_post, previous=[first, 1])
cases = {
    "signed": case("event", record, data, event=first.hex(), post=post),
    "continuation": case("event", continuation, body(next_post), event=second.hex(),
                         post=next_post, after="signed"),
    "stable_not_revision": case("unauthorized", event(account_id=stable)[0], data),
    "wrong_admission": case("unauthorized", event(membership=revision)[0], data),
    "wrong_signer": case("invalid_signers", event(signer=endpoint)[0], data),
    "altered_signature": case("invalid_signature", record[:-1] + bytes([record[-1] ^ 1]), data),
    "substituted_body": case("wrong_commitment", record, body(next_post)),
    "anchor": case("malformed", record),
    "extra_object": case("malformed", record, body(next_post), data),
    "trailing_field": case("malformed", record, data, trailing=[None]),
}

# Keep the exact committed body in both frames. Each mixed record is signed
# anew and differs from an admissible statement in just one signed field.
safe_record, safe_id = event(safe, "safeEvent")
wrong_kind, _ = event(conversation, "safeEvent")
wrong_conversation, _ = event(safe, "channelPost")
cases.update(
    wrong_kind=case("unauthorized", wrong_kind, data),
    wrong_conversation=case("unauthorized", wrong_conversation, data),
    reframed_safe=case("unauthorized", safe_record, data),
    safe=case("unsupported_packet", safe_record, data, tag="lalia/safe", safe_result="event",
              event=safe_id.hex(), post=dict(post, chat="#safe-mode")),
    safe_wrong_kind=case("unsupported_packet", wrong_conversation, data, tag="lalia/safe",
                         safe_result="unauthorized"),
    safe_wrong_conversation=case("unsupported_packet", wrong_kind, data, tag="lalia/safe",
                                 safe_result="unauthorized"),
    reframed_general=case("unsupported_packet", record, data, tag="lalia/safe",
                          safe_result="unauthorized"),
)

# The synthetic collector signs no labels or bodies inline. Its key is
# independent of the member that will carry the manifest in General.
collector = SigningKey(pin(17))


def manifest(entries, parts):
    wire, record_id = signed("discordManifest", [
        admission, "#general", "discord", 1, 2, entries, [], {},
    ], collector)
    return dict(wire=wire.hex(), id=record_id.hex(),
                parts=[p.hex() if p is not None else None for p in parts])


def commitment(tag, number, part):
    return digest(tag, [admission, public(collector), 1, 2, number, part])


def budget(part):
    return ((len(part) + 255) // 256) * 256


message = encode([pin(18), 4, "Ada", "音楽", "2026-01-01T00:00:00Z",
                  None, None, 0, 0, [[7, "clip.ogg", 128, None]],
                  None, None, None, None])
title = encode([pin(19), "lobby"])
discord = dict(
    messages=manifest([[9, budget(message), commitment("discordMessage", 9, message)],
                       [12]], [message, None]),
    title=manifest([[None, 42, budget(title), commitment("discordTitle", 42, title)]], [title]),
)

vectors = dict(pins=pins, accounts=accounts, policies=policies, tampered=tampered,
               received_ms=now, cases=cases, discord=discord)
output = json.dumps(vectors, indent=2) + "\n"
if sys.argv[1:] == ["--check"]:
    if Path(__file__).with_suffix(".json").read_bytes() != output.encode():
        sys.exit("general.json differs from the generated vectors")
elif len(sys.argv) == 1:
    sys.stdout.write(output)
else:
    sys.exit(__doc__)
