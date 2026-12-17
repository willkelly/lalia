"""From the repository root (replace --check with > doc/vectors/removal.json to regenerate):
guix time-machine -C channels.scm -- shell --pure python python-cbor2 python-pynacl -- python3 doc/vectors/removal.py --check

Generate the entire proof from test keys. The founder observes a Safe fork
and a gap in General on the same device, under a single signed invitation.
Alternatively, three trustees witness the same cut between them.
"""

import json
import sys
from hashlib import sha256
from pathlib import Path

from cbor2 import dumps, loads
from nacl.signing import SigningKey


def encode(value):
    return dumps(value, canonical=True)


def digest(tag, value):
    return sha256(encode(["lalia/history", tag, value])).digest()


def pin(byte):
    return bytes([byte]) * 32


def public(key):
    return bytes(key.verify_key)


def sign(key, message):
    signature = key.sign(message).signature
    key.verify_key.verify(message, signature)
    return signature


def signed(kind, fields, *keys):
    keys = sorted(keys, key=public)
    statement = ["Ed25519", list(map(public, keys)), kind, encode(fields)]
    message = encode(["lalia/history/sign", *statement])
    signatures = [sign(key, message) for key in keys]
    return dict(id=digest("record", statement), wire=encode([*statement, signatures]))


network, safe = pin(40), pin(41)
roles = ["channel-roles", "network-trust"]


def account(seed):
    root, endpoint, author = (SigningKey(pin(seed + i)) for i in range(3))
    stable = digest("account", public(root))
    incarnation = pin(seed + 3)
    device = signed("device", [
        network, stable, incarnation, public(endpoint), public(author), None,
        ["invite", "post"], [], {},
    ], root, endpoint, author)
    revision = signed("account", [
        network, stable, 1, None, public(root), digest("devices", [device["id"]]),
        digest("archiveKeys", []), [], {},
    ], root)
    proof = dict(root=public(root), stable=stable, revision=revision, device=device,
                 incarnation=incarnation, endpoint=public(endpoint), author=public(author))
    return proof, root, author


founder, root, inviter = account(1)
member, _, author = account(5)
admin = founder["revision"]["id"]
target = member["revision"]["id"]
device = member["device"]["id"]
genesis = signed("genesis", [
    network, admin, digest("directory", [admin]), safe, roles, dict(
        memberCapabilities=["invite"],
        founderCapabilities=["remove", "trust", "withdrawTrust"],
        trustedCapabilities=["remove", "trust", "withdrawTrust"],
        trustedThreshold=3,
        safeCapabilities=["edit", "hide", "invite", "post", "react", "reply",
                          "summarize", "unhide"],
        defaultChannel=["#general", ["read", "post"]],
        generalFiles=["#general", ["offer", "fetch", "serve"]],
        generalNotes=["#general", ["edit"]],
        generalCalendar=["#general", ["create", "edit", "cancel", "rsvp"]],
        generalReactions=["#general", ["react"]],
        generalReplies=["#general", ["reply"]],
        generalWatch=["#general", ["host", "join", "control"]],
        generalFolders=["#general", ["list", "fetch", "serve", "stop"]],
        generalChannels=["#general", ["create", "post"]],
    ),
], root)
general = digest("general", genesis["id"])


def invitation(revision):
    return signed("netInvite", [
        network, digest("parents", [genesis["id"]]), admin, revision, roles, {},
    ], inviter)


invite = invitation(target)

posts = {}
now = 1735689600000


def post(name, scope, after=None, admission=invite["id"]):
    kind, tag = (("safeEvent", "lalia/safe") if scope == safe
                 else ("channelPost", "lalia/channel"))
    sequence, previous = 1, None
    if after:
        parent = posts[after]
        sequence = parent["sequence"] + 1
        previous = [parent["event"], parent["sequence"]]
    body = encode([name, "message " + name, [], {}])
    record = signed(kind, [
        network, scope, admission, target, device, sequence, previous, [], sequence,
        now.to_bytes(8, "big", signed=True), digest("body", body), [], {},
    ], author)
    posts[name] = dict(sequence=sequence, event=record["id"],
                       header=encode([tag, record["wire"], []]),
                       inner=encode([tag, record["wire"], [body]]))


post("s1", safe)
for sibling in ["s2a", "s2b", "s2_unseen"]:
    post(sibling, safe, "s1")
post("g1", general)
post("g2", general, "g1")
post("g2_unseen", general, "g1")
post("g3", general, "g2")
post("g4", general, "g3")
# Genesis is a real admission, but only for the founder. Re-sign both
# this header and the removal that cites its new ID.
post("wrong_admission", safe, "s1", genesis["id"])


def triple(name):
    tip = posts[name]
    return device + tip["sequence"].to_bytes(8, "big") + tip["event"]


def head(name):
    tip = posts[name]
    return dict(device=list(device), sequence=tip["sequence"], event=list(tip["event"]),
                header=dict(safe=tip["header"].hex()))


# Unlike the hex fixture keys, a shared JSON entry is the bare byte array.
shared = list(posts["g4"]["event"])


