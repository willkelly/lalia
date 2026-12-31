#!/usr/bin/env python3
"""Loopback only. Supply the kept directory and today's trial_peer."""
import runpy
import sqlite3
import sys
import tempfile
from contextlib import ExitStack, closing
from pathlib import Path

trial = runpy.run_path(str(Path(__file__).with_name("two-computer-trial.py")))
Side, Limit, Failed = (trial[k] for k in ("Side", "Limit", "Failed"))
APP28, = [row for row in trial["KEPT"] if row[0].startswith("2c29642f6")]
VERSIONS = [
    APP28[:3],
    ("ac243ee26b87f795db90a459698598720bb065d4",
     "b0508e01fde3dd157e011178fc969aeacbc8f1f30f625bdbd03d46981dee0881",
     "512b74d132a6ccd56f1e28da18c8c9a579fee01b9d4789a8e26c808ccbf65b58"),
    ("4f0c87658db1d10e3dfc2456efaeb25ae88056de",
     "a0f21e69e503469831bbf9668a733dcca8b752b0f8f694a578748ace9621e52d",
     "0e6fcefafc890e13806c88cfa2fc5fb8c5e7a2e6843c75a0bfdbffc3a64e6854"),
    ("3524f27c73328942f64771443b188e99b57ae5dc",
     "f8845723d62feb91f1ca34fb68af29afec65cedfdf5a1cf797f439fdfb168f07",
     "6960dd3dc7e7228c10f020d790f50524efc57f1330e80c4e2c03f2b68211d5c9"),
]


def check(ok, why):
    if not ok:
        raise Failed(why)


def run(old, new, mixed, stack):
    folder = Path(stack.enter_context(tempfile.TemporaryDirectory()))
    ports = trial["free_ports"]()

    def side(name, binary, pair):
        s = Side(name, folder, folder, program=binary, ports=pair)
        stack.callback(s.log.close)
        stack.callback(s.finish)
        return s

    # The writers take turns on the same port. They never run together.
    relay = side("relay", old, ports)
    a, b = (side(name, new, ports[::-1]) for name in ("Ada", "Bo"))
    relay.start()
    chat = relay.ask("create", relay.dir, relay.name)["chat"]
    posts = {}

    def ready(s):
        if s.process is None:
            s.start()
            s.ask("open", s.dir)
        show = s.ask("show", chat, 64)
        s.wait(lambda: s.frame and s.frame["rev"] >= s.rev and s.frame["show"] == show and (c := s.chat(chat))
               and not c["preparing"] and c["unread"] is not None and not c["unconfirmed"],
               Limit(60), "ready channel and delivery")

    def post(s):
        word = "chat" + s.name
        posts[s.ask("post", chat, word, word, "")["id"]] = word

    def view(s, alert=None):
        ready(s)
        s.wait(lambda: s.sizes.get(chat, 0) >= len(posts), Limit(60), "Chat through relay")
        rows = s.ask("dump", chat)
        check([(r["id"], r["text"]) for r in rows] == list(posts.items()), f"{s.name}: Chat rows")
        count = s.chat(chat)["unread"]
        check(count == len(posts) - ("chat" + s.name in posts.values()), f"{s.name}: unread {count}")
        if s.binary == new:
            check(s.chat(chat)["newer"] == mixed, "unknown feature warning")
            frame = s.frame
            check(frame["alerts"] == ([[alert, 1]] if alert else []) and
                  frame["rings"] == int(bool(alert)), f"{s.name}: alerts {frame['alerts']} rings {frame['rings']}")
            for word, count in (("opaqueplum", 0), ("chat", len(posts))):
                check(s.ask("records", "find", word) == count, f"{s.name}: search {word}")

    def signed(s):
        rows = s.ask("records", "signed")
        check(len({h for _, h, _ in rows}) == len(rows), "duplicate signed hash")
        return set(map(tuple, rows))

    def send(s, before, tags):
        post(s)
        ready(s)
        rows = signed(s)
        check(before <= rows and sorted(r[0] for r in rows - before) == [0] + tags * mixed, s.name)
        s.close()
        view(relay)
        return rows

    def receive(s, expected, alert=True):
        ready(s)
        limit, frame = Limit(60), s.frame
        while signed(s) != expected:
            s.wait(lambda: s.frame is not frame, limit, f"{s.name}: exact signed originals")
            frame = s.frame
        view(s, next(reversed(posts)) if alert else None)

    for s in (b, a):
        s.start()
        request = s.ask("prepare", s.dir, s.name, relay.ask("export"))
        s.ask("join", s.dir, relay.ask("admit", request["request"]))
        ready(s)
        s.ask("records", "notify")
        if s is b:
            s.close()

    if mixed:
        root = a.ask("records", "save", "first")
        original, = signed(a)
        for kind in ("format", "key", "feature"):
            a.ask("records", kind)
    first = send(a, set(), [8, 8, 8, 123])
    relay.close()
    with closing(sqlite3.connect((relay.dir / "lalia.sqlite3").as_uri() + "?mode=ro", uri=True)) as db:
        ids = db.execute("SELECT e.feature,r.id FROM entries e JOIN sync_records r ON r.record_no=e.record "
                         "WHERE e.mark=0 AND e.feature IN (8,123)")
        check(sorted((tag, h.hex()) for tag, h in ids) == sorted((t, h) for t, h, _ in first if t), "stored originals")
        # Ordinary originals have no materialized item. The required key
        # gets a Newer row on peers that know tag 8.
        rows = db.execute("SELECT feature,status,unread FROM items WHERE feature IN (8,123) UNION ALL "
                          "SELECT feature,0,count FROM entries WHERE feature IN (8,123) AND item IS NULL "
                          "AND mark=0 ORDER BY status")
        actual = list(rows)
        check(actual == [(8, 0, 0), (8, 0, 0), (8, 4, 0)] * (mixed and old.parent.name != "2c29642f6"),
              f"{old.parent.name}: counts and status {actual}")
    view(relay)
    receive(b, first)
    if mixed:
        b.ask("records", "save", "second")
    both = send(b, first, [8])
    receive(a, both)
    relay.close()
    if mixed:
        a.ask("records", "erase", root)
        after = signed(a)
        check(both - after == {original} and [r[0] for r in after - both] == [8], "offline erase")
        both = after
    ready(relay)
    ready(a)
    a.close()
    receive(b, both, alert=False)
    post(relay)
    view(relay)
    view(b, next(reversed(posts)))
    final = signed(b)
    check(both <= final and [r[0] for r in final - both] == [0], "relay reply and erase")
    b.close()
    relay.close()

    for binary in (new, old, new):
        relay.binary = binary
        if binary == old and old.parent.name != "3524f27c7":
            relay.start()
            answer = relay.ask("open", relay.dir, refusal=True)
            check("newer Lalia" in answer.get("error", ""), "form 7 must refuse form 9")
            relay.finish()
            continue
        view(relay)
        if binary == new:
            check(signed(relay) == final, "isolated upgrade changed signed originals")
        relay.close()
    print(old.parent.name, "mixed" if mixed else "Chat", len(final), "originals",
          sum(len(raw) // 2 for _, _, raw in final), "bytes")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    _, kept, new = sys.argv
    for peer, _ in trial["kept_programs"](Path(kept).absolute(), VERSIONS):
        for mixed in (False, True):
            with ExitStack() as stack:
                run(peer, Path(new).absolute(), mixed, stack)
            print("# pass 1", flush=True)
