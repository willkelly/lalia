"""From the repository root (replace --check with > doc/vectors/general-seal.json to regenerate):
guix shell --pure python python-cryptography python-cbor2 -- python3 doc/vectors/general-seal.py --check
"""

import hmac
import json
import sys
from hashlib import sha256
from pathlib import Path

from cbor2 import dumps
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
from cryptography.hazmat.primitives.kdf.hkdf import HKDF, HKDFExpand


def endpoint(seed):
    return Ed25519PrivateKey.from_private_bytes(seed).public_key().public_bytes_raw()


def seal(key, nonce, aad, plaintext):
    return nonce + ChaCha20Poly1305(key).encrypt(nonce, plaintext, aad)


def wrap_aad(post):
    return b"lalia/general/wrap\0" + genesis + event + sha256(post).digest()


def packet(key, nonce, post):
    return seal(key, nonce, wrap_aad(post), content_key) + post


def flip(data, index):
    return data[:index] + bytes([data[index] ^ 1]) + data[index + 1:]


# The seal layer treats the signed frame as opaque bytes. The link key here
# stands in for the output of the live TLS exporter, tested separately.
genesis = bytes(range(32))
event = bytes(range(32, 64))
content_key = bytes(range(64, 96))
archive_key = bytes(range(96, 128))
link_key = bytes(range(128, 160))
post_nonce = bytes(range(12))
archive_nonce = bytes(range(12, 24))
link_nonce = bytes(range(24, 36))
plaintext = b"\x00General seal fixture\xff"
post_aad = b"lalia/general/post\0" + genesis + event
post = seal(content_key, post_nonce, post_aad, plaintext)
archive = packet(archive_key, archive_nonce, post)
link = packet(link_key, link_nonce, post)
# Authenticate a corrupted post with a fresh, valid wrapper to exercise
# failure of the inner tag independently of the outer ciphertext digest.
rewrapped = packet(link_key, bytes(range(36, 48)), flip(post, 12))

a_seed = bytes(range(160, 192))
b_seed = bytes(range(192, 224))
a, b = endpoint(a_seed), endpoint(b_seed)


def derive(info):
    return HKDF(hashes.SHA256(), 32, genesis, info).derive(secret)


def encode(data):
    return dumps(data, canonical=True)


def signed(seed, kind, fields):
    statement = ["Ed25519", [endpoint(seed)], kind, encode(fields)]
    signature = Ed25519PrivateKey.from_private_bytes(seed).sign(
        encode(["lalia/history/sign", *statement]))
    return encode([*statement, [signature]])


def hpke(ephemeral, recipient, info, plaintext, aad=b""):
    """RFC 9180 Base mode, sequence zero (X25519, HKDF-SHA256, ChaCha20Poly1305)."""
    kem = b"KEM" + bytes.fromhex("0020")
    suite = b"HPKE" + bytes.fromhex("0020 0001 0003")

    def extract(suite_id, salt, label, ikm):
        return hmac.digest(salt, b"HPKE-v1" + suite_id + label + ikm, sha256)

    def expand(suite_id, prk, label, context, length):
        data = length.to_bytes(2, "big") + b"HPKE-v1" + suite_id + label + context
        return HKDFExpand(hashes.SHA256(), length, data).derive(prk)

    enc = ephemeral.public_key().public_bytes_raw()
    kem_context = enc + recipient.public_bytes_raw()
    prk = extract(kem, b"", b"eae_prk", ephemeral.exchange(recipient))
    shared = expand(kem, prk, b"shared_secret", kem_context, 32)
    context = (b"\0" + extract(suite, b"", b"psk_id_hash", b"")
               + extract(suite, b"", b"info_hash", info))
    schedule = extract(suite, shared, b"secret", b"")
    key = expand(suite, schedule, b"key", context, 32)
    nonce = expand(suite, schedule, b"base_nonce", context, 12)
    return enc + ChaCha20Poly1305(key).encrypt(nonce, plaintext, aad)


def recipient_info(header):
    return (b"lalia/general/recipient\0" + genesis + event
            + sha256(link_key).digest() + sha256(header).digest())


