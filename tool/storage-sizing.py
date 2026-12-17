#!/usr/bin/env python3
"""Size Lalia network text posts in logical file bytes (media excluded).

  python3 tool/storage-sizing.py measure /path/to/lalia-peer
  python3 tool/storage-sizing.py aggregate < counts.json
  python3 tool/storage-sizing.py aggregate --epochs 1 1 1 < counts.json

measure creates a disposable founder profile in TMPDIR. The real network
driver requires a loopback UDP bind, but has no contacts, relay or routes.
Only synthetic posts go over the local JSON interface. The 128-byte
scenario is not a measured average. Fresh keys make the profile
and JSON display file sizes vary between runs.

aggregate needs no peer. Feed it only sanitized JSON on stdin, a list of
[channel, representative UTF-8 bytes, count] buckets, for example:
  [["general",128,10000],["safe",1,40],["safe-header",0,280]]
Use integer lengths 1..16384 and nonnegative integer counts. Use length 0
only for safe-header. Count retained posts once, not once per copy. General
persists; Safe bodies normally last a week from first local receipt (unsent
originals can last longer). Count expired Safe bodies only as headers if
retained, normally until week eight; some ordering proofs last longer.

Projections use the position-26 sample (cea5c898 format) for each bucket, not a
simulation of a roster, retention or quotas. ID length, sequence and depth
can change sizes. --observations models other devices cited in each signed
post (0..8, assuming their sequence and depth are each 24..255).

General journal records include the grant ID. Add the detached numbered
grant once per distinct sender epoch held on each device. A writer starts
a new epoch on its next post after restart, a change of control set or
65,536 deposits. Counts of posts alone cannot determine epoch counts.
Repeat --epochs COUNT ACCOUNTS FRONTIER_IDS for groups of epochs with the
same sizes. For each epoch count distinct General reader accounts with a
certified history key at issuance (including the writer if eligible), not
devices. Count tips of that control set, not all controls. Each grant takes
405 + 80 × accounts + 32 × tips bytes. The example above models one founder
epoch, one eligible account and one tip (517 bytes).

Three copies assume the author and two replicas, with one confirmation at
the author. Safe forwarders can also save confirmations. Journal totals
exclude grants, the local profile, membership, head, latest writer checkpoints,
display evidence, compaction/repair space, filesystem allocation and caches.
"""

import argparse
import json
from pathlib import Path
import socket
import subprocess
import sys
import tempfile


def cbor_size(n):
    # Text and byte strings in this size range: CBOR length head + payload.
    return n + (1 if n < 24 else 2 if n < 256 else 3)


def body_size(length):
    # Channel::compose: byte string containing [client ID, text, [], {}].
    return cbor_size(1 + cbor_size(20) + cbor_size(length) + 2)


# Measured journal deltas for 128 bytes at position 26, minus the body.
# Stripping a Safe body leaves the signed header in the same journal frame.
# General includes the signed deposit (with epochGrant) and local key wrap.
BASE = {"general": 1196 - body_size(128), "safe": 603 - body_size(128)}
BASE["safe-header"] = BASE["safe"]
# network_log.rs frame + network.rs/general.rs delivery tag and event ID.
FRAME = 40
RECEIPT = FRAME + 1 + 32
# share.rs: issuer, frontier count, length-prefixed signed generalEpoch,
# handle and sealed first sequence (nonce, u64, tag). Wraps are per account.
GRANT_FIXED = 32 + 4 + 2 + 299 + 32 + 12 + 8 + 16
WRAP = 80
CONTROL_ID = 32


