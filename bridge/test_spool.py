"""Synthetic collector tests; no Discord account, filesystem state or network."""

from hashlib import sha256
from itertools import product
import json
from multiprocessing import get_context
import os
from pathlib import Path
import sqlite3
import stat
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

if __package__:
    from .spool import Spool
else:
    from spool import Spool


def message(mid="9", **changes):
    return {
        "id": mid, "guild_id": "1", "channel_id": "2",
        "author": {"id": "4", "username": "Ada"},
        "content": "Hello", "timestamp": "2026-01-01T00:00:00Z",
        "edited_timestamp": None, "type": 0, "flags": 0, "attachments": [],
        **changes,
    }


def interrupt_write(directory, operation):
    """Run in a fresh process so os._exit skips cleanup and SQLite close."""
    spool = Spool(directory, "1")
    spool.catch_up("2", [message(str(i), content="committed" * 1000) for i in range(1, 9)])
    if operation in ("stored", "delete"):
        claim = spool.stage(spool.pending(), "aa", [(f"part-{i}." * 1500).encode().hex()
                                                    for i in range(1, 9)])
    db = spool._db
    # Spill dirty pages to disk before COMMIT so recovery needs the journal.
    db.execute("PRAGMA cache_size = 4")

    def crash(statement):
        if statement == "COMMIT":
            os._exit(23)

    db.set_trace_callback(crash)
    if operation == "stored":
        spool.finish(claim, b"stored")
    elif operation == "delete":
        spool.delete("2", list("1234567"))
    elif operation == "ack":
        spool.ack(spool.pending())
    elif operation == "older":
        spool.older("2", None, [message("10", content="uncommitted" * 10000)], spool.watermark())
    else:
        spool.catch_up("2", [message("9", content="uncommitted" * 10000)])