def deposit_header(extensions):
    fields = [handle, box, sha256(post).digest(), len(post), [], extensions]
    return signed(a_seed, "generalDeposit", fields)


secret = bytes(range(224, 256))
device = sha256(b"device").digest()
controls = sha256(b"controls").digest()
handle = derive(b"lalia/general/handle\0" + device + controls)
box_key = derive(b"lalia/general/box-key\0" + handle)
box_aad = b"lalia/general/box\0" + genesis + handle + sha256(post).digest()
box = seal(box_key, bytes(range(48, 60)), box_aad, device + controls + event + content_key)
header = deposit_header({})
deposit = len(header).to_bytes(2, "big") + header + post
epoch_aad = b"lalia/general/epoch\0" + genesis + event + sha256(header).digest()
envelope = seal(archive_key, bytes(range(60, 72)), epoch_aad, secret) + header

recipient_secret = sha256(b"General recipient").digest()
recipient = X25519PrivateKey.from_private_bytes(recipient_secret).public_key()
ephemeral = X25519PrivateKey.from_private_bytes(sha256(b"General ephemeral").digest())
info = recipient_info(header)
hop_envelope = hpke(ephemeral, recipient, info, secret) + header
hop_key = derive(b"lalia/general/hop\0" + link_key)
hop_packet = packet(hop_key, bytes(range(72, 84)), post)
# A valid encapsulation for a damaged signature must pass HPKE but fail
# verification of the writer's deposit.
bad_header = flip(header, len(header) - 1)
other = X25519PrivateKey.from_private_bytes(sha256(b"General rewrap").digest())
bad_signature = hpke(other, recipient, recipient_info(bad_header), secret) + bad_header


def grant_vector(kind, issuer, issuer_seed, tip, key, payload, *, genesis=genesis,
                 frontier=None, revisions=None, decisions=b"", **details):
    if frontier is None:
        frontier = sorted(sha256(b"General control " + name).digest() for name in (b"A", b"B"))
    payload_hash = sha256(payload).digest()
    if kind == "generalEpoch":
        label = b"lalia/general/epoch-recipient\0"
        seed_label = b"General epoch ephemeral "
    else:
        label = b"lalia/general/share\0"
        seed_label = b"General share ephemeral "

    if revisions is None:
        # The middle account contributes neither a revision/key pair nor a wrap.
        revisions = [(b"\x11" * 32, sha256(b"General history A").digest()),
                     (b"\x22" * 32, None),
                     (b"\x33" * 32, sha256(b"General history B").digest())]
    accounts = []
    recipients = []
    commitment = sha256(b"lalia/general/accounts\0")
    for revision, seed in sorted(revisions):
        account = dict(revision=revision.hex())
        accounts.append(account)
        if seed is None:
            continue
        public = X25519PrivateKey.from_private_bytes(seed).public_key()
        commitment.update(revision + public.public_bytes_raw())
        account.update(recipient_seed=seed.hex(), history_key=public.public_bytes_raw().hex())
        recipients.append((account, revision, public))
    audience = commitment.digest()

    count = len(frontier)
    if decisions:
        count |= 1 << 30
        details["decisions"] = decisions.hex()
        seed_label += audience
    manifest = issuer + count.to_bytes(4, "big") + b"".join(frontier) + decisions
    for account, revision, public in recipients:
        info = label + genesis + tip + issuer + audience + revision + payload_hash
        seed = sha256(seed_label + revision).digest()
        wrap = hpke(X25519PrivateKey.from_private_bytes(seed), public, info, key)
        account.update(ephemeral_seed=seed.hex(), info=info.hex(), wrap=wrap.hex())
        manifest += wrap

    manifest_hash = sha256(manifest).digest()
    signature = signed(issuer_seed, kind,
                       [genesis, tip, audience, manifest_hash, payload_hash, [], {}])
    blob = manifest + len(signature).to_bytes(2, "big") + signature + payload
    return dict(genesis=genesis.hex(), tip=tip.hex(), frontier=[i.hex() for i in frontier],
                issuer=issuer.hex(), issuer_seed=issuer_seed.hex(), signer=endpoint(issuer_seed).hex(),
                **details, accounts=accounts, audience=audience.hex(), manifest=manifest.hex(),
                manifest_hash=manifest_hash.hex(), signature=signature.hex(), blob=blob.hex())