def aggregate(buckets, observations, epochs=()):
    if not isinstance(buckets, list):
        raise ValueError
    counts = dict.fromkeys(BASE, 0)
    sizes = dict.fromkeys(BASE, 0)
    text = 0
    # [device, sequence, event, depth] in the signed observations array.
    extra = observations * (1 + 34 + 2 + 34 + 2)
    for bucket in buckets:
        if not isinstance(bucket, list) or len(bucket) != 3:
            raise ValueError
        channel, length, count = bucket
        if (not isinstance(channel, str) or channel not in BASE
                or type(count) is not int or count < 0 or type(length) is not int
                or not 0 <= length <= 16384 or (length == 0) != (channel == "safe-header")):
            raise ValueError
        counts[channel] += count
        text += length * count
        body = body_size(length) if length else 0
        sizes[channel] += (BASE[channel] + extra + body) * count

    journal = sum(sizes.values())
    receipts = sum(counts.values()) * RECEIPT
    print(f"Projected journal bytes (cea5c898, position 26, 20-byte IDs, {observations} observations)")
    for channel in BASE:
        print(f"{channel}: {counts[channel]:,} records, "
              f"{sizes[channel]:,} bytes per copy before confirmation")
    print(f"Retained UTF-8 text: {text:,} bytes")
    print(f"One copy before confirmation: {journal:,}")
    print(f"Author delivery receipts ({RECEIPT} each): {receipts:,}")
    print(f"Author including receipts: {journal + receipts:,}")
    print(f"Three copies including author receipts: {3 * journal + receipts:,}")
    print("Additional per Safe forwarder with receipts for all Safe records: "
          f"{(counts['safe'] + counts['safe-header']) * RECEIPT:,}")
    print("Excludes media, sender grants and device overhead "
          "(profile, head, checkpoints, display, compaction).")
    print("Separate writer checkpoints (latest only): General = latest authored post's "
          f"journal size minus {FRAME} bytes ({BASE['general'] + body_size(128) + extra - FRAME:,} "
          f"for 128 UTF-8 bytes); Safe = {BASE['safe-header'] + extra:,} bytes.")
    print(f"Separate General grant bytes per sender epoch per copy: {GRANT_FIXED} + "
          f"{WRAP} × eligible accounts + {CONTROL_ID} × control frontier IDs.")
    if epochs:
        grants = sum(count * (GRANT_FIXED + WRAP * accounts + CONTROL_ID * tips)
                     for count, accounts, tips in epochs)
        print(f"General sender grants: {sum(count for count, _, _ in epochs):,} epochs, "
              f"{grants:,} bytes per copy, {3 * grants:,} bytes for three full copies.")
    # Display.on_time stores JSON arrays of 32 decimal bytes. Both channels
    # grew by about 116 bytes per additional displayed post in the sample.
    print("Separate display growth if all retained bodies passed the display point: "
          f"~{116 * (counts['general'] + counts['safe']):,} bytes per reader device.")


def request(peer, seq, op, **fields):
    command = dict(seq=seq, op=op, **fields)
    peer.stdin.write(json.dumps(command, ensure_ascii=False).encode() + b"\n")
    peer.stdin.flush()
    for line in peer.stdout:
        view = json.loads(line)
        if (view["online"] or view["routes"] or view["simulated"] or view["error"]
                or view.get("network_read_only") or view.get("network_warning")):
            raise RuntimeError(f"unexpected peer state during {op} at command {seq}")
        if view["seq"] == seq:
            return view["rows"]
    raise RuntimeError(f"peer stopped during {op} at command {seq}")