class SpoolTest(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name) / "private"
        self.spool = Spool(self.directory, "1")
        self.addCleanup(lambda: self.spool.close())

    def reopen(self, *, title_channels=()):
        self.spool.close()
        self.spool = Spool(self.directory, "1", title_channels=title_channels)

    def test_backfill_and_both_boundaries_commit_together(self):
        top = str(2**64 - 1)
        self.spool.older("2", None, [message(top), message("8")], 0)
        self.spool.delete("2", ["3"])
        for bad in ([message("2"), message("5", author={})], [message("2"), message("8")]):
            with self.assertRaises(ValueError):
                self.spool.older("2", "8", bad, 0)
        self.reopen()
        self.assertEqual(self.spool.before("2"), "8")
        self.assertEqual(self.spool.cursor("2"), top)
        self.assertEqual([row["message_id"] for row in self.spool.pending()], ["3", "8", top])
        self.spool.older("2", "8", [message("3"), message("2")], 0)
        with self.assertRaises(ValueError):
            self.spool.older("2", "8", [], 0)
        self.assertEqual(self.spool.before("2"), "2")
        self.spool.older("2", "2", [], 0)
        self.reopen()
        self.assertEqual(self.spool.before("2"), "0")
        self.assertIsNone(self.spool.before("4"))
        self.assertEqual([mid for mid, _ in self.spool.known_page("2", 1, top, 10)],
                         [top, "8", "2"])

    def test_signing_alternates_backfill_and_current_even_with_a_retained_export(self):
        def page(expected):
            rows = self.spool.pending(unsigned=True)
            self.assertEqual([int(row["message_id"]) for row in rows], expected)
            claim = self.spool.stage(rows, "aa", ["bb" if not r["deleted"] else None for r in rows])
            self.spool.hold(claim)

        self.spool.older("2", None, [message(str(i)) for i in range(200, 100, -1)], 0)
        self.spool.older("2", "101", [message(str(i)) for i in range(100, 0, -1)], 0)
        self.spool.ingest("2", message("201"))
        self.spool.delete("2", ["120"])
        page([120, 201])
        self.spool.ingest("3", message("202", channel_id="3"))
        page([i for i in range(101, 166) if i != 120])
        page([202])
        self.reopen()
        self.spool.delete("2", ["150"])
        page([150])
        page([*range(1, 30), *range(166, 201)])
        page(list(range(30, 94)))
        page(list(range(94, 101)))
        self.assertEqual(self.spool.pending(unsigned=True), [])
        self.assertEqual(self.spool.waiting(), 7)
        with self.assertRaises(ValueError):
            self.spool.unstage(self.spool.claims(1, held=True)[0])
        self.assertEqual(self.spool.waiting(), 7)

    def test_title_receipts_under_churn_restart_and_message_backlog(self):
        for case, events in enumerate(product(("ack", "reject", "restart", "replace"), repeat=3)):
            with self.subTest(events=events):
                channel = str(100 + case)
                scope = (channel,)
                self.reopen(title_channels=scope)
                self.spool.observe_title(channel, "first", 100)
                original = self.spool.pending()
                queued = "first"
                for tick, event in enumerate(events, 101):
                    if event == "replace":
                        queued = f"new-{tick}"
                        self.spool.observe_title(channel, queued, tick)
                    elif event == "restart":
                        self.reopen(title_channels=scope)
                    else:
                        if event == "reject":
                            log = self.assertLogs if queued == "first" else self.assertNoLogs
                            with log(level="WARNING"):
                                self.assertTrue(self.spool.refuse_future_title(original))
                        else:
                            self.spool.ack(original)
                        if queued == "first":
                            queued = None
                    self.assertEqual([r["channel_name"] for r in self.spool.pending()],
                                     [] if queued is None else [queued])
                # Even superseding a page during delivery spends its turn.
                self.reopen(title_channels=scope)
                self.spool.observe_title(channel, "next", 110)
                self.spool.ingest(channel, message("1", channel_id=channel))
                page = self.spool.pending()
                self.assertEqual([r["message_id"] for r in page], ["1"])
                self.spool.ack(page)
                self.spool.ingest(channel, message("2", channel_id=channel))
                title = self.spool.pending()
                self.assertEqual([r["channel_name"] for r in title], ["next"])
                self.spool.observe_title(channel, "last", 111)
                self.spool.ack(title)
                page = self.spool.pending()
                self.assertEqual([r["message_id"] for r in page], ["2"])
                self.spool.ack(page)
                self.assertEqual([r["channel_name"] for r in self.spool.pending()], ["last"])
                self.spool.ack(self.spool.pending())

    def test_empty_channels_keep_distinct_titles_across_restart_and_scope_changes(self):
        self.reopen(title_channels=("2", "3"))
        for channel in ("2", "3"):
            self.assertTrue(self.spool.observe_title(channel, "same", 12))
            self.assertEqual(self.spool.cursor(channel), "0")
        self.assertEqual(self.spool.watermark(), 0)
        with self.assertRaises(ValueError):
            self.spool.observe_title("4", "other", 13)
        self.reopen()
        self.assertEqual(self.spool.pending(), [])
        for channel in ("3", "2"):
            self.reopen(title_channels=(channel,))
            page = self.spool.pending()
            self.assertEqual(json.loads(json.dumps(page)), [{
                "guild_id": "1", "channel_id": channel, "observed_ms": 12,
                "channel_name": "same",
            }])
            self.spool.ack(page)
            self.assertEqual(self.spool.pending(), [])
        self.reopen(title_channels=("2", "3"))
        self.assertFalse(self.spool.observe_title("3", "same", 15))
        self.assertEqual(self.spool.pending(), [])

    def test_title_order_and_ack_require_exact_observation(self):
        self.reopen(title_channels=("2",))
        for bad in (0, -1, True, 1.0, "1"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.spool.observe_title("2", "start", bad)
        self.spool.observe_title("2", "start", 10)
        stale = self.spool.pending()
        self.assertFalse(self.spool.observe_title("2", "start", 20))
        self.assertFalse(self.spool.observe_title("2", "later", 19))
        self.assertFalse(self.spool.observe_title("2", "earlier", 20))
        self.assertEqual(self.spool.pending(), stale)
        self.assertTrue(self.spool.observe_title("2", "zulu", 20))
        self.assertTrue(self.spool.observe_title("2", "start", 21))
        self.reopen(title_channels=("2",))
        self.spool.ack(stale)
        original = self.spool.pending()
        self.assertEqual(original, [{**stale[0], "observed_ms": 21}])
        tampered = self.spool.pending()
        tampered[0]["channel_name"] = "changed"
        self.spool.ack(tampered)
        self.assertFalse(self.spool.observe_title("2", "invalid\n", 22))
        self.assertEqual(self.spool.pending(), original)
        self.spool.ack(original)
        self.assertEqual(self.spool.pending(), [])

    def test_reassertion_supersedes_another_collectors_intervening_rename(self):
        self.reopen(title_channels=("2",))
        peer = Spool(self.directory.with_name("peer"), "1", title_channels=("2",))
        self.addCleanup(peer.close)
        self.spool.observe_title("2", "lobby", 10, fresh=True)
        first = self.spool.pending()
        peer.observe_title("2", "parlor", 20, fresh=True)
        self.reopen(title_channels=("2",))
        self.assertTrue(self.spool.observe_title("2", "lobby", 30, fresh=True))
        self.spool.ack(first)
        latest = self.spool.pending()
        self.assertEqual(latest, [{**first[0], "observed_ms": 30}])
        self.assertGreater(latest[0]["observed_ms"], peer.pending()[0]["observed_ms"])
        self.spool.ack(latest)
        self.assertEqual(self.spool.pending(), [])

    def test_only_fresh_gets_advance_durable_per_channel_time_on_rollback(self):
        self.reopen(title_channels=("2", "3"))
        self.spool.observe_title("2", "zulu", 50, fresh=True)
        self.spool.ack(self.spool.pending())
        self.reopen(title_channels=("2", "3"))
        self.assertFalse(self.spool.observe_title("2", "stale", 40))
        self.assertTrue(self.spool.observe_title("2", "alpha", 40, fresh=True))
        first = self.spool.pending()
        self.assertEqual(first[0]["observed_ms"], 51)
        self.assertTrue(self.spool.observe_title("2", "aardvark", 51, fresh=True))
        self.spool.ack(first)
        self.assertFalse(self.spool.observe_title("2", "stale", 51))
        self.assertEqual(self.spool.pending()[0]["observed_ms"], 52)
        self.spool.ack(self.spool.pending())
        self.spool.observe_title("3", "other", 40, fresh=True)
        self.assertEqual(self.spool.pending()[0]["observed_ms"], 40)

    def test_title_churn_and_message_backlog_take_turns(self):
        self.reopen(title_channels=("2",))
        self.spool.catch_up("2", [message(str(i)) for i in range(1, 66)])
        self.spool.observe_title("2", "first", 1)
        page = self.spool.pending()
        self.assertEqual(len(page), 64)
        self.spool.ack(page)
        title = self.spool.pending()
        self.assertEqual([row["channel_name"] for row in title], ["first"])
        self.spool.observe_title("2", "renamed", 2)
        self.spool.ack(title)
        last = self.spool.pending()
        self.assertEqual([row["message_id"] for row in last], ["65"])
        self.spool.ack(last)
        self.assertEqual(self.spool.pending()[0]["channel_name"], "renamed")
        self.assertEqual(self.spool.cursor("2"), "65")

    def test_future_title_quarantine_survives_restart_without_pinning_the_clock(self):
        self.reopen(title_channels=("2", "3"))
        self.spool.observe_title("2", "lobby", 2**60, fresh=True)
        future = self.spool.pending()
        self.spool.observe_title("3", "other", 30)
        with self.assertLogs(level="WARNING"):
            self.spool.refuse_future_title(future)
        self.reopen(title_channels=("2", "3"))
        self.assertEqual([r["channel_id"] for r in self.spool.pending()], ["3"])
        self.spool.ack(self.spool.pending())
        self.spool.ack(future)
        self.assertFalse(self.spool.observe_title("2", "lobby", 2**60))
        self.assertEqual(self.spool.pending(), [])
        self.assertTrue(self.spool.observe_title("2", "lobby", 40, fresh=True))
        corrected = self.spool.pending()
        self.assertEqual(corrected, [{**future[0], "observed_ms": 40}])
        with self.assertNoLogs(level="WARNING"):
            self.spool.refuse_future_title(future)
        self.assertEqual(self.spool.pending(), corrected)
        self.spool.ack(corrected)
        self.assertFalse(self.spool.observe_title("2", "stale", 39))
        self.assertEqual(self.spool.pending(), [])

    def test_normalized_backfill_record_and_private_files(self):
        sentinel = "private-fixture.invalid"
        raw = message(
            author={"id": "4", "username": "Ada", "avatar": sentinel},
            message_reference={"message_id": "8", "channel_id": "2"},
            referenced_message={"content": sentinel}, embeds=[{"url": sentinel}],
            attachments=[{
                "id": "5", "filename": "note.txt", "size": 12,
                "content_type": "text/plain", "url": "https://" + sentinel,
                "proxy_url": "https://" + sentinel, "description": sentinel,
            }],
            reactions=[{"emoji": {"id": None, "name": "👍"}, "count": 1, "me": True}],
            pinned=False, message_count=2, member_count=1,
        )
        del raw["guild_id"]  # REST uses the bound guild.
        self.spool.catch_up("2", [raw])
        self.assertEqual(json.loads(json.dumps(self.spool.pending())), [{
            "guild_id": "1", "channel_id": "2", "message_id": "9",
            "author_id": "4", "author_name": "Ada", "content": "Hello",
            "timestamp": "2026-01-01T00:00:00Z", "edited_timestamp": None,
            "reference_id": "8", "type": 0, "flags": 0,
            "attachments": [{"id": "5", "filename": "note.txt", "size": 12,
                             "content_type": "text/plain"}],
            "pinned": False, "message_count": 2, "member_count": 1,
            "reactions": [{"emoji": "👍", "count": 1}], "deleted": False,
        }])
        self.assertEqual(stat.S_IMODE(self.directory.stat().st_mode), 0o700)
        for file in self.directory.iterdir():
            self.assertEqual(stat.S_IMODE(file.stat().st_mode), 0o600)
            self.assertNotIn(sentinel.encode(), file.read_bytes())

    def test_private_storage_and_binding_fail_closed(self):
        with self.assertRaises(ValueError):
            Spool(self.directory, "2")
        alias = self.directory.with_name("alias")
        alias.symlink_to(self.directory, target_is_directory=True)
        with self.assertRaises(PermissionError):
            Spool(alias, "1")
        self.directory.chmod(0o755)
        with self.assertRaises(PermissionError):
            Spool(self.directory, "1")

    def test_open_rejects_sqlite_canonicalization_to_another_database(self):
        self.spool.ingest("2", message())
        self.spool.close()
        path = self.directory / "spool.sqlite3"
        saved = self.directory / "saved.sqlite3"
        other = self.directory.with_name("other")
        peer = Spool(other, "1")
        peer.close()
        connect = sqlite3.connect

        def redirected(database):
            path.rename(saved)
            path.symlink_to(other / "spool.sqlite3")
            return connect(database)

        try:
            with patch.object(sqlite3, "connect", side_effect=redirected):
                with self.assertRaises(PermissionError):
                    Spool(self.directory, "1")
        finally:
            path.unlink()
            saved.rename(path)
        self.spool = Spool(self.directory, "1")
        self.assertEqual(self.spool.pending()[0]["message_id"], "9")

    def test_open_rejects_replacement_between_validation_and_connect(self):
        self.spool.ingest("2", message())
        self.spool.close()
        path = self.directory / "spool.sqlite3"
        saved = self.directory / "saved.sqlite3"
        connect = sqlite3.connect
        opened = []

        def replaced(database):
            path.rename(saved)
            path.touch(mode=0o600)
            db = connect(database)
            opened.append(db)
            return db

        try:
            with patch.object(sqlite3, "connect", side_effect=replaced):
                with self.assertRaises(PermissionError):
                    Spool(self.directory, "1")
            with self.assertRaises(sqlite3.ProgrammingError):
                opened[0].execute("SELECT 1")
        finally:
            path.unlink()
            saved.rename(path)
        self.spool = Spool(self.directory, "1")
        self.assertEqual(self.spool.pending()[0]["message_id"], "9")

    def test_multiple_open_spools_survive_peer_restart(self):
        peer = Spool(self.directory, "1")
        self.addCleanup(peer.close)
        self.spool.ingest("2", message())
        peer.close()
        peer = Spool(self.directory, "1")
        self.addCleanup(peer.close)
        self.assertEqual(peer.pending(), self.spool.pending())
        self.spool.ack(self.spool.pending())
        self.assertEqual(peer.pending(), [])

    def test_open_rejects_private_directory_replacement(self):
        self.spool.ingest("2", message())
        self.spool.close()
        saved = self.directory.with_name("saved-private")
        connect = sqlite3.connect

        def replaced(database):
            self.directory.rename(saved)
            self.directory.mkdir(mode=0o700)
            return connect(database)

        try:
            with patch.object(sqlite3, "connect", side_effect=replaced):
                with self.assertRaises(PermissionError):
                    Spool(self.directory, "1")
        finally:
            (self.directory / "spool.sqlite3").unlink()
            self.directory.rmdir()
            saved.rename(self.directory)
        self.spool = Spool(self.directory, "1")
        self.assertEqual(self.spool.pending()[0]["message_id"], "9")

    def test_only_committed_rest_pages_advance_numeric_cursor(self):
        self.assertTrue(self.spool.ingest("2", message("99")))
        self.assertEqual(self.spool.cursor("2"), "0")
        self.spool.catch_up("2", [message("10"), message(), message("10")])
        self.spool.catch_up("2", [])
        self.spool.catch_up("2", [message()])
        self.spool.ingest("3", message(channel_id="3"))
        self.reopen()
        self.assertEqual(self.spool.cursor("2"), "10")
        self.assertEqual(self.spool.cursor("3"), "0")
        page = self.spool.pending()
        self.assertEqual([(r["channel_id"], r["message_id"]) for r in page],
                         [("2", "9"), ("2", "10"), ("2", "99")])
        self.spool.ack(page)
        self.assertEqual([(r["channel_id"], r["message_id"]) for r in self.spool.pending()],
                         [("3", "9")])
        self.spool.catch_up("2", [message("99")])
        self.assertEqual(self.spool.cursor("2"), "99")

    def test_known_pages_across_delivery_deletion_and_decimal_widths(self):
        maximum = 2**64 - 1
        self.spool.catch_up("2", [message(i) for i in ("8", "9", "11", str(maximum))])
        self.spool.ack(self.spool.pending())
        self.spool.ingest("2", message("10"))
        self.spool.ingest("3", message("12", channel_id="3"))
        self.spool.delete("2", ["8", "11"])

        def ids(channel, low, high, limit=100):
            return [mid for mid, _ in self.spool.known_page(channel, low, high, limit)]

        self.assertEqual(ids("2", 9, "10"), ["10", "9"])
        self.assertEqual(ids("2", "10", 9), [])
        self.assertEqual(ids("2", str(maximum - 1), maximum), [str(maximum)])
        self.assertEqual(ids("2", 0, maximum, 2), [str(maximum), "10"])
        self.spool.ack(self.spool.pending())
        self.reopen()
        self.assertEqual(ids("2", "0", maximum), [str(maximum), "10", "9"])
        self.assertEqual(ids("3", 12, "12"), ["12"])
        for bad in (True, -1, 1.5, "1e2", str(maximum + 1)):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.spool.known_page("2", 0, bad, 100)

    def test_revisiting_live_only_rows_neither_skips_history_nor_deletes_new_edits(self):
        for mid in ("10", "11", "12"):
            self.spool.ingest("2", message(mid))
        through = self.spool.watermark()
        self.spool.ack(self.spool.pending())
        edit = {"content": "edited", "edited_timestamp": "2026-01-01T01:00:00Z"}
        self.spool.ingest("2", message("10", **edit))
        self.spool.catch_up("2", [message("12", **edit)], advance=False)
        self.spool.finish_batch("2", None, ["10", "11"], through)
        self.reopen()
        self.assertEqual(self.spool.cursor("2"), "0")
        self.assertEqual([(row["message_id"], row.get("content")) for row in self.spool.pending()],
                         [("10", "edited"), ("11", None), ("12", "edited")])

    def test_sweep_progress_and_confirmed_deletions_commit_together(self):
        maximum = 2**64 - 1
        self.spool.catch_up("2", [message(), message("10")])
        through = self.spool.watermark()
        self.spool.finish_batch("2", maximum - 1, [], through)
        self.reopen()
        self.assertEqual(self.spool.sweep_high("2"), maximum - 1)
        self.assertEqual(self.spool.sweep_high("3"), maximum)
        with self.assertRaises(ValueError):
            self.spool.finish_batch("2", maximum + 1, ["10"], through)
        self.reopen()
        self.assertEqual(self.spool.sweep_high("2"), maximum - 1)
        self.assertFalse(self.spool.pending()[1]["deleted"])
        self.spool.finish_batch("2", 9, ["10"], through)
        self.reopen()
        self.assertEqual(self.spool.sweep_high("2"), 9)
        self.assertTrue(self.spool.pending()[1]["deleted"])
        self.assertEqual(self.spool.cursor("2"), "10")
        self.spool.finish_batch("2", None, [], through)
        self.reopen()
        self.assertEqual(self.spool.sweep_high("2"), maximum)

    def test_stale_rest_reads_cannot_replace_newer_unversioned_metadata(self):
        stale = message(pinned=False)
        self.spool.ingest("2", stale)
        through = self.spool.watermark()
        self.spool.ingest("2", message(pinned=True))
        live = self.spool.pending()
        self.spool.ingest("2", stale, through=through)
        self.assertEqual(self.spool.pending(), live)
        self.spool.ack(live)
        self.spool.catch_up("2", [stale, message("10")], through=through)
        self.assertEqual(self.spool.cursor("2"), "10")
        self.assertEqual([row["message_id"] for row in self.spool.pending()], ["10"])

    def test_two_collectors_share_wire_identity_but_not_state(self):
        peer = Spool(self.directory.with_name("peer"), "1")
        self.addCleanup(peer.close)
        raw = message(str(2**64 - 1))
        self.spool.catch_up("2", [raw])
        peer.ingest("2", raw)
        self.assertEqual(self.spool.pending(), peer.pending())
        self.spool.ack(self.spool.pending())
        self.assertEqual(self.spool.pending(), [])
        self.assertEqual(peer.cursor("2"), "0")
        self.assertEqual(peer.pending()[0]["message_id"], raw["id"])
        self.assertEqual(self.spool.cursor("2"), raw["id"])

    def test_failed_batches_roll_back_body_outbox_and_cursor(self):
        self.spool.catch_up("2", [message()])
        self.spool.ack(self.spool.pending())
        edit = message(content="Changed", edited_timestamp="2026-01-01T01:00:00Z")
        with self.assertRaises(ValueError):
            self.spool.catch_up("2", [edit, message("10"), {"id": "11"}])
        with self.assertRaises(ValueError):
            self.spool.delete("2", ["9", "bad"])
        self.reopen()
        self.assertEqual(self.spool.cursor("2"), "9")
        self.assertEqual(self.spool.pending(), [])
        self.spool.catch_up("2", [edit, message("10")])
        self.assertEqual([r["content"] for r in self.spool.pending()], ["Changed", "Hello"])

    def test_sqlite_full_preserves_outbox_and_cursor_for_retry(self):
        self.spool.catch_up("2", [message()])
        original = self.spool.pending()
        edit = message(content="Changed", edited_timestamp="2026-01-01T01:00:00Z")
        page = [edit, message("10", content="x" * 200000)]
        db = self.spool._db
        pages, = db.execute("PRAGMA page_count").fetchone()
        db.execute(f"PRAGMA max_page_count = {pages}")
        with self.assertRaises(sqlite3.OperationalError) as caught:
            self.spool.catch_up("2", page)
        self.assertEqual(caught.exception.sqlite_errorcode, sqlite3.SQLITE_FULL)
        self.assertEqual(self.spool.pending(), original)
        self.reopen()
        self.assertEqual(self.spool.cursor("2"), "9")
        self.assertEqual(self.spool.pending(), original)
        self.spool.catch_up("2", page)
        self.spool.ack(original)
        self.assertEqual(self.spool.cursor("2"), "10")
        self.assertEqual([r["content"] for r in self.spool.pending()],
                         ["Changed", page[1]["content"]])

    def test_delete_erases_every_staged_edit_and_attachment_in_only_its_source(self):
        def stage():
            rows = self.spool.pending(unsigned=True)
            return self.spool.stage(rows, "ab", [json.dumps(r).encode().hex() for r in rows])

        def observation(label, edited=None):
            return message(content=f"body-{label}", edited_timestamp=edited,
                           attachments=[{"id": "13", "size": 48, "filename": f"{label}.png",
                                         "url": "https://fixture.invalid/unretained-url"}])

        self.spool.catch_up("2", [observation("plum"), message("10", content="sibling")])
        first = stage()
        self.spool.hold(first)
        self.spool.ingest("2", observation("orchid", "2026-01-01T01:00:00Z"))
        second = stage()
        self.spool.ingest("3", message(channel_id="3", content="other-source"))
        other = stage()
        database = self.directory / "spool.sqlite3"
        before = database.read_bytes()
        private = (b"body-plum", b"plum.png", b"body-orchid", b"orchid.png")
        for marker in private:
            self.assertIn(marker, before)
        self.assertNotIn(b"unretained-url", before)
        self.spool.delete("2", ["9"])
        self.reopen()
        self.assertEqual(list(self.directory.iterdir()), [database])
        after = database.read_bytes()
        for marker in private:
            self.assertNotIn(marker, after)
        self.assertIsNone(self.spool.signed(first))
        self.assertIsNone(self.spool.signed(second))
        self.assertIn(b"other-source", bytes.fromhex(self.spool.signed(other)["parts"][0]))
        self.spool.ack(self.spool.pending(unsigned=True))
        removed, sibling = self.spool.signed(first)["parts"]
        self.assertIsNone(removed)
        self.assertIn(b"sibling", bytes.fromhex(sibling))
        self.assertEqual(self.spool.signed(second)["parts"], [None])

    def test_ack_cannot_discard_delivery_when_journal_write_fails(self):
        self.spool.catch_up("2", [message()])
        page = self.spool.pending()
        # Block creation of SQLite's rollback journal, even when run as root.
        journal = self.directory / "spool.sqlite3-journal"
        journal.mkdir()
        with self.assertRaises(sqlite3.OperationalError) as caught:
            self.spool.ack(page)
        self.assertIn(caught.exception.sqlite_errorcode & 0xff,
                      (sqlite3.SQLITE_CANTOPEN, sqlite3.SQLITE_IOERR))
        journal.rmdir()
        self.reopen()
        self.assertEqual(self.spool.pending(), page)
        self.spool.ack(page)
        self.assertEqual(self.spool.pending(), [])

    def test_crash_during_page_or_ack_recovers_committed_outbox(self):
        for operation in ("catch_up", "older", "ack", "stored", "delete"):
            with self.subTest(operation=operation):
                self.spool.close()
                self.directory = self.directory.with_name(operation)
                child = get_context("spawn").Process(
                    target=interrupt_write, args=(self.directory, operation))
                child.start()
                child.join()
                self.assertEqual(child.exitcode, 23)
                self.assertTrue((self.directory / "spool.sqlite3-journal").stat().st_size)
                database = self.directory / "spool.sqlite3"
                interrupted = database.read_bytes()
                self.spool = Spool(self.directory, "1")
                self.assertNotEqual(database.read_bytes(), interrupted)
                self.assertEqual(self.spool.cursor("2"), "8")
                self.assertIsNone(self.spool.before("2"))
                page = self.spool.pending()
                self.assertEqual([r["message_id"] for r in page], list("12345678"))
                self.assertTrue(all(r["content"] == "committed" * 1000 for r in page))
                if operation in ("stored", "delete"):
                    claim, = self.spool.claims(1)
                    original = [(f"part-{i}." * 1500).encode().hex() for i in range(1, 9)]
                    self.assertEqual(self.spool.signed(claim)["parts"], original)
                    if operation == "delete":
                        self.spool.delete("2", list("1234567"))
                        self.reopen()
                        self.assertIsNone(self.spool.signed(claim))
                        self.assertNotIn(b"part-1.", database.read_bytes())
                        self.assertIn(b"part-8.", database.read_bytes())
                        deletes = self.spool.pending(unsigned=True)
                        tombstones = self.spool.stage(deletes, "bb", [None] * 7)
                        self.spool.finish(tombstones, b"stored")
                        self.assertEqual(self.spool.signed(claim)["parts"], [None] * 7 + original[-1:])
                    self.spool.finish(claim, b"stored")
                    self.assertNotIn(b"part-8.", database.read_bytes())
                    self.assertFalse((self.directory / "spool.sqlite3-journal").exists())
                else:
                    self.spool.ack(page)
                self.reopen()
                self.assertEqual(self.spool.pending(), [])

    def test_reject_invalid_or_conflicting_identity_and_redact_errors(self):
        self.spool.ingest("2", message())
        for bad in ("", "0", "01", "-5", "１", "1\n", str(2**64), 5, None):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.spool.ingest("2", message(id=bad))
        secret = "sensitive-fixture"
        for fields in (
            {"guild_id": "3"}, {"channel_id": "3"},
            {"author": {"id": "7", "username": secret}},
            {"timestamp": secret}, {"edited_timestamp": secret},
            {"message_reference": {"message_id": secret}},
            {"attachments": [{"id": secret}]},
        ):
            with self.subTest(fields=fields):
                with self.assertRaises(ValueError) as caught:
                    self.spool.ingest("2", message(content=secret, **fields))
                self.assertNotIn(secret, str(caught.exception))
        self.assertEqual(self.spool.pending()[0]["content"], "Hello")

    def test_partial_gateway_event_requests_fill_and_keeps_body(self):
        self.assertFalse(self.spool.ingest("2", {"id": "8", "content": "partial"}))
        self.spool.ingest("2", message())
        edit = message(edited_timestamp="2026-01-01T00:00:01Z", content="")
        for field in ("content", "author", "timestamp"):
            partial = edit.copy()
            del partial[field]
            self.assertFalse(self.spool.ingest("2", partial))
            self.assertEqual(self.spool.pending()[0]["content"], "Hello")
        self.assertTrue(self.spool.ingest("2", edit))
        self.assertEqual(self.spool.pending()[0]["content"], "")
        self.assertEqual(self.spool.cursor("2"), "0")

    def test_retry_after_restart_and_out_of_order_edits(self):
        self.spool.ingest("2", message())
        first = self.spool.pending()
        self.reopen()
        self.assertEqual(self.spool.pending(), first)
        newest = message(content="latest", edited_timestamp="2026-01-01T01:00:00.01+01:00")
        self.spool.ingest("2", newest)
        self.spool.ack(first)
        self.spool.ack(first)
        older = message(content="older", edited_timestamp="2026-01-01T00:00:00.009Z")
        self.spool.catch_up("2", [older, message()])
        self.assertEqual([r["content"] for r in self.spool.pending()], ["latest"])
        current = self.spool.pending()
        self.assertTrue(self.spool.ingest("2", newest))
        self.spool.ack(current)
        self.reopen()
        replay = {**newest, "edited_timestamp": "2026-01-01T00:00:00.010Z"}
        del replay["attachments"]
        self.spool.catch_up("2", [newest, older, replay])
        self.assertEqual(self.spool.pending(), [])

    def test_equal_revision_does_not_mix_bodies_or_strip_optional_fields(self):
        original = message(pinned=True, attachments=[{"id": "11", "filename": "a", "size": 5}])
        self.spool.ingest("2", original)
        self.spool.ingest("2", message(content="conflicting"))
        self.assertEqual(self.spool.pending()[0]["content"], "Hello")
        edit = message(content="later", edited_timestamp="2026-01-01T01:00:00Z")
        del edit["attachments"]
        self.spool.ingest("2", edit)
        row, = self.spool.pending()
        self.assertEqual(row["content"], "later")
        self.assertTrue(row["pinned"])
        self.assertEqual(row["attachments"], [{**original["attachments"][0], "content_type": None}])

    def test_profile_rename_does_not_republish_pending_or_compacted_messages(self):
        original = message(pinned=False)
        renamed = message(pinned=False, author={"id": "4", "username": "Ada", "global_name": "Bea"})
        self.spool.ingest("2", original)
        offered = self.spool.pending()
        self.spool.catch_up("2", [renamed])
        self.assertEqual(self.spool.pending(), offered)
        self.spool.ack(offered)
        self.reopen()
        self.spool.ingest("2", renamed)
        self.spool.catch_up("2", [renamed], advance=False)
        self.assertEqual(self.spool.pending(), [])

        # The next actual edit takes a new snapshot of the display name.
        edit = {**renamed, "edited_timestamp": "2026-01-02T00:00:00Z", "content": "edited"}
        self.spool.catch_up("2", [edit])
        self.spool.ingest("2", {**edit, "author": original["author"], "pinned": True})
        row, = self.spool.pending()
        self.assertEqual((row["author_name"], row["content"], row["pinned"]), ("Bea", "edited", True))

    def test_legacy_name_inclusive_hash_upgrades_without_publishing_an_exact_replay(self):
        self.spool.catch_up("2", [message(), message("10")])
        rows = self.spool.pending()
        self.spool.ack(rows)
        with self.spool._db as db:
            for row in rows:
                old = {
                    "timestamp": row["timestamp"],
                    "edited_timestamp": row["edited_timestamp"],
                    "author_hash": sha256(row["author_id"].encode()).hexdigest(),
                    "content_hash": sha256(row["content"].encode()).hexdigest(),
                    "row_hash": sha256(json.dumps(row, sort_keys=True).encode()).hexdigest(),
                }
                db.execute("UPDATE messages SET payload = ? WHERE sequence = ?",
                           (json.dumps(old), row.sequence))
        self.spool.catch_up("2", [message()])
        self.reopen()
        self.spool.ingest("2", message(author={"id": "4", "username": "Bea"}))
        self.assertEqual(self.spool.pending(), [])

        # A non-matching legacy hash cannot rule out a changed attachment.
        changed = message("10", attachments=[{"id": "11", "filename": "a", "size": 5}])
        self.spool.catch_up("2", [changed])
        update, = self.spool.pending()
        self.assertEqual(update["attachments"][0]["filename"], "a")
        self.spool.ack([update])
        self.spool.ingest("2", {**changed, "author": {"id": "4", "username": "Bea"}})
        self.assertEqual(self.spool.pending(), [])

    def test_ack_prunes_private_fields_but_recognizes_replays_edits_and_deletes(self):
        original = message(
            content="discard-body-" * 1000, author={"id": "4", "username": "discard-name"},
            attachments=[{"id": "11", "filename": "discard-filename", "size": 5}],
            reactions=[{"emoji": {"name": "discard-emoji"}, "count": 1}],
            pinned=True,
        )
        self.spool.ingest("2", original)
        page = self.spool.pending()
        self.spool.ack(page)
        self.reopen()
        for file in self.directory.iterdir():
            self.assertNotIn(b"discard-", file.read_bytes())
        self.spool.catch_up("2", [original, message(content="conflicting")])
        with self.assertRaisesRegex(ValueError, "identity"):
            self.spool.ingest("2", message(author={"id": "5", "username": "changed"}))
        edit = message(content="new", edited_timestamp="2026-01-01T01:00:00Z")
        del edit["attachments"]
        self.assertFalse(self.spool.ingest("2", edit))
        self.assertEqual(self.spool.pending(), [])
        edit["attachments"] = []
        self.assertTrue(self.spool.ingest("2", edit))
        self.spool.ack(page)
        row, = self.spool.pending()
        self.assertEqual(row["content"], "new")
        self.assertEqual(row["attachments"], [])
        self.assertFalse(any("hash" in key for key in row))
        self.spool.ack([row])
        self.spool.delete("2", ["9"])
        self.assertTrue(self.spool.pending()[0]["deleted"])

    def test_open_compacts_legacy_acknowledgments_and_preserves_pending_tokens(self):
        raw = message(content="legacy-private-body")
        self.spool.catch_up("2", [raw, message("10")])
        self.spool.delete("2", ["11"])
        page = self.spool.pending()
        self.spool.close()
        self.directory = self.directory.with_name("legacy")
        self.directory.mkdir(mode=0o700)
        path = self.directory / "spool.sqlite3"
        path.touch(mode=0o600)
        db = sqlite3.connect(path)
        try:
            with db:
                db.execute("""
                    CREATE TABLE messages (
                        sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                        channel TEXT NOT NULL, message TEXT NOT NULL, payload TEXT NOT NULL,
                        pending INTEGER NOT NULL DEFAULT 1, UNIQUE (channel, message)
                    )
                """)
                db.executemany("INSERT INTO messages VALUES (?, ?, ?, ?, ?)", [
                    (r.sequence, "2", r["message_id"], json.dumps(r), r["message_id"] == "10")
                    for r in page
                ])
        finally:
            db.close()
        self.spool = Spool(self.directory, "1")
        for file in self.directory.iterdir():
            self.assertNotIn(b"legacy-private-body", file.read_bytes())
        self.spool.catch_up("2", [raw, message("11")])
        self.assertEqual([mid for mid, _ in self.spool.known_page("2", 0, 11, 2)], ["10", "9"])
        self.assertEqual(self.spool.pending(), [page[1]])
        self.spool.ack([page[1]])
        self.assertEqual(self.spool.pending(), [])

    def test_identical_payload_with_new_revision_needs_fresh_ack(self):
        self.spool.ingest("2", message(pinned=False))
        first = self.spool.pending()
        self.spool.ingest("2", message(pinned=True))
        self.spool.ack(self.spool.pending())
        self.spool.ingest("2", message(pinned=False))
        self.spool.ack(first)
        self.assertEqual(self.spool.pending(), first)
        self.spool.ack(self.spool.pending())
        self.assertEqual(self.spool.pending(), [])

    def test_delete_before_or_after_receipt_absorbs_replays_and_prunes_body(self):
        body = "prune-this-synthetic-body"
        self.spool.ingest("2", message(content=body))
        stale = self.spool.pending()
        self.spool.delete("2", ["9", "10", "9"])
        self.spool.ack(stale)
        self.reopen()
        self.assertEqual(self.spool.cursor("2"), "0")
        self.assertEqual(self.spool.pending(), [
            {"guild_id": "1", "channel_id": "2", "message_id": mid, "deleted": True}
            for mid in ("9", "10")
        ])
        self.spool.ack(self.spool.pending())
        self.spool.delete("2", ["9"])
        self.spool.catch_up("2", [message("10"), message(content=body)])
        self.assertTrue(self.spool.ingest("2", message(edited_timestamp="2026-01-01T01:00:00Z")))
        self.assertEqual(self.spool.cursor("2"), "10")
        self.assertEqual(self.spool.pending(), [])
        for file in self.directory.iterdir():
            self.assertNotIn(body.encode(), file.read_bytes())

    def test_ordered_pages_bounded_by_channel_and_encoded_bytes(self):
        self.spool.catch_up("2", [message(str(i)) for i in range(1, 68)])
        self.spool.catch_up("3", [message(str(i), channel_id="3", content="🙂" * 4000)
                                  for i in range(1, 19)])
        self.assertEqual(len(self.spool.pending()), 64)
        received = []
        while page := self.spool.pending():
            self.assertEqual(len({row["channel_id"] for row in page}), 1)
            self.assertLessEqual(len(json.dumps(page).encode()), 256 * 1024)
            received.extend((r["channel_id"], int(r["message_id"])) for r in page)
            self.spool.ack(page)
            self.spool.ack(page)
        self.assertEqual(received, [("2", i) for i in range(1, 68)]
                         + [("3", i) for i in range(1, 19)])
        with self.assertRaises(ValueError):
            self.spool.catch_up("2", [message("68", content="x" * 256 * 1024)])
        self.assertEqual(self.spool.cursor("2"), "67")
        self.assertEqual(self.spool.pending(), [])

    def test_oldest_revision_selects_channel_before_numeric_limit(self):
        self.spool.ingest("3", message("1", channel_id="3"))
        self.spool.ingest("2", message(str(2**64 - 1)))
        self.spool.ingest("3", message("1", channel_id="3", pinned=True))
        for i in reversed(range(1, 65)):
            self.spool.ingest("2", message(str(i)))
        page = self.spool.pending()
        self.assertEqual([(r["channel_id"], int(r["message_id"])) for r in page],
                         [("2", i) for i in range(1, 65)])
        self.spool.ack(page)
        last, = self.spool.pending()
        self.assertEqual(last["message_id"], str(2**64 - 1))
        self.spool.ack([last])
        self.assertEqual(self.spool.pending()[0]["channel_id"], "3")


if __name__ == "__main__":
    unittest.main()