def removal(tips, *, legacy=False, parent=invite["id"]):
    tips = sorted(tips, key=triple)
    positions = b"".join(map(triple, tips))
    required = roles + ["witnessed-runs"]
    if legacy:
        # The former profile signed one device/u64 pair, with no event ID.
        assert len(tips) == 1
        positions = positions[:40]
        required = ["channel-roles", "device-cutoffs", "network-trust"]
    record = signed("netRemove", [
        network, digest("parents", [parent]), [admin], member["stable"], target,
        [positions], required, {},
    ], root)
    return dict(record, tips=tips)


# s1 is superseded by both Safe siblings. Neither g2 nor g3 is held, so
# g4 does not supersede g1. The two channels share no predecessor edges.
cut = removal(["s2a", "s2b", "g1", "g4"])
# Change a signed event commitment without obtaining a new signature.
assert cut["wire"].count(posts["s2a"]["event"]) == 1
altered = cut["wire"].replace(posts["s2a"]["event"], posts["s2_unseen"]["event"])
reject = dict(
    numeric=removal(["s2a"], legacy=True),
    # A founder has no earlier list from which to recover the signed tip.
    founder_reference=dict(removal(["g4"]), heads=[[shared]]),
    wrong_admission=removal(["wrong_admission"]),
    wrong_parents_root=removal(cut["tips"], parent=genesis["id"]),
    altered_event=dict(cut, wire=altered),
    # Replace both the detached ID and its valid header, preserving order.
    substituted_tip=dict(cut, tips=sorted(["s2_unseen", "s2b", "g1", "g4"], key=triple)),
)

# Each trust grant follows just its own invitation. The proposal joins
# those three branches and the removed member's invitation.
trustees = []
for seed in (9, 17, 25):
    proof, key, _ = account(seed)
    revision = proof["revision"]["id"]
    admission = invitation(revision)
    trust = signed("netTrust", [
        network, digest("parents", [admission["id"]]), [admin], revision, roles, {},
    ], root)
    trustees.append(dict(proof, root_seed=bytes(key), invite=admission, trust=trust))
trustees.sort(key=lambda t: t["root"])
roots = [t["root"] for t in trustees]
revisions = [t["revision"]["id"] for t in trustees]
issuers = sorted(revisions)
assert issuers != revisions
parents = sorted([invite["id"]] + [t["trust"]["id"] for t in trustees])


def decision(lists):
    positions = [b"".join(map(triple, tips)) for tips in lists]
    fields = [network, digest("parents", parents), issuers, member["stable"], target,
              positions, roles + ["witnessed-runs"], {}]
    return digest("record", ["Ed25519", roots, "netRemove", encode(fields)])


def approvals(ids):
    return [sign(SigningKey(t["root_seed"]), encode(["lalia/history/trustee-approval", i]))
            for t, i in zip(trustees, ids, strict=True)]


# No lists at review, one list (possibly empty) at signing, three lists
# in root-key order for the control ID. Both witnesses commit to g4 even
# when the detached proof transmits its full header only once.
lists = [["s2a", "g4"], [], ["g1", "s2b", "g4"]]
approval_ids = [decision([tips]) for tips in lists]
signatures = approvals(approval_ids)
tag = "lalia/history/device-quorum"
control = decision(lists)
joint = dict(id=control, tips=lists, wire=encode([tag, signatures]))
swapped = lists[::-1]
first = [head("s2a"), head("g4")]
last = [head("g1"), head("s2b")]
# Signatures are outside the event ID. Keep both signed triples and the
# first witness intact, but corrupt the second copy's author signature.
frame, wire, objects = loads(posts["g4"]["header"])
record = loads(wire)
signature, = record[-1]
record[-1] = [signature[:-1] + bytes([signature[-1] ^ 1])]
assert digest("record", record[:-1]) == posts["g4"]["event"]
different = dict(head("g4"), header=dict(safe=encode([frame, encode(record), objects]).hex()))
quorum = dict(
    trustees=trustees, parents=parents, issuers=issuers, proposal_id=decision([]),
    approval_ids=approval_ids, tag=tag,
    cut=dict(joint, heads=[first, [], [*last, shared]]),
    # Reuse the cut's detached JSON heads unless explicitly replaced.
    reject=dict(
        wrong_tag=dict(joint, wire=encode(["lalia/history/trustee-quorum", signatures])),
        wrong_id=dict(joint, id=decision(swapped)),
        # Recompute the ID after moving the lists, but keep the original votes.
        swapped_lists=dict(joint, id=decision(swapped), tips=swapped,
                           heads=[[*last, head("g4")], [], [head("s2a"), shared]]),
        signed_final_id=dict(joint, wire=encode([tag, approvals([control] * 3)])),
        different_header=dict(joint, heads=[first, [], [*last, different]]),
    ),
)
vectors = dict(network=network, safe=safe, general=general, received_ms=now,
               root_seed=bytes(root), inviter_seed=bytes(inviter),
               founder=founder, member=member, genesis=genesis, invite=invite,
               posts=posts, cut=cut, reject=reject, quorum=quorum)
output = json.dumps(vectors, default=bytes.hex, indent=2) + "\n"
if sys.argv[1:] == ["--check"]:
    if Path(__file__).with_suffix(".json").read_bytes() != output.encode():
        sys.exit("removal.json differs from the generated vectors")
elif len(sys.argv) == 1:
    sys.stdout.write(output)
else:
    sys.exit(__doc__)