def sample(peer, profile):
    seq = 1
    if request(peer, seq, "snapshot"):
        raise RuntimeError("expected an empty profile")

    def size(name, optional=False):
        path = profile / ("network." + name)
        if optional and not path.exists():
            return 0
        return path.stat().st_size

    def journal():
        return size("journal", optional=True) + size("journal-b", optional=True)

    baseline = sum(path.stat().st_size for path in profile.iterdir() if path.is_file())
    print("Measured logical bytes, one offline writer, 20-byte client IDs, no media or delivery receipts")
    print(f"Empty device: {baseline} including head={size('head', optional=True)}, journal={journal()}, "
          f"General marker={size('general.stream')}, Safe marker={size('stream')}")
    print("channel  position  UTF-8  journal+  checkpoint  grant+  journal_total_for_channel")
    grants = {}
    for name, chat, prefix in [("General", "#general", "general."), ("Safe", "#safe-mode", "")]:
        start = previous = journal()
        # Hold body and ID length constant across the first CBOR integer boundary.
        for n, length in enumerate([128] * 26 + [1, 16384], 1):
            seq += 1
            client = f"0000000000000000-{seq:03d}"
            text = "x" if length == 1 else "é" * (length // 2)
            rows = request(peer, seq, "submit", id=client, chat=chat, text=text)
            row = next((r for r in rows if r["chat"] == chat and r["id"] == client), None)
            current = journal()
            if (not row or row["status"] != "queued" or row["text"] != text
                    or current <= previous):
                raise RuntimeError(f"missing offline post at command {seq}")
            files = {p: p.stat().st_size for p in (profile / "network.epochs").glob("*")
                     if p.is_file()}
            if len(files) != 1 or (grants and files != grants):
                raise RuntimeError("expected one shared General sender grant in network.epochs")
            added = sum(files.values()) - sum(grants.values())
            grants = files
            if n in (1, 2, 10, 23, 24, 25, 26, 27, 28):
                checkpoint = size(prefix + "stream")
                print(f"{name:7} {n:9} {length:6} {current-previous:9} "
                      f"{checkpoint:11} {added:7} {current-start:26}")
            previous = current
            if n in (1, 28):
                seq += 1
                request(peer, seq, "displayed", chat=chat, event_id=row["event_id"])
                if journal() != previous:
                    raise RuntimeError("display changed journal")
                if n == 1:
                    first_display = size(prefix + "display")
        print(f"{name} display file: {first_display} after 1, {size(prefix + 'display')} after 28")
    print(f"General sender grant (network.epochs): {sum(grants.values())} bytes "
          "for one epoch, one eligible account and one control frontier ID.")
    print(f"Final device head: {size('head')}. Checkpoints and display files replace prior values.")
    print(f"Projected: {RECEIPT} bytes per saved delivery receipt. "
          "Three full copies = 3 × (journal + grants) + author receipts, "
          "plus any Safe forwarder receipts.")


def measure(binary):
    with tempfile.TemporaryDirectory(prefix="lalia-size-") as tmp:
        root = Path(tmp).resolve()
        profile = root / "profile"
        env = {"HOME": str(root), "TMPDIR": str(root)}
        command = [binary.resolve(), profile]
        code = subprocess.check_output([*command, "network", "recovery-code"], cwd=root, env=env,
                                       stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        with socket.socket(type=socket.SOCK_DGRAM) as sock:
            sock.bind(("127.0.0.1", 0))
            address = f"127.0.0.1:{sock.getsockname()[1]}"
            subprocess.run([*command, "network", "create", address], cwd=root, env=env,
                           input=code, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, check=True)
        with subprocess.Popen(command, cwd=root, env=env, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as peer:
            sample(peer, profile)
            peer.communicate()
            if peer.returncode:
                raise RuntimeError("peer failed on exit")


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    modes = parser.add_subparsers(dest="mode", required=True)
    modes.add_parser("measure").add_argument("peer", type=Path)
    report = modes.add_parser("aggregate")
    report.add_argument("--observations", type=int, choices=range(9), default=0)
    report.add_argument("--epochs", type=int, nargs=3, action="append", default=[],
                        metavar=("COUNT", "ACCOUNTS", "FRONTIER_IDS"),
                        help="project separate General grants for this group of epochs (repeatable)")
    args = parser.parse_args()
    if args.mode == "aggregate":
        if any(count < 0 or accounts < 0 or tips < 1 for count, accounts, tips in args.epochs):
            parser.error("--epochs requires nonnegative counts and accounts and at least one tip")
        try:
            aggregate(json.load(sys.stdin), args.observations, args.epochs)
        except (ValueError, RecursionError):
            parser.error("expected sanitized JSON buckets on stdin; see --help for schema")
        return
    try:
        measure(args.peer)
    except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
        parser.error("peer or profile error; check the binary, loopback bind and scratch directory")
    except RuntimeError as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