def share_vector():
    issuer = sha256(b"General issuer").digest()
    issuer_seed = sha256(b"General signing key").digest()
    tip = sha256(b"General roster tip").digest()
    index = sha256(b"synthetic blob address").digest() + a + secret
    index_key = sha256(b"General index key").digest()
    index_nonce = bytes(range(84, 96))
    sealed_index = seal(index_key, index_nonce, b"lalia/general/index\0" + genesis, index)
    return grant_vector("generalShare", issuer, issuer_seed, tip, index_key, sealed_index,
                        index=index.hex(), index_key=index_key.hex(), index_nonce=index_nonce.hex(),
                        sealed_index=sealed_index.hex(), index_hash=sha256(sealed_index).hexdigest())


def decision_vector():
    # Derive the signed view from the same seeds as the peer test. Record IDs
    # commit to the statement, not its signatures.
    def pin(n):
        return bytes([n]) * 32

    def public(n):
        return X25519PrivateKey.from_private_bytes(pin(n)).public_key().public_bytes_raw()

    def digest(tag, value):
        return sha256(encode(["lalia/history", tag, value])).digest()

    def record(kind, fields, *seeds):
        keys = sorted(endpoint(pin(n)) for n in seeds)
        return digest("record", ["Ed25519", keys, kind, encode(fields)])

    network = pin(40)
    roles = ["channel-roles", "network-trust"]

    def account(n):
        root = endpoint(pin(n))
        stable = digest("account", root)
        device = record("device", [
            network, stable, pin(n), endpoint(pin(n + 1)), endpoint(pin(n + 2)), None,
            ["invite", "post"], [], dict(x25519Recipient=public(n + 3)),
        ], n, n + 1, n + 2)
        revision = record("account", [
            network, stable, 1, None, root, digest("devices", [device]),
            digest("archiveKeys", []), [], dict(x25519History=public(n + 4)),
        ], n)
        return revision, device

    writer, issuer = account(1)
    genesis = record("genesis", [
        network, writer, digest("directory", [writer]), pin(41), roles, dict(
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
    ], 1)
    controls = [genesis]
    guests = []
    for n in (11, 21, 31):
        revision, _ = account(n)
        guests.append(revision)
        invite = record("netInvite", [
            network, digest("parents", [genesis]), writer, revision, roles, {},
        ], 3)
        frontier = [invite] if len(controls) == 1 else sorted([controls[-1], invite])
        change = record("netAccount", [
            network, digest("parents", frontier), revision, "replace", True, "future",
            b"\x01\x02", [], {},
        ], n)
        controls.extend([invite, change])
        if n == 21:
            controls.append(record("netRemove", [
                network, digest("parents", [change]), [writer], digest("account", endpoint(pin(n))),
                revision, [b""], roles + ["witnessed-runs"], {},
            ], 1))

    # An understood critical control makes the issuer's decision mandatory.
    parents = digest("parents", [controls[-1]])
    acceptance = signed(pin(6), "netAcceptRoot", [
        genesis, writer, endpoint(pin(1)), parents, [], {},
    ])
    controls.append(record("netAccount", [
        network, parents, writer, "replace", True, "root", endpoint(pin(6)) + acceptance, [], {},
    ], 1))
    tip = digest("network", sorted(controls))
    index = sha256(b"decision blob address").digest() + a + secret
    key = sha256(b"General decision index key").digest()
    nonce = bytes(range(108, 120))
    sealed = seal(key, nonce, b"lalia/general/index\0" + genesis, index)
    held, removed, opaque = guests
    assert opaque < removed < writer < held
    prefix = b"\x02" + public(35) + b"\x01"
    decisions = prefix + b"\x02" + public(5) + b"\x00"

    def share(data, writer_seed=pin(5)):
        revisions = [(held, None), (removed, None), (opaque, pin(35)), (writer, writer_seed)]
        return grant_vector("generalShare", issuer, pin(3), tip, key, sealed, genesis=genesis,
                            frontier=[controls[-1]], revisions=revisions, decisions=data,
                            index=index.hex(), index_key=key.hex(), index_nonce=nonce.hex(),
                            sealed_index=sealed.hex(), index_hash=sha256(sealed).hexdigest())

    grant = share(decisions)
    # Sign the malformed manifests too. Withholding the issuer also removes
    # its wrap and changes the audience and the remaining recipient's info.
    grant["reject"] = dict(held_issuer=share(prefix + b"\x00\x00", None)["blob"],
                           missing=share(decisions[:-1])["blob"],
                           trailing=share(decisions + b"\x00")["blob"])
    return grant


def epoch_grant_vector():
    first = 0x01020304050607
    number_key = derive(b"lalia/general/number\0" + handle)
    nonce = bytes(range(96, 108))
    number = seal(number_key, nonce, handle, first.to_bytes(8, "big"))
    payload = handle + number
    grant = grant_vector("generalEpoch", device, a_seed, controls, secret, payload,
                         first=first, number_key=number_key.hex(), number_nonce=nonce.hex(),
                         number=number.hex(), payload_hash=sha256(payload).hexdigest())
    # Pin BLAKE3(blob) without adding a Python dependency. Guard its exact
    # input here; the Rust vector test recomputes the address from the blob.
    if sha256(bytes.fromhex(grant["blob"])).hexdigest() != (
            "bffe1b77b1744896af3eced0c64c1f61714c3b724e9dbd91e6affe734a06fee4"):
        sys.exit("generalEpoch changed: recompute SHA-256 and BLAKE3 of the grant blob")
    address = bytes.fromhex("57c04899834fe920f285b7919ae9b0d224d97c7d9b0e471a4a763fe8cb33eb52")
    header = deposit_header({"epochGrant": address})
    deposit = len(header).to_bytes(2, "big") + header + post
    grant.update(address=address.hex(), deposit=deposit.hex())
    return grant


vectors = dict(
    genesis=genesis.hex(), event=event.hex(), plaintext=plaintext.hex(),
    content_key=content_key.hex(), archive_key=archive_key.hex(), link_key=link_key.hex(),
    post_nonce=post_nonce.hex(), archive_nonce=archive_nonce.hex(), link_nonce=link_nonce.hex(),
    post_aad=post_aad.hex(), wrap_aad=wrap_aad(post).hex(), post=post.hex(),
    archive_packet=archive.hex(), link_packet=link.hex(),
    epoch=dict(secret=secret.hex(), device=device.hex(), controls=controls.hex(),
               handle=handle.hex(), box_key=box_key.hex(), signer=a.hex(),
               deposit=deposit.hex(), local_envelope=envelope.hex()),
    hop=dict(recipient_secret=recipient_secret.hex(), recipient=recipient.public_bytes_raw().hex(),
             ephemeral_secret=ephemeral.private_bytes_raw().hex(), info=info.hex(),
             packet_key=hop_key.hex(), packet=hop_packet.hex(), envelope=hop_envelope.hex(),
             bad_signature=bad_signature.hex()),
    share=share_vector(),
    share_decisions=decision_vector(),
    epoch_grant=epoch_grant_vector(),
    reject_link=dict(wrapper=flip(link, 12).hex(), post=flip(link, 72).hex(),
                     rewrapped_post=rewrapped.hex()),
    exporter=dict(label="EXPORTER-lalia-general-wrap", a_seed=a_seed.hex(), b_seed=b_seed.hex(),
                  a_to_b=(genesis + a + b).hex(), b_to_a=(genesis + b + a).hex()),
)
output = json.dumps(vectors, indent=2) + "\n"
if sys.argv[1:] == ["--check"]:
    if Path(__file__).with_suffix(".json").read_bytes() != output.encode():
        sys.exit("general-seal.json differs from the generated vectors")
elif len(sys.argv) == 1:
    sys.stdout.write(output)
else:
    sys.exit(__doc__)
