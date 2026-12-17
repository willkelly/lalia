"""From the repository root (replace --check with > doc/vectors/safe-event.json to regenerate):
guix time-machine -C channels.scm -- shell --pure python python-cbor2 python-pynacl -- python3 doc/vectors/safe-event.py --check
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


def grant(seed):
    key = SigningKey(pin(seed))
    return dict(seed_byte=seed, public_key=bytes(key.verify_key).hex(),
                admission=pin(10 + seed).hex(), account=pin(20 + seed).hex(),
                device=pin(30 + seed).hex())


author, peer = grant(1), grant(2)
network, conversation = pin(40), pin(41)
now = 1735689600000
week = 604800000
max_ms = 2**63 - 1
post = dict(chat="#safe-mode", id="m1", text="Café 🎵", reply=None, ts=now)


def body(message=post, requires=(), extensions=None):
    return encode([message["id"], message["text"], requires, extensions or {}])


def fields(writer=author, message=post, data=body(), **changes):
    header = dict(network=network, conversation=conversation,
                  admission=bytes.fromhex(writer["admission"]),
                  account=bytes.fromhex(writer["account"]), device=bytes.fromhex(writer["device"]),
                  sequence=1, previous=None, observations=[], depth=1,
                  created=message["ts"].to_bytes(8, "big", signed=True),
                  commitment=digest("body", data), requires=[], extensions={})
    assert changes.keys() <= header.keys()
    return encode(list((header | changes).values()))


def signed(payload, signer=author, kind="safeEvent", domain="lalia/history/sign"):
    key = SigningKey(pin(signer["seed_byte"]))
    statement = ["Ed25519", [bytes(key.verify_key)], kind, payload]
    message = encode([domain, *statement])
    signature = key.sign(message).signature
    key.verify_key.verify(message, signature)
    return encode([*statement, [signature]]), digest("record", statement)


def packet(record, *objects, tag="lalia/safe", trailing=()):
    return encode([tag, record, list(objects), *trailing])


def case(result, raw, **expected):
    return dict(result=result, wire={"safe": raw.hex()}, **expected)


def event(result="event", *, writer=author, message=post, data=None, receipt=now, **changes):
    data = body(message) if data is None else data
    record, identity = signed(fields(writer, message, data, **changes), writer)
    vector = case(result, packet(record, data))
    if receipt != now:
        vector["received_ms"] = receipt
    if result in ("event", "unsupported", "quarantined"):
        vector["event"] = identity.hex()
    if result in ("event", "unsupported"):
        vector.update(device=writer["device"], sequence=changes.get("sequence", 1),
                      depth=changes.get("depth", 1), clock_skew=message["ts"] > receipt + 300000,
                      expires_ms=min(max_ms, receipt + week),
                      guard_expires_ms=min(max_ms, receipt + 8 * week))
    if result in ("event", "limit"):
        vector["post"] = message
    return vector


def extra_field(array):
    # Keep the required features and extensions at the end.
    items = loads(array)
    items.insert(-2, None)
    return encode(items)


def indefinite(array):
    assert 0x80 <= array[0] < 0x98
    return b"\x9f" + array[1:] + b"\xff"


def invalid_fields(payload):
    return case("invalid_cbor", packet(signed(payload)[0], body()))


def invalid_field(name, raw):
    # Substitute one item before signing, without canonicalizing it again.
    marker = "replace this item"
    payload = fields(**{name: marker})
    assert payload.count(encode(marker)) == 1
    return invalid_fields(payload.replace(encode(marker), raw))


def compact(value):
    return json.dumps(value, separators=(",", ":"))


def boundary(field, size, result):
    # One four-byte scalar straddles the limit in each overlong case.
    message = dict(post, **{field: "x" * (size - 4) + "🎵"})
    assert len(message[field].encode()) == size
    vector = event(result, message=message)
    if field == "text":
        count = size - 4
        wire = vector.pop("wire")
        prefix, suffix = wire["safe"].split("78" * count)
        vector["post"]["text"] = "🎵"
        vector["expand"] = dict(prefix=prefix, x_count=count, suffix=suffix,
                                wire_sha256=sha256(compact(wire).encode()).hexdigest())
    return vector


record, first = signed(fields())
original = packet(record, body())
decoy = body(dict(post, text="Not the signed text"))
observation = [bytes.fromhex(author["device"]), 1, first, 1]
second = event(writer=peer, message=dict(post, id="m2"), observations=[observation], depth=2)
observed = [bytes.fromhex(peer["device"]), 1, bytes.fromhex(second["event"]), 2]
other = event(message=dict(post, id="音楽🎵", text="\ufeffCafe\u0301 👩‍🎤\nשלום "))
# The device sequence itself needs eight CBOR bytes. Keep it distinct
# from depth, and continue it across an unavailable predecessor.
large = 2**32 + 1
tip = event(sequence=large, previous=[pin(80), large + 1], depth=large + 2)
# Straddle each CBOR unsigned integer width transition. The wire orders
# observations by device, but the projection orders missing rows by depth.
widths = [24, 23, 256, 255, 65536, 65535, 2**32, 2**32 - 1]
heads = [[pin(50 + i), n, pin(70 - i), n] for i, n in enumerate(widths)]
gaps = [dict(event=leaf.hex(), depth=depth)
        for _, _, leaf, depth in sorted(heads, key=lambda head: head[3])]
required = ["future"]
extension = {"long": b"\x00\xff", "a": True}
cases = {
    "signed": event(),
    "observing": dict(second, after=["signed"]),
    "continuation": dict(event(message=dict(post, id="m3"), sequence=2, previous=[first, 1],
                               observations=[observed], depth=3), after=["signed", "observing"]),
    "alternate": dict(event(message=dict(post, id="m4"), sequence=2,
                            previous=[bytes.fromhex(other["event"]), 1], depth=2),
                      after=["unicode"]),
    "one_byte_id": event(writer=peer, message=dict(post, id="x", ts=now + 1)),
    "large_sequence": dict(tip, compose=False, gaps=[dict(event=pin(80).hex(), depth=large + 1)]),
    "large_continuation": dict(event(message=dict(post, id="next"), sequence=large + 1,
                                     previous=[bytes.fromhex(tip["event"]), large + 2],
                                     depth=large + 3), after=["large_sequence"]),
    "eight_observations": dict(event(observations=heads, depth=2**32 + 1),
                               gaps=gaps, compose=False),
    "extended": dict(event(extensions=extension, data=body(extensions=extension)), compose=False),
    "event_requirement": event("unsupported", requires=required),
    "body_requirement": event("unsupported", data=body(requires=required)),
    "before_epoch": event(message=dict(post, ts=-123456), receipt=0),
    "epoch": event(message=dict(post, ts=0), receipt=0),
    "min_clock": event(message=dict(post, ts=-(2**63)), receipt=-(2**63)),
    "max_clock": event(message=dict(post, ts=max_ms), receipt=max_ms - 1),
    "slow_clock": event(message=dict(post, ts=-(2**63))),
    "fast_clock": event(message=dict(post, ts=max_ms)),
    "at_skew": event(message=dict(post, ts=now + 300000)),
    "over_skew": event(message=dict(post, ts=now + 300001)),
    "unicode": other,
    "at_id_limit": boundary("id", 256, "event"),
    "over_id_limit": boundary("id", 257, "limit"),
    "at_text_limit": boundary("text", 16384, "event"),
    "over_text_limit": boundary("text", 16385, "limit"),
    "wrong_signer": case("invalid_signers", packet(signed(fields(), peer)[0], body())),
    "wrong_admission": dict(event("unauthorized", admission=bytes.fromhex(peer["admission"])),
                            missing_grant=True),
    "wrong_account": event("unauthorized", account=bytes.fromhex(peer["account"])),
    "wrong_device": dict(event("unauthorized", device=bytes.fromhex(peer["device"])),
                         missing_grant=True),
    "wrong_network": event("unauthorized", network=pin(42)),
    "short_network": event("malformed", network=network[:-1]),
    "wrong_conversation": event("unauthorized", conversation=pin(43)),
    "wrong_kind": case("unauthorized", packet(signed(fields(), kind="safePost")[0], body())),
    "wrong_domain": case("invalid_signature",
                         packet(signed(fields(), domain="lalia/history")[0], body())),
    "wrong_tag": case("unsupported_packet", packet(record, body(), tag="lalia/text")),
    "altered_signature": case("invalid_signature", packet(record[:-1] + bytes([record[-1] ^ 1]), body())),
    "substituted_body": case("wrong_commitment", packet(record, decoy)),
    "raw_sha256": event("wrong_commitment", commitment=sha256(body()).digest()),
    "short_digest": event("malformed", commitment=digest("body", body())[1:]),
    "anchor": case("anchor", packet(record), event=first.hex()),
    "padded": dict(event(), wire={"safe": packet(record, decoy, body(), trailing=[0]).hex()},
                   relay="signed"),
    "short_clock": event("malformed", created=now.to_bytes(7, "big")),
    "long_clock": event("malformed", created=now.to_bytes(9, "big")),
    "integer_clock": event("malformed", created=now),
    "zero_sequence": event("malformed", sequence=0),
    "reserved_sequence": event("malformed", sequence=2**63, previous=[pin(80), 2**63 - 1],
                               depth=2**63),
    "missing_previous": event("malformed", sequence=2, depth=2),
    "long_previous_id": event("malformed", sequence=2, previous=[first + b"\0", 1], depth=2),
    "previous_at_one": event("malformed", previous=[first, 1], depth=2),
    "wrong_previous_depth": event("malformed", sequence=2, previous=[first, 2], depth=2),
    "low_previous_depth": event("malformed", sequence=3, previous=[first, 1],
                                observations=[observed], depth=3),
    "contradicted_previous": dict(event("quarantined", message=dict(post, id="m2"),
                                        sequence=2, previous=[first, 2], depth=3), after=["signed"]),
    "wrong_depth": event("malformed", observations=[observed], depth=2),
    "self_observation": event("malformed", observations=[observation], depth=2),
    "duplicate_observation": event("malformed", observations=[observed, observed], depth=3),
    "unsorted_observations": event("malformed", observations=[heads[1], heads[0]], depth=25),
    "nine_observations": event("malformed", observations=[observed, *heads], depth=2**32 + 1),
    "short_observed_device": event("malformed", observations=[[observed[0][1:], *observed[1:]]],
                                   depth=3),
    "extra_observation_field": event("malformed", observations=[[*observed, None]], depth=3),
    "depth_overflow": event("malformed", observations=[[*observed[:3], 2**64 - 1]],
                            depth=2**64 - 1),
    "invalid_requires": event("invalid_record", requires=[1]),
    "extra_record_field": case("malformed", packet(encode([*loads(record), None]), body())),
    "extra_event_field": case("malformed", packet(signed(extra_field(fields()))[0], body())),
    "extra_body_field": event("unsupported", data=extra_field(body())),
    "empty_id": event("unsupported", data=body(dict(post, id=""))),
    "colon_id": event("unsupported", data=body(dict(post, id="a:m1"))),
    "empty_text": event("unsupported", data=body(dict(post, text=""))),
    "blank_text": event("unsupported", data=body(dict(post, text=" \ufeff\t"))),
    "invalid_utf8": event("unsupported", data=body().replace(b"m1", b"m\xff")),
    "nonminimal_sequence": invalid_field("sequence", b"\x18\x01"),
    "nonminimal_depth": invalid_field("depth", b"\x1b" + (1).to_bytes(8, "big")),
    "indefinite_packet": case("invalid_cbor", indefinite(original)),
    "indefinite_record": case("invalid_cbor", packet(indefinite(record), body())),
    "indefinite_fields": invalid_fields(indefinite(fields())),
    "indefinite_clock": invalid_field("created", b"\x5f" + encode(now.to_bytes(8, "big")) + b"\xff"),
    "indefinite_body": event("unsupported", data=indefinite(body())),
    "unsorted_keys": invalid_field("extensions", dumps({"aa": 1, "z": 2}, canonical=False)),
    "duplicate_keys": invalid_field("extensions", b"\xa2\x61a\x01\x61a\x02"),
    # Non-minimal array lengths at each nested boundary. Sign the exact
    # noncanonical fields and commit to the exact noncanonical body.
    "noncanonical_body": event("unsupported", data=b"\x98\x04" + body()[1:]),
    "noncanonical_fields": invalid_fields(b"\x98\x0d" + fields()[1:]),
    "noncanonical_record": case("invalid_cbor", packet(b"\x98\x05" + record[1:], body())),
    "noncanonical_packet": case("invalid_cbor", b"\x98\x03" + original[1:]),
    "trailing_byte": case("invalid_cbor", original + b"\x00"),
    "truncated": case("invalid_cbor", original[:-1]),
    "uppercase_hex": case("malformed", original),
    "extra_wrapper_field": case("invalid_wrapper", original),
}
cases["uppercase_hex"]["wire"]["safe"] = original.hex().upper()
cases["extra_wrapper_field"]["wire"]["text"] = "fallback"


def projection(receive, *, display=None, late=(), disputed=()):
    # Each name selects just the packet, not its composer's "after" history.
    # A display acknowledges that event immediately after receiving it.
    order = sorted(receive, key=lambda name: (cases[name]["depth"], cases[name]["event"]))
    rows = [dict(case=name, late=name in late, disputed=name in disputed) for name in order]
    return dict(receive=receive, display=display, rows=rows)


# The peer's newer post sorts first at equal depth. Receiving a snapshot
# alone does not advance the local display point.
pair = ["signed", "one_byte_id"]
# Both sequence-two events conflict even though they name different
# predecessors and have different depths. The observing peer is uninvolved.
forks = ["signed", "observing", "continuation", "unicode", "alternate"]
conflicts = ["signed", "unicode", "continuation", "alternate"]
projections = {
    "equal_depth": projection(pair),
    "behind_display": projection(pair, display="signed", late=["one_byte_id"]),
    # Before the alternate arrives, the author's continuation is undisputed.
    "first_fork": projection(forks[:-1], display="continuation", late=["unicode"],
                             disputed=["signed", "unicode"]),
    "same_sequence": projection(forks, disputed=conflicts),
    "reverse_delivery": projection(forks[::-1], disputed=conflicts),
}
pins = dict(network=network.hex(), conversation=conversation.hex(), author=author, peer=peer)
vectors = dict(pins=pins, received_ms=now, cases=cases, projections=projections)
output = json.dumps(vectors, indent=2) + "\n"
if sys.argv[1:] == ["--check"]:
    if Path(__file__).with_suffix(".json").read_bytes() != output.encode():
        sys.exit("safe-event.json differs from the generated vectors")
elif len(sys.argv) == 1:
    sys.stdout.write(output)
else:
    sys.exit(__doc__)
