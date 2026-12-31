"""Synthetic Discord protocol transcripts. No sockets, files, or credentials."""

import ast
import asyncio
from contextlib import nullcontext
from http.client import HTTPSConnection, InvalidURL
import json
from pathlib import Path
import re
from tempfile import TemporaryDirectory
import threading
import time
import traceback
from types import SimpleNamespace
import unittest
from unittest.mock import AsyncMock, patch

from websockets.exceptions import ConnectionClosedError, WebSocketException
from websockets.frames import Close

if __package__:
    from . import gateway
    from .spool import Spool as DiskSpool
else:
    import gateway
    from spool import Spool as DiskSpool


def dispatch(seq, name, data):
    return {"op": 0, "s": seq, "t": name, "d": data}


READY = dispatch(1, "READY", {
    "user": {"id": "42"},
    "application": {"id": "41"},
    "session_id": "session",
    "resume_gateway_url": "wss://gateway-us-east1-b.discord.gg/",
})
BOT = {"url": "wss://gateway.discord.gg", "session_start_limit": {"remaining": 1}}
SOURCE = {"guild_id": "1", "channel_id": "2"}


def message(mid, channel="2"):
    return {"id": str(mid), "channel_id": channel, "webhook_id": None,
            "timestamp": "2026-01-01T00:00:00Z",
            "author": {"id": "4", "username": "Test"}, "content": "synthetic",
            "edited_timestamp": None, "attachments": [{"url": "https://invalid.invalid/"}]}


class Socket:
    def __init__(self, *frames, interval=41000):
        self.frames = iter([{"op": 10, "d": {"heartbeat_interval": interval}}, *frames])
        self.sent = []
        self.closed = None

    async def recv(self):
        frame = next(self.frames, None)
        if frame is None:
            await asyncio.Future()
        if callable(frame):
            frame = await frame()
        return json.dumps(frame)

    async def send(self, data):
        self.sent.append(json.loads(data))

    async def close(self, code):
        self.closed = code


class Transcript:
    def __init__(self, *sockets):
        self.sockets = iter(sockets)
        self.urls = []
        self.waits = []
        self.paths = []
        self.responses = {
            "/gateway/bot": BOT,
            "/channels/2": {"id": "2", "guild_id": "1"},
            "/channels/2/messages?after=9&limit=100": [],
        }

    def connect(self, url):
        self.urls.append(url)
        return nullcontext(next(self.sockets))

    async def sleep(self, delay):
        self.waits.append(delay)

    async def get(self, path, *, message=False):
        self.paths.append(path)
        response = self.responses[path]
        return await response() if callable(response) else response

    messages = get

    def client(self, channels=None, *, channel_titles=False, full_history=False):
        return gateway._Gateway("fake", "1", channels or {"2": "9"}, self, self.connect, self.sleep,
                                channel_titles=channel_titles, full_history=full_history)


class Spool:
    def __init__(self):
        self.cursors = {}
        self.sweeps = {}
        self.messages = {}
        self.writes = []
        self.versions = {}
        self.sequence = 0

    def identify(self, application):
        self.application = application

    def cursor(self, channel):
        return self.cursors.get(channel, "0")

    def observe_title(self, channel, name, observed_ms, *, fresh=False):
        self.writes.append(("title", channel, name))

    def watermark(self):
        return self.sequence

    def sweep_high(self, channel):
        return self.sweeps.get(channel, 2**64 - 1)

    def finish_batch(self, channel, high, deleted, through):
        if deleted:
            self.delete(channel, deleted, through)
        if high is None:
            self.sweeps.pop(channel, None)
        else:
            self.sweeps[channel] = high

    def known_page(self, channel, low, high, limit):
        mids = sorted((mid for ch, mid in self.messages
                       if ch == channel and int(low) <= int(mid) <= int(high)),
                      key=int, reverse=True)
        return [(mid, self.versions[channel, mid]) for mid in mids[:limit]]

    def store(self, channel, item):
        key = channel, item["id"]
        if self.messages.get(key) != item:
            self.sequence += 1
            self.versions[key] = self.sequence
            self.messages[key] = item

    def catch_up(self, channel, messages, advance=True, through=None):
        ids = [int(item["id"]) for item in messages]
        if advance:
            self.cursors[channel] = str(max(int(self.cursor(channel)), max(ids)))
        for item in messages:
            if through is None or self.versions.get((channel, item["id"]), 0) <= through:
                self.store(channel, item)
        self.writes.append(("page", channel, ids))

    def ingest(self, channel, item, through=None):
        if not item["author"]:
            return False
        if through is None or self.versions.get((channel, item["id"]), 0) <= through:
            self.store(channel, item)
        self.writes.append(("message", channel, item["id"]))
        return True

    def delete(self, channel, ids, through=None):
        for mid in ids:
            if through is None or self.versions[channel, mid] <= through:
                self.messages.pop((channel, mid), None)
        self.writes.append(("delete", channel, ids))


class GatewayTest(unittest.IsolatedAsyncioTestCase):
    async def collect_writes(self, client, spool, count):
        owner = asyncio.get_running_loop()
        done = asyncio.Event()
        notifications = []

        def notify():
            self.assertIs(asyncio.get_running_loop(), owner)
            notifications.append(len(spool.writes))
            if len(notifications) == count:
                done.set()

        await self.collect_until(client, spool, notify, done)
        self.assertEqual(notifications, list(range(1, count + 1)))

    async def collect_until(self, client, spool, notify, done):
        async with asyncio.TaskGroup() as group:
            task = group.create_task(gateway._run(client, spool, notify))
            async with asyncio.timeout(5):
                await done.wait()
            task.cancel()
        self.assertTrue(task.cancelled())

    async def test_title_opt_in_reuses_verified_initial_get_even_without_messages(self):
        socket = Socket(READY)
        script = Transcript(socket)
        script.responses["/channels/2"]["name"] = "lobby"
        client = script.client(channel_titles=True)
        with TemporaryDirectory() as directory:
            spool = DiskSpool(Path(directory), "1", title_channels=client.channels)
            try:
                start = time.time_ns() // 1_000_000
                changed = asyncio.Event()
                await self.collect_until(client, spool, changed.set, changed)
                row, = spool.pending()
                self.assertLessEqual(start, row["observed_ms"])
                self.assertLessEqual(row["observed_ms"], time.time_ns() // 1_000_000)
                self.assertEqual(row["channel_name"], "lobby")
                self.assertEqual(spool.cursor("2"), "0")
            finally:
                spool.close()
        self.assertEqual(script.paths.count("/channels/2"), 1)
        self.assertEqual(socket.sent[0]["d"]["intents"], 1 | (1 << 9) | (1 << 15))

    async def test_titles_default_off_and_unverified_metadata_never_published(self):
        script = Transcript()
        script.responses["/channels/2"]["name"] = "ignored"
        spool = Spool()
        loop = asyncio.get_running_loop()
        collector = gateway._Collector(script.client(), spool, self.fail, loop)
        await collector.metadata("2")
        client = script.client(channel_titles=True)
        collector = gateway._Collector(client, spool, self.fail, loop)
        meta = {"guild_id": "1", "id": "2", "name": "bad"}
        for field in ("guild_id", "id"):
            script.responses["/channels/2"] = {**meta, field: "3"}
            with self.assertRaisesRegex(gateway.GatewayError, "outside"):
                await collector.metadata("2")
        for name in (None, "", " \n", "go https://example.invalid"):
            script.responses["/channels/2"] = {"guild_id": "1", "id": "2", "name": name}
            with self.assertLogs(level="WARNING") as log:
                await collector.metadata("2")
            self.assertEqual([r.getMessage() for r in log.records], [
                "Skipped an unsupported Discord channel name; message sync continues."])
        self.assertEqual(spool.writes, [])

    async def test_update_during_get_discards_stale_title_and_coalesces_refresh(self):
        script = Transcript(Socket(READY))
        client = script.client(channel_titles=True)
        meta = {"guild_id": "1", "id": "2"}

        async def stale():
            client.dispatch(dispatch(2, "THREAD_UPDATE", {**meta, "name": "intermediate"}))
            client.dispatch(dispatch(3, "THREAD_UPDATE", {**meta, "name": "latest"}))
            script.responses["/channels/2"] = {**meta, "name": "latest"}
            return {**meta, "name": "stale"}

        script.responses["/channels/2"] = stale
        spool = Spool()
        await self.collect_writes(client, spool, 1)
        self.assertEqual(spool.writes, [("title", "2", "latest")])
        self.assertEqual(script.paths, ["/gateway/bot", "/channels/2",
                                        "/channels/2/messages?after=9&limit=100", "/channels/2"])

    async def test_queued_rename_before_get_rechecks_disagreement_without_publishing_it(self):
        script = Transcript(Socket(READY))
        client = script.client(channel_titles=True)
        meta = {"guild_id": "1", "id": "2"}
        latest = {**meta, "name": "parlor"}
        script.responses["/channels/2"] = {**meta, "name": "lobby"}

        async def lagging():
            script.responses["/channels/2"] = latest
            return {**meta, "name": "outdated"}

        async def first_page():
            client.dispatch(dispatch(2, "CHANNEL_UPDATE", latest))
            script.responses["/channels/2"] = lagging
            return []

        script.responses["/channels/2/messages?after=9&limit=100"] = first_page
        spool = Spool()
        await self.collect_writes(client, spool, 2)
        self.assertEqual(spool.writes, [("title", "2", "lobby"), ("title", "2", "parlor")])
        self.assertEqual(script.paths.count("/channels/2"), 3)

    async def test_reconnect_reasserts_same_title_but_duplicate_live_signals_do_not(self):
        script = Transcript()
        client = script.client(channel_titles=True)
        meta = {"guild_id": "1", "id": "2", "name": "lobby"}
        script.responses["/channels/2"] = meta
        with TemporaryDirectory() as directory:
            spool = DiskSpool(Path(directory), "1", title_channels=client.channels)
            try:
                # Simulate a clock that has rolled back since the last run.
                spool.observe_title("2", "lobby", 2**60)
                spool.ack(spool.pending())
                collector = gateway._Collector(client, spool, lambda: None,
                                               asyncio.get_running_loop())
                for index, frame in enumerate((READY, dispatch(2, "RESUMED", {}), READY), 1):
                    client.dispatch(frame)
                    await collector.metadata("2")
                    row, = spool.pending()
                    self.assertEqual(row["observed_ms"], 2**60 + index)
                    spool.ack([row])
                    client.dispatch(dispatch(3, "THREAD_UPDATE", meta))
                    self.assertIsNone(client.titles.next_channel())
                    client.dispatch(dispatch(4, "MESSAGE_CREATE",
                                             {**SOURCE, **message(12), "type": 4}))
                    await collector.metadata("2")
                    self.assertEqual(spool.pending(), [])
            finally:
                spool.close()

    async def test_resume_and_new_session_recheck_titles_but_only_ready_restarts_history(self):
        for resume in (True, False):
            with self.subTest(resume=resume):
                caught_up = asyncio.Event()

                async def disconnect():
                    await caught_up.wait()
                    return {"op": 7} if resume else {"op": 9, "d": False}

                async def first_page():
                    script.responses["/channels/2"]["name"] = "after"
                    caught_up.set()
                    return []

                script = Transcript(Socket(READY, disconnect),
                                    Socket(dispatch(2, "RESUMED", {}) if resume else READY))
                script.responses["/channels/2"]["name"] = "before"
                script.responses["/channels/2/messages?after=9&limit=100"] = first_page
                spool = Spool()
                await self.collect_writes(script.client(channel_titles=True), spool, 2)
                self.assertEqual(spool.writes, [("title", "2", "before"), ("title", "2", "after")])
                self.assertEqual(script.paths.count("/channels/2"), 2)
                if resume:
                    path = "/channels/2/messages?after=9&limit=100"
                    self.assertEqual(script.paths.count(path), 1)

    async def test_only_scoped_live_renames_refresh_current_metadata(self):
        script = Transcript()
        client = script.client(channel_titles=True)
        spool = Spool()
        collector = gateway._Collector(client, spool, lambda: None, asyncio.get_running_loop())
        meta = {"guild_id": "1", "id": "2", "name": "current"}
        script.responses["/channels/2"] = meta
        script.responses["/channels/2/messages?after=9&limit=100"] = [
            {**message(10), "type": 4, "content": "historical"},
        ]
        collector.generation = object()
        collector.through = spool.watermark()
        async for _ in collector.channel("2"):
            pass
        for seq, (name, data) in enumerate([
            ("THREAD_UPDATE", {**meta, "guild_id": "3", "name": "other"}),
            ("CHANNEL_UPDATE", {**meta, "id": "3", "name": "other"}),
            ("CHANNEL_UPDATE", meta),
            ("MESSAGE_CREATE", {**SOURCE, **message(9), "type": 4}),
            ("MESSAGE_CREATE", {**SOURCE, **message(11), "type": 0}),
        ]):
            client.dispatch(dispatch(seq, name, data))
        self.assertIsNone(client.titles.next_channel())
        client.dispatch(dispatch(6, "CHANNEL_UPDATE", {**meta, "name": "changed"}))
        self.assertEqual(client.titles.next_channel(), "2")

        async def updated():
            current = {**meta, "name": "changed"}
            client.dispatch(dispatch(7, "CHANNEL_UPDATE", current))
            return current

        script.responses["/channels/2"] = updated
        await collector.metadata("2")
        self.assertIsNone(client.titles.next_channel())
        self.assertEqual(spool.writes[-1], ("title", "2", "changed"))
        client.dispatch(dispatch(8, "MESSAGE_CREATE", {**SOURCE, **message(12), "type": 4}))
        self.assertEqual(client.titles.next_channel(), "2")
        self.assertEqual([client.events.get_nowait()[1]["id"] for _ in range(2)], ["11", "12"])
        self.assertEqual(spool.cursor("2"), "10")

    async def test_echo_filter_uses_ready_identity_even_for_partial_edits_and_retired_hooks(self):
        script = Transcript()
        client = script.client()
        client.dispatch(READY)

        def row(mid, hook, app):
            return {**SOURCE, **message(mid), "attachments": [], "webhook_id": hook,
                    "application_id": app, "author": {"id": "4", "username": "<lalia>"}}

        edit = row(11, "51", "41")
        script.responses["/channels/2/messages/11"] = edit.copy()
        del edit["webhook_id"], edit["application_id"]
        with TemporaryDirectory() as directory:
            spool = DiskSpool(Path(directory), "1")
            try:
                collector = gateway._Collector(client, spool, lambda: None, asyncio.get_running_loop())
                async with asyncio.TaskGroup() as group:
                    writer = group.create_task(collector.live())
                    await collector.ready.wait()
                    collector.ready.clear()
                    client.dispatch(dispatch(2, "MESSAGE_CREATE", row(10, "50", "41")))
                    client.dispatch(dispatch(3, "MESSAGE_UPDATE", edit))
                    client.dispatch(dispatch(4, "MESSAGE_CREATE", row(12, "50", "42")))
                    client.dispatch(dispatch(5, "MESSAGE_CREATE", row(13, None, "41")))
                    client.dispatch(dispatch(6, "MESSAGE_CREATE", row(14, "50", None)))
                    client.dispatch(dispatch(7, "MESSAGE_UPDATE", {
                        **SOURCE, "id": "15", "webhook_id": "51", "application_id": "41",
                    }))
                    client.dispatch(READY)
                    await collector.ready.wait()  # all earlier events have drained
                    writer.cancel()
                self.assertEqual(script.paths, ["/channels/2/messages/11"])
                self.assertEqual([r["message_id"] for r in spool.pending()], ["12", "13", "14"])
                spool.older("2", None, [row(18, "51", "41")], spool.watermark())
                spool.older("2", "18", [row(9, "50", "41")], spool.watermark())
                spool.catch_up("2", [row(20, "51", "41")])
                self.assertEqual((spool.cursor("2"), spool.before("2")), ("20", "9"))
                self.assertEqual([r["message_id"] for r in spool.pending()], ["12", "13", "14"])
            finally:
                spool.close()
        with self.assertRaisesRegex(gateway.GatewayError, "application changed"):
            client.dispatch(dispatch(7, "READY", {**READY["d"], "application": {"id": "42"}}))

    async def test_full_history_resumes_before_and_after_and_checks_old_deletes(self):
        def row(mid):
            return {**message(mid), "attachments": []}

        def history(spool, script):
            collector = gateway._Collector(script.client(full_history=True), spool,
                                           lambda: None, asyncio.get_running_loop())
            collector.generation = object()
            collector.through = spool.watermark()
            return collector.channel("2")

        with TemporaryDirectory() as directory:
            script = Transcript()
            script.responses["/channels/2/messages?limit=100"] = [row(11), row(7)]
            spool = DiskSpool(Path(directory), "1")
            try:
                steps = history(spool, script)
                self.assertTrue(await anext(steps))
                await steps.aclose()
                self.assertEqual((spool.cursor("2"), spool.before("2")), ("11", "7"))
            finally:
                spool.close()
            script = Transcript()
            script.responses.update({
                "/channels/2/messages?after=11&limit=100": [row(13)],
                "/channels/2/messages?before=7&limit=100": [row(4)],
                "/channels/2/messages?before=4&limit=100": [row(1)],
                "/channels/2/messages?before=1&limit=100": [],
                "/channels/2/messages?before=12&limit=100": [row(11), row(4)],
                "/channels/2/messages/7": None,
            })
            spool = DiskSpool(Path(directory), "1")
            try:
                async for _ in history(spool, script):
                    pass
                self.assertEqual((spool.cursor("2"), spool.before("2")), ("13", "0"))
                self.assertEqual([mid for mid, _ in spool.known_page("2", 1, 13, 10)],
                                 ["13", "11", "4", "1"])
                self.assertIn("/channels/2/messages/7", script.paths)
            finally:
                spool.close()

    async def test_full_history_preserves_queued_live_deletes_below_the_baseline(self):
        script = Transcript()
        client = script.client(full_history=True)
        client.dispatch(dispatch(2, "MESSAGE_DELETE_BULK", {**SOURCE, "ids": ["2", "5"]}))
        _, event = client.events.get_nowait()
        self.assertEqual(event["ids"], ["2", "5"])
        script.responses["/channels/2/messages?limit=100"] = [
            {**message(mid), "attachments": []} for mid in [8, 5, 1]]
        with TemporaryDirectory() as directory:
            spool = DiskSpool(Path(directory), "1")
            try:
                collector = gateway._Collector(client, spool, lambda: None, asyncio.get_running_loop())
                collector.generation = object()
                collector.through = spool.watermark()
                steps = collector.channel("2")
                self.assertTrue(await anext(steps))
                self.assertEqual(spool.before("2"), "8")
                self.assertEqual([row["message_id"] for row in spool.pending()], ["8"])
                await steps.aclose()
            finally:
                spool.close()

    async def test_history_paginates_from_saved_cursor_or_explicit_baseline(self):
        spool = Spool()
        spool.cursors["2"] = "99"
        script = Transcript(Socket(READY))
        ids = list(range(199, 99, -1))
        script.responses.update({
            "/channels/2/messages?after=99&limit=100": [message(i) for i in ids],
            "/channels/2/messages?after=199&limit=100": [message(201)],
            "/channels/3": {"id": "3", "guild_id": "1", "type": 11},
            "/channels/3/messages?after=55&limit=100": [message(56, "3")],
        })
        await self.collect_writes(script.client({"2": "9", "3": "55"}), spool, 3)
        self.assertEqual(spool.writes, [
            ("page", "2", ids), ("page", "3", [56]), ("page", "2", [201]),
        ])
        self.assertEqual(script.paths, [
            "/gateway/bot", "/channels/2", "/channels/2/messages?after=99&limit=100",
            "/channels/3", "/channels/3/messages?after=55&limit=100",
            "/channels/2/messages?after=199&limit=100",
        ])

    async def test_fresh_ready_after_invalid_session_recovers_edit_and_deleted_cursor(self):
        caught_up = asyncio.Event()

        async def disconnect():
            await caught_up.wait()
            return {"op": 7}

        async def initial_page():
            caught_up.set()
            return [message(298), message(300), message(305), message(500)]

        script = Transcript(Socket(READY, disconnect),
                            Socket(dispatch(2, "RESUMED", {}), {"op": 9, "d": False}),
                            Socket(READY))
        edited = {**message(305), "content": "edited", "edited_timestamp": "2026-01-02T00:00:00Z"}
        first = [message(i) for i in range(499, 399, -1)]
        second = [edited if i == 305 else message(i) for i in range(399, 298, -1) if i != 300]
        script.responses.update({
            "/channels/2/messages?after=9&limit=100": initial_page,
            "/channels/2/messages?after=500&limit=100": [],
            "/channels/2/messages?before=501&limit=100": first,
            "/channels/2/messages?before=400&limit=100": second,
            "/channels/2/messages?before=299&limit=100": [message(298)],
            "/channels/2/messages/500": None,
            "/channels/2/messages/300": None,
        })
        spool = Spool()
        await self.collect_writes(script.client(), spool, 4)
        self.assertEqual(spool.messages["2", "305"], edited)
        self.assertNotIn(("2", "500"), spool.messages)
        self.assertNotIn(("2", "300"), spool.messages)
        self.assertIn(("2", "298"), spool.messages)
        self.assertEqual(spool.cursor("2"), "500")
        self.assertEqual(script.paths.count("/channels/2/messages?before=501&limit=100"), 1)
        self.assertNotIn("/channels/2/messages/298", script.paths)

    async def test_short_page_only_deletes_confirmed_gaps_above_baseline(self):
        spool = Spool()
        spool.catch_up("2", [message(i) for i in (9, 10, 11, 12)])
        spool.writes.clear()
        script = Transcript(Socket(READY))
        script.responses.update({
            "/channels/2/messages?before=13&limit=100": [message(12), message(9), message(8)],
            "/channels/2/messages/11": message(11),
            "/channels/2/messages/10": None,
            "/channels/2/messages?after=12&limit=100": [message(13)],
        })
        await self.collect_writes(script.client(), spool, 4)
        self.assertEqual(spool.writes, [
            ("page", "2", [13]), ("page", "2", [12]),
            ("message", "2", "11"), ("delete", "2", ["10"]),
        ])

    async def test_old_edits_and_deletes_beyond_two_pages_during_forward_catch_up(self):
        spool = Spool()
        spool.catch_up("2", [message(i) for i in range(9, 510)])
        spool.writes.clear()
        script = Transcript(Socket(READY))
        edited = {**message(10), "content": "edited", "edited_timestamp": "2026-01-02T00:00:00Z"}
        script.responses.update({
            "/channels/2/messages?after=509&limit=100": [message(i) for i in range(510, 610)],
            "/channels/2/messages?after=609&limit=100": [message(610)],
            "/channels/2/messages?before=110&limit=100": [
                message(i) for i in range(109, 11, -1)
            ] + [edited, message(9)],
            "/channels/2/messages/11": None,
        })
        for before in (510, 410, 310, 210):
            script.responses[f"/channels/2/messages?before={before}&limit=100"] = [
                message(i) for i in range(before - 1, before - 101, -1)
            ]
        await self.collect_writes(script.client(), spool, 8)
        self.assertEqual(spool.messages["2", "10"], edited)
        self.assertNotIn(("2", "11"), spool.messages)
        self.assertIn(("2", "9"), spool.messages)
        self.assertEqual(spool.cursor("2"), "610")
        self.assertLess(script.paths.index("/channels/2/messages?after=609&limit=100"),
                        script.paths.index("/channels/2/messages?before=410&limit=100"))

    async def test_empty_history_confirms_every_gap_and_interleaves_channels(self):
        spool = Spool()
        spool.catch_up("2", [message(i) for i in range(9, 415)])
        spool.writes.clear()
        script = Transcript(Socket(READY))
        script.responses.update({
            "/channels/2/messages?after=414&limit=100": [],
            "/channels/3": {"id": "3", "guild_id": "1"},
            "/channels/3/messages?after=55&limit=100": [message(56, "3")],
        })
        for before in (415, 215, 15):
            script.responses[f"/channels/2/messages?before={before}&limit=100"] = []
        for mid in range(10, 415):
            script.responses[f"/channels/2/messages/{mid}"] = None
        script.responses["/channels/2/messages/11"] = message(11)
        await self.collect_writes(script.client({"2": "9", "3": "55"}), spool, 5)
        self.assertEqual(set(spool.messages), {("2", "9"), ("2", "11"), ("3", "56")})
        self.assertEqual(spool.writes[0], ("page", "3", [56]))
        probes = [path for path in script.paths if path.startswith("/channels/2/messages/")]
        self.assertEqual(probes, [f"/channels/2/messages/{i}" for i in range(414, 9, -1)])
        self.assertEqual([len(ids) for op, _, ids in spool.writes if op == "delete"], [200, 200, 4])

    async def test_live_only_rows_above_cursor_recover_without_advancing_past_holes(self):
        for cursor, after in (("0", "9"), ("7", "9"), ("21", "21")):
            with self.subTest(cursor=cursor):
                spool = Spool()
                spool.cursors["2"] = cursor
                for mid in (9, 22, 23):
                    spool.ingest("2", message(mid))
                spool.writes.clear()
                script = Transcript(Socket(READY))
                edited = {**message(22), "content": "edited",
                          "edited_timestamp": "2026-01-02T00:00:00Z"}
                script.responses.update({
                    f"/channels/2/messages?after={after}&limit=100": [],
                    "/channels/2/messages?before=24&limit=100": [edited, message(9)],
                    "/channels/2/messages/23": None,
                })
                await self.collect_writes(script.client(), spool, 2)
                self.assertEqual(spool.messages["2", "22"], edited)
                self.assertNotIn(("2", "23"), spool.messages)
                self.assertEqual(spool.cursor("2"), cursor)

    async def test_ready_during_sweep_finishes_old_tail_and_rechecks_head(self):
        spool = Spool()
        spool.catch_up("2", [message(i) for i in range(10, 211)])
        spool.writes.clear()
        script = Transcript(Socket(READY))
        client = script.client()
        head = [message(i) for i in range(210, 110, -1)]

        async def disconnect():
            client.dispatch(READY)
            script.responses["/channels/2/messages?before=211&limit=100"] = [
                {**message(210), "content": "new", "edited_timestamp": "2026-01-02T00:00:00Z"},
                *head[1:],
            ]
            return head

        script.responses.update({
            "/channels/2/messages?after=210&limit=100": [],
            "/channels/2/messages?before=211&limit=100": disconnect,
            "/channels/2/messages?before=111&limit=100": [message(i) for i in range(110, 10, -1)],
            "/channels/2/messages?before=11&limit=100": [],
            "/channels/2/messages/10": None,
        })
        # Finish the second sweep. Cancelling after just its head races
        # the worker's next page on the separate network loop.
        await self.collect_writes(client, spool, 5)
        self.assertEqual([(op, ids[0]) for op, _, ids in spool.writes],
                         [("page", 210), ("page", 110), ("delete", "10"),
                          ("page", 210), ("page", 110)])
        self.assertNotIn(("2", "10"), spool.messages)
        self.assertEqual(spool.messages["2", "210"]["content"], "new")
        self.assertEqual(script.paths.count("/channels/2/messages?after=210&limit=100"), 2)

    async def test_full_queue_at_ready_includes_previous_session_but_not_new_arrivals(self):
        spool = Spool()
        script = Transcript()
        client = script.client()
        client.events = asyncio.Queue(maxsize=1)
        client.dispatch(dispatch(1, "MESSAGE_CREATE", {**SOURCE, **message(12)}))
        client.dispatch(READY)
        changed = asyncio.Event()
        collector = gateway._Collector(client, spool, changed.set, asyncio.get_running_loop())
        script.responses.update({
            "/channels/2/messages?before=13&limit=100": [],
            "/channels/2/messages/12": None,
        })
        async with asyncio.TaskGroup() as group:
            writer = group.create_task(collector.live())
            await collector.ready.wait()
            changed.clear()
            client.dispatch(dispatch(2, "MESSAGE_CREATE", {**SOURCE, **message(13)}))
            await changed.wait()
            changed.clear()
            history = group.create_task(collector.history())
            await changed.wait()
            writer.cancel()
            history.cancel()
        self.assertEqual(set(spool.messages), {("2", "13")})
        self.assertNotIn("/channels/2/messages/13", script.paths)

    async def test_no_tombstones_on_incomplete_reconciliation(self):
        async def fail():
            raise gateway.GatewayError("Discord GET failed")

        for bad in (fail, [message(200)], [message(199, "3")], [message(198)] * 2):
            spool = Spool()
            spool.catch_up("2", [message(199), message(300)])
            script = Transcript(Socket(READY))
            script.responses.update({
                "/channels/2/messages?after=300&limit=100": [],
                "/channels/2/messages?before=301&limit=100": [message(i) for i in range(200, 300)],
                "/channels/2/messages?before=200&limit=100": bad,
                "/channels/2/messages/300": None,
            })
            with self.assertRaises(gateway.GatewayError):
                await gateway._run(script.client(), spool, lambda: None)
            self.assertIn(("2", "300"), spool.messages)
            self.assertEqual(spool.cursor("2"), "300")
            self.assertNotIn("/channels/2/messages/300", script.paths)

        for bad in (fail, message(11), message(10, "3")):
            spool = Spool()
            spool.catch_up("2", [message(10), message(11)])
            script = Transcript(Socket(READY))
            script.responses.update({
                "/channels/2/messages?after=11&limit=100": [],
                "/channels/2/messages?before=12&limit=100": [],
                "/channels/2/messages/11": None,
                "/channels/2/messages/10": bad,
            })
            with self.assertRaises(gateway.GatewayError):
                await gateway._run(script.client(), spool, lambda: None)
            self.assertEqual(set(spool.messages), {("2", "10"), ("2", "11")})
            self.assertEqual(script.paths[-2:], ["/channels/2/messages/11", "/channels/2/messages/10"])

    async def test_restart_retries_failed_batch_even_after_forward_cursor_advanced(self):
        spool = Spool()
        spool.catch_up("2", [message(10), message(11)])
        script = Transcript(Socket(READY))
        script.responses.update({
            "/channels/2/messages?after=11&limit=100": [message(101)],
            "/channels/2/messages?before=12&limit=100": [],
            "/channels/2/messages/11": None,
            "/channels/2/messages/10": message(99),
        })
        with self.assertRaisesRegex(gateway.GatewayError, "message ID"):
            await gateway._run(script.client(), spool, lambda: None)
        self.assertEqual(spool.cursor("2"), "101")
        self.assertIn(("2", "11"), spool.messages)
        spool.writes.clear()
        retry = Transcript(Socket(READY))
        retry.responses.update({
            "/channels/2/messages?after=101&limit=100": [],
            "/channels/2/messages?before=102&limit=100": [message(101), message(10)],
            "/channels/2/messages/11": None,
        })
        await self.collect_writes(retry.client(), spool, 2)
        self.assertEqual(set(spool.messages), {("2", "10"), ("2", "101")})

    async def test_restarts_finish_tail_then_wrap_to_changed_head(self):
        spool = Spool()
        spool.catch_up("2", [message(mid) for mid in range(9, 411)])

        async def fail():
            raise gateway.GatewayError("interrupted")

        for high in (410, 210):
            script = Transcript(Socket(READY))
            script.responses["/channels/2/messages?after=410&limit=100"] = []
            for top in (high, high - 100):
                script.responses[f"/channels/2/messages?before={top + 1}&limit=100"] = [
                    message(i) for i in range(top, top - 100, -1)
                ]
            script.responses[f"/channels/2/messages?before={high - 199}&limit=100"] = fail
            with self.assertRaisesRegex(gateway.GatewayError, "interrupted"):
                await gateway._run(script.client(), spool, lambda: None)
            self.assertEqual(spool.cursor("2"), "410")
            self.assertEqual(spool.sweep_high("2"), high - 200)

        # A fresh READY sees the tail first even with more new messages,
        # then covers the head, excluding the baseline from both legs.
        script = Transcript()
        script.responses.update({
            "/channels/2/messages?after=410&limit=100": [message(411)],
            "/channels/2/messages?before=11&limit=100": [message(9)],
            "/channels/2/messages/10": None,
        })
        for top in (410, 310, 211, 111, 11):
            script.responses[f"/channels/2/messages?before={top + 1}&limit=100"] = [
                message(i) for i in range(top, max(8, top - 100), -1)
            ]
        script.responses["/channels/2/messages?before=411&limit=100"][0].update(
            content="new", edited_timestamp="2026-01-02T00:00:00Z")
        collector = gateway._Collector(script.client(), spool, lambda: None,
                                       asyncio.get_running_loop())
        collector.generation = object()
        collector.through = spool.watermark()
        async for _ in collector.channel("2"):
            pass
        self.assertEqual(script.paths[1:5], [
            "/channels/2/messages?after=410&limit=100", "/channels/2/messages?before=11&limit=100",
            "/channels/2/messages/10", "/channels/2/messages?before=411&limit=100",
        ])
        self.assertNotIn(("2", "10"), spool.messages)
        self.assertIn(("2", "9"), spool.messages)
        self.assertEqual(spool.messages["2", "410"]["content"], "new")
        self.assertEqual(spool.cursor("2"), "411")
        self.assertEqual(spool.sweeps, {})

    async def test_concurrent_live_arrivals_survive_stale_history_and_unknown_message(self):
        script = Transcript()
        client = script.client()
        spool = Spool()
        spool.catch_up("2", [message(11), message(12), message(13)])
        written = asyncio.Event()
        collector = gateway._Collector(client, spool, written.set, asyncio.get_running_loop())

        async def page():
            client.dispatch(dispatch(2, "MESSAGE_CREATE", {**SOURCE, **message(10)}))
            await written.wait()
            written.clear()
            return []

        async def probe():
            client.dispatch(dispatch(3, "MESSAGE_UPDATE", {**SOURCE, **message(12)}))
            await written.wait()
            return None

        async def queued():
            # The live consumer hasn't run yet when the last lookup returns.
            client.dispatch(dispatch(4, "MESSAGE_UPDATE", {**SOURCE, **message(11)}))
            return None

        script.responses.update({
            "/channels/2/messages?before=14&limit=100": page,
            "/channels/2/messages/13": None,
            "/channels/2/messages/12": probe,
            "/channels/2/messages/11": queued,
        })
        async with asyncio.TaskGroup() as group:
            live = group.create_task(collector.live())
            async for _ in collector.reconcile("2", "9", spool.watermark()):
                pass
            live.cancel()
        self.assertEqual([ids for op, _, ids in spool.writes if op == "delete"], [["13"]])
        self.assertEqual(set(spool.messages), {("2", "10"), ("2", "11"), ("2", "12")})
        self.assertNotIn("/channels/2/messages/10", script.paths)

    async def test_same_revision_live_metadata_beats_stale_full_probe_and_page(self):
        for during in ("probe", "page", "forward"):
            with self.subTest(during=during):
                script = Transcript()
                client = script.client()
                spool = Spool()
                stale = {**message(10), "pinned": False}
                live = {**SOURCE, **stale, "pinned": True}
                spool.ingest("2", stale)
                spool.writes.clear()
                written = asyncio.Event()
                collector = gateway._Collector(client, spool, written.set, asyncio.get_running_loop())
                collector.generation = object()
                collector.through = spool.watermark()

                async def race():
                    script.responses["/channels/2/messages?after=9&limit=100"] = [stale]
                    client.dispatch(dispatch(2, "MESSAGE_UPDATE", live))
                    await written.wait()
                    return stale if during == "probe" else [stale]

                script.responses.update({
                    "/channels/2/messages?after=9&limit=100": race if during == "forward" else [],
                    "/channels/2/messages?before=11&limit=100": race if during == "page" else [],
                    "/channels/2/messages/10": race,
                })
                async with asyncio.TaskGroup() as group:
                    writer = group.create_task(collector.live())
                    async for _ in collector.channel("2"):
                        pass
                    writer.cancel()
                self.assertEqual(spool.messages["2", "10"], live)
                self.assertEqual(spool.writes.count(("message", "2", "10")), 1)
                if during == "forward":
                    self.assertEqual(spool.cursor("2"), "10")

    async def test_an_edit_that_leaves_things_out_takes_nothing_away_in_lalia(self):
        # It has all that says who wrote it, and nothing says that a part is missing.
        script = Transcript()
        whole = {**message(10), "content": "changed",
                 "sticker_items": [{"id": "6", "name": "Wave", "format_type": 4}]}
        script.responses["/channels/2/messages/10"] = whole
        client = script.client()
        client.places = SimpleNamespace(heard=lambda: False)  # Otherwise only that there are some counts.
        spool = Spool()
        client.dispatch(dispatch(2, "MESSAGE_UPDATE", {
            **SOURCE, **message(10), "content": "changed"}))
        written = asyncio.Event()
        collector = gateway._Collector(client, spool, written.set, asyncio.get_running_loop())
        async with asyncio.TaskGroup() as group:
            writer = group.create_task(collector.live())
            await written.wait()
            writer.cancel()
        self.assertEqual(spool.messages["2", "10"], whole)

    async def test_a_refusal_after_an_edit_deletes_nothing_in_lalia(self):
        async def refuse():
            raise gateway._Closed("no right to read")

        script = Transcript()
        script.responses.update({"/channels/2/messages/10": refuse, "/channels/2/messages/11": message(11)})
        client = script.client()
        client.places = SimpleNamespace(heard=lambda: False)  # Otherwise only that there are some counts.
        spool = Spool()
        spool.ingest("2", message(10))
        written = asyncio.Event()
        for sequence, mid in ((2, 10), (3, 11)):
            client.dispatch(dispatch(sequence, "MESSAGE_UPDATE", {**SOURCE, "id": str(mid)}))
        collector = gateway._Collector(client, spool, written.set, asyncio.get_running_loop())
        async with asyncio.TaskGroup() as group:
            writer = group.create_task(collector.live())
            await written.wait()
            writer.cancel()
        self.assertEqual([*spool.messages], [("2", "10"), ("2", "11")])

    async def test_queued_live_update_supersedes_partial_event_lookup(self):
        script = Transcript()
        client = script.client()
        spool = Spool()
        current = {**SOURCE, **message(10), "pinned": True}

        async def stale():
            client.dispatch(dispatch(3, "MESSAGE_UPDATE", current))
            return {**message(10), "pinned": False}

        script.responses["/channels/2/messages/10"] = stale
        client.dispatch(dispatch(2, "MESSAGE_UPDATE", {**SOURCE, "id": "10"}))
        written = asyncio.Event()
        collector = gateway._Collector(client, spool, written.set, asyncio.get_running_loop())
        async with asyncio.TaskGroup() as group:
            writer = group.create_task(collector.live())
            await written.wait()
            writer.cancel()
        self.assertEqual(spool.messages["2", "10"], current)
        self.assertEqual(spool.writes, [("message", "2", "10")])

    async def test_queued_live_update_blocks_stale_reconciliation_before_commit(self):
        for probe in (False, True):
            with self.subTest(probe=probe):
                script = Transcript()
                client = script.client()
                spool = Spool()
                current = {**message(10), "pinned": True}
                spool.ingest("2", current)
                through = spool.watermark()
                collector = gateway._Collector(client, spool, lambda: None,
                                               asyncio.get_running_loop())

                async def race():
                    client.dispatch(dispatch(2, "MESSAGE_UPDATE", {**SOURCE, **current}))
                    stale = {**current, "pinned": False}
                    return stale if probe else [stale]

                script.responses.update({
                    "/channels/2/messages?before=11&limit=100": [] if probe else race,
                    "/channels/2/messages/10": race,
                })
                # No live consumer yet: the SQLite sequence guard alone would
                # let a stale revision escape to the outbox before the commit.
                async for _ in collector.reconcile("2", "9", through):
                    pass
                self.assertEqual(spool.messages["2", "10"], current)
                self.assertEqual(spool.watermark(), through)

    async def test_forward_cursor_stops_before_uncommitted_live_event(self):
        script = Transcript()
        client = script.client()
        spool = Spool()
        collector = gateway._Collector(client, spool, lambda: None, asyncio.get_running_loop())
        collector.generation = object()
        collector.through = spool.watermark()
        live = {**SOURCE, **message(11), "pinned": True}

        async def page():
            client.dispatch(dispatch(2, "MESSAGE_UPDATE", live))
            return [message(12), message(11), message(10)]

        script.responses.update({
            "/channels/2/messages?after=9&limit=100": page,
            "/channels/2/messages?after=10&limit=100": [message(12), message(11)],
        })
        work = collector.channel("2")
        await anext(work)
        self.assertEqual(spool.cursor("2"), "10")
        self.assertNotIn(("2", "11"), spool.messages)
        client.dispatch(READY)  # Fence the queued write.
        async with asyncio.TaskGroup() as group:
            writer = group.create_task(collector.live())
            await collector.ready.wait()
            async for _ in work:
                pass
            writer.cancel()
        self.assertEqual(spool.messages["2", "11"], live)
        self.assertEqual(spool.cursor("2"), "12")

    async def test_resume_replays_before_resumed_without_advancing_history(self):
        initial = Socket(
            READY,
            dispatch(2, "MESSAGE_CREATE", message(50)),
            dispatch(3, "MESSAGE_UPDATE", {**SOURCE, "guild_id": "5", "id": "51"}),
            dispatch(4, "MESSAGE_DELETE", {**SOURCE, "channel_id": "6", "id": "52"}),
            dispatch(5, "MESSAGE_CREATE", {**SOURCE, **message(53)}),
            dispatch(6, "OTHER_EVENT", {}),
            {"op": 7},
        )
        resume = Socket(
            dispatch(7, "MESSAGE_UPDATE", {**SOURCE, "id": "17"}),
            dispatch(8, "MESSAGE_DELETE", {**SOURCE, "id": "18"}),
            dispatch(9, "MESSAGE_DELETE_BULK", {**SOURCE, "ids": ["8", "10", "9", "11"]}),
            dispatch(10, "RESUMED", {}),
            {"op": 1}, {"op": 11},
            dispatch(11, "MESSAGE_UPDATE", {**SOURCE, **message(12)}),
            dispatch(12, "MESSAGE_UPDATE", {**SOURCE, **message(13), "author": {}}),
            dispatch(13, "MESSAGE_UPDATE", {**SOURCE, "id": "14"}),
        )
        script = Transcript(initial, resume)
        script.responses.update({
            "/channels/2/messages/17": message(17),
            "/channels/2/messages/13": message(13),
            "/channels/2/messages/14": None,
        })
        spool = Spool()
        await self.collect_writes(script.client(), spool, 7)
        self.assertEqual(spool.cursors, {})
        self.assertEqual(spool.writes, [
            ("message", "2", "53"), ("message", "2", "17"), ("delete", "2", ["18"]),
            ("delete", "2", ["10", "11"]), ("message", "2", "12"),
            ("message", "2", "13"), ("delete", "2", ["14"]),
        ])
        self.assertEqual(script.urls, [
            "wss://gateway.discord.gg/?v=10&encoding=json",
            "wss://gateway-us-east1-b.discord.gg/?v=10&encoding=json",
        ])
        self.assertEqual(initial.sent[0]["op"], 2)
        self.assertEqual(initial.sent[0]["d"]["intents"], (1 << 9) | (1 << 15))
        self.assertEqual(initial.closed, 4000)
        self.assertEqual(resume.sent[0], {
            "op": 6, "d": {"token": "fake", "session_id": "session", "seq": 6},
        })
        self.assertIn({"op": 1, "d": 10}, resume.sent)
        self.assertEqual(script.paths.count("/gateway/bot"), 1)
        self.assertNotIn("/channels/2/messages/12", script.paths)

    async def test_all_live_event_types_respect_exclusive_baseline_before_enqueue(self):
        script = Transcript()
        client = script.client()
        client.events = asyncio.Queue(maxsize=1)
        for seq, (name, data) in enumerate([
            ("MESSAGE_CREATE", message(9)),
            ("MESSAGE_UPDATE", message(8)),
            ("MESSAGE_UPDATE", {"id": "9"}),
            ("MESSAGE_DELETE", {"id": "8"}),
            ("MESSAGE_DELETE_BULK", {"ids": ["7", "8", "9"]}),
        ]):
            client.dispatch(dispatch(seq, name, {**SOURCE, **data}))
        self.assertEqual(client.sequence, 4)
        self.assertTrue(client.events.empty())
        self.assertEqual(client.arrivals, {})
        self.assertEqual(script.paths, [])

    async def test_busy_spool_and_history_do_not_block_heartbeat_or_each_other(self):
        reading = asyncio.Event()
        writing = threading.Event()
        heartbeat = threading.Event()

        async def page():
            reading.set()
            if not await asyncio.to_thread(heartbeat.wait, 3):
                raise AssertionError("No heartbeat during history")
            return [message(10)]

        async def live():
            await reading.wait()
            return dispatch(2, "MESSAGE_CREATE", {**SOURCE, **message(11)})

        async def request_heartbeat():
            if not await asyncio.to_thread(writing.wait, 3):
                raise AssertionError("No live write during history")
            return {"op": 1}

        async def ack():
            heartbeat.set()
            return {"op": 11}

        class SlowSpool(Spool):
            def ingest(self, channel, item):
                writing.set()
                if not heartbeat.wait(3):
                    raise AssertionError("No heartbeat during commit")
                return super().ingest(channel, item)

        socket = Socket(READY, live, request_heartbeat, ack)
        script = Transcript(socket)
        script.responses["/channels/2/messages?after=9&limit=100"] = page
        spool = SlowSpool()
        await self.collect_writes(script.client(), spool, 2)
        self.assertIn({"op": 1, "d": 2}, socket.sent)
        self.assertEqual(spool.writes, [("message", "2", "11"), ("page", "2", [10])])

    async def test_missing_ack_reconnects_and_invalid_session_reidentifies(self):
        first = Socket(READY, interval=10)
        second = Socket({"op": 9, "d": False})
        third = Socket(READY, dispatch(2, "MESSAGE_DELETE", {**SOURCE, "id": "10"}))
        script = Transcript(first, second, third)
        await self.collect_writes(script.client(), Spool(), 1)
        self.assertEqual(first.sent[-1]["op"], 1)
        self.assertEqual(first.closed, 4000)
        self.assertEqual(second.sent[0]["op"], 6)
        self.assertEqual(third.sent[0]["op"], 2)
        self.assertEqual(script.paths.count("/gateway/bot"), 2)
        self.assertGreater(script.waits[-1], 4)

    async def test_overflow_resumes_from_last_accepted_dispatch(self):
        first = dispatch(2, "MESSAGE_DELETE", {**SOURCE, "id": "10"})
        second = dispatch(3, "MESSAGE_DELETE", {**SOURCE, "id": "11"})
        initial = Socket(READY, first, second)
        client = Transcript().client()
        client.events = asyncio.Queue(maxsize=2)  # READY fence and one event.
        with self.assertRaises(gateway._Reconnect):
            await client.listen(initial)
        self.assertEqual(client.events.get_nowait()[0], "READY")
        self.assertEqual(client.events.get_nowait()[1]["id"], "10")
        resume = Socket(second, {"op": 7})
        with self.assertRaises(gateway._Reconnect):
            await client.listen(resume)
        self.assertEqual(resume.sent[0]["d"]["seq"], 2)
        self.assertEqual(client.events.get_nowait()[1]["id"], "11")

    async def test_lost_connections_and_start_limits_only_make_it_wait(self):
        def lost():
            raise OSError

        class Unreachable:
            async def __aenter__(self):
                raise WebSocketException

            async def __aexit__(self, *_):
                pass

        async def refused():
            raise ConnectionClosedError(Close(4004, ""), None)

        told = []
        tries = [Socket({"op": 7}), *[None] * 11, Socket(refused)]
        script = Transcript(*tries)
        client = script.client()
        client.sleep.tell = told.append
        client.connect = lambda url: (
            nullcontext(socket) if (socket := next(script.sockets)) else Unreachable())
        # Only the refused token ends it, and the waits grow to two minutes.
        with self.assertRaisesRegex(gateway.GatewayError, "token"):
            await client.run()
        self.assertEqual(told, [gateway.WAITING])
        self.assertTrue(all(wait <= 120 for wait in script.waits))
        self.assertEqual(max(script.waits), 120)

        limits = iter([{"remaining": 0, "reset_after": 5000}, {"remaining": 1}])
        script = Transcript(Socket(refused))

        async def start():
            return {**BOT, "session_start_limit": next(limits)}

        script.responses["/gateway/bot"] = start
        with self.assertRaisesRegex(gateway.GatewayError, "token"):
            await script.client().run()
        self.assertEqual(script.waits, [6])

        told.clear()
        replies = iter([lost, lambda: (502, {}, b""), lost, lambda: (200, {}, b"[]")])
        rest = gateway._Rest("fake", lambda *_: next(replies)(), script.sleep, told.append)
        self.assertEqual(await rest.get("/channels/2/messages"), [])
        self.assertEqual(script.waits[1:], [1, 2, 4])
        self.assertEqual(told, [])  # Nobody notices these.
        # Discord names a long wait, twice in a row, and later once more.
        waits = [(429, {"Retry-After": "3600"}, b"")] * 2 + [(200, {}, b"[]")]
        replies = iter([lambda reply=reply: reply for reply in waits * 2])
        for times in (1, 2):
            self.assertEqual(await rest.get("/channels/2/messages"), [])
            self.assertEqual(told, [gateway.WAITING] * times)

    async def test_rejects_invalid_scope_and_misrouted_pages(self):
        for channels in ({}, {"2": "0"}, {"2": ""}, {"2/../3": "9"}, {"2": "9&limit=1"}):
            with self.assertRaises(gateway.GatewayError):
                gateway._channels(channels)
        for meta in ({"id": "2"}, {"id": "2", "guild_id": "3"}):
            script = Transcript(Socket(READY))
            script.responses["/channels/2"] = meta
            with self.assertRaisesRegex(gateway.GatewayError, "outside"):
                await gateway._run(script.client(), Spool(), self.fail)
            self.assertEqual(script.paths, ["/gateway/bot", "/channels/2"])
        for bad in (message(9), message(10, "3"), {**message(10), "guild_id": "3"}):
            script = Transcript(Socket(READY))
            script.responses["/channels/2/messages?after=9&limit=100"] = [message(11), bad]
            spool = Spool()
            with self.assertRaises(gateway.GatewayError):
                await gateway._run(script.client(), spool, self.fail)
            self.assertEqual(spool.writes, [])

    async def test_bad_gateway_hosts_and_private_errors(self):
        for url in ("ws://gateway.discord.gg", "wss://gateway.discord.gg.invalid",
                    "wss://gateway.discord.gg@invalid", "wss://discord.gg",
                    "wss://gateway.discord.gg:1234", "wss://gateway.discord.gg/?private"):
            with self.assertRaises(gateway.GatewayError):
                gateway._gateway_url(url)
        with self.assertRaises(gateway.GatewayError):
            gateway._connect(gateway._gateway_url(BOT["url"])).handle_redirect("wss://invalid")

        async def fail():
            raise ValueError("private data")

        with self.assertRaises(gateway.GatewayError) as error:
            await gateway._run(Transcript(Socket(fail)).client(), Spool(), self.fail)
        self.assertNotIn("private data", "".join(traceback.format_exception(error.exception)))


class RestTest(unittest.IsolatedAsyncioTestCase):
    async def test_an_empty_message_counts_only_with_the_right_to_read(self):
        # A sticker's name comes without the right, so it says nothing here.
        empty = {"content": "", "attachments": [], "sticker_items": [{"name": "Wave"}]}
        text = {**empty, "content": "synthetic"}
        on, small, off = {"flags": 1 << 18}, {"flags": 1 << 19 | 1}, {"flags": 1 << 17}
        for answers, result in (
                ([text], text),
                ([None], None),
                ([empty, on, empty, small], empty),
                ([empty, on, text], text),  # The right came back after the first.
                ([empty, on, None], None),
                ([empty, off], gateway._NO_CONTENT),
                ([empty, {}], "Discord did not name the rights of the bot"),
                ([empty, {"flags": None}], "Discord did not name the rights of the bot"),
                ([empty, "flags"], "Discord did not name the rights of the bot"),
                ([empty, on, empty, off], gateway._NO_CONTENT),
                ([empty, 403], "Discord did not name the rights of the bot"),
                ([empty, 401], gateway.rights.REFUSED[401])):
            for page in (False, True):
                left, paths = list(answers), []

                def request(token, path):
                    paths.append(path)
                    answer = left.pop(0)
                    if type(answer) is int:
                        return answer, {}, b"{}"
                    if answer is None and not page:
                        return 404, {}, b'{"code": 10008}'
                    if page and "flags" not in (answer or {}) and answer != {}:
                        answer = [text, answer] if answer else []
                    return 200, {}, json.dumps(answer).encode()

                rest = gateway._Rest("fake", request, AsyncMock())
                with self.subTest(answers=answers, page=page):
                    if isinstance(result, str):
                        with self.assertRaisesRegex(gateway.GatewayError, re.escape(result)) as told:
                            await rest.messages("/m", message=not page)
                        # That would pass for a channel that the bot may not read.
                        self.assertNotIsInstance(told.exception, gateway._Closed)
                    else:
                        want = result if not page else [text, result] if result else []
                        self.assertEqual(await rest.messages("/m", message=not page), want)
                    self.assertEqual(left, [])
                    self.assertEqual(paths, (["/m", "/applications/@me"] * 2)[:len(answers)])

    async def test_a_message_that_is_empty_only_once_does_not_count(self):
        # The first is really empty. So the page is read twice in any case.
        full = [{"id": "1", "content": ""}, {"id": "2", "content": "synthetic"}]
        blind = [full[0], {"id": "2", "content": ""}]
        on = {"flags": 1 << 18}
        for readings in ([blind, full], [full, full], [full, blind, full], [blind, full, blind, full]):
            answers = [answer for page in readings for answer in (page, on)]
            rest = gateway._Rest("fake", lambda *_: (200, {}, json.dumps(answers.pop(0)).encode()),
                                 AsyncMock())
            with self.subTest(readings=readings):
                self.assertEqual(await rest.messages("/m"), full)

    async def test_get_only_fixed_origin_no_redirect_and_no_error_body_disclosure(self):
        calls = []

        class Connection:
            def __init__(self, host, timeout):
                calls.append(host)

            def request(self, method, path, headers):
                calls.append((method, path, headers))

            def getresponse(self):
                return nullcontext(self)

            status = 302
            headers = {"Location": "https://invalid.invalid/"}

            def read(self, size):
                return b"private"

            def close(self):
                pass

        def request(token, path):
            return gateway.rights.request(token, path, connection=Connection)

        with self.assertRaises(gateway.GatewayError) as error:
            await gateway._Rest("fake", request).get("/gateway/bot")
        self.assertNotIn("private", str(error.exception))
        self.assertEqual(calls, ["discord.com", ("GET", "/api/v10/gateway/bot", {
            "Authorization": "Bot fake", "User-Agent": gateway.rights.USER_AGENT})])

    async def test_attachment_links_use_the_message_bucket_and_yield_after_failure(self):
        item = {"id": "6", "size": 1, "url": "synthetic"}
        reply = json.dumps({"channel_id": "2", "id": "4", "attachments": [item]}).encode()
        answers = iter([(429, {"Retry-After": "60"}, b""), (200, {}, b"[]"), (503, {}, b""),
                        (200, {}, reply), (403, {}, b"{}"), (404, {}, b'{"code":10008}')])
        calls, sleep = [], AsyncMock()

        def ask(token, path):
            calls.append((token, path))
            return next(answers)

        rest = gateway._Rest("fake", ask, sleep)
        client = gateway._Gateway("fake", "1", {}, rest)
        collector = gateway._Collector(client, None, self.fail, asyncio.get_running_loop())
        with self.assertRaises(gateway.Later):
            await collector.attachments("2", "4")
        self.assertEqual(await rest.get("/channels/2/messages"), [])
        self.assertGreater(sleep.await_args.args[0], 55)
        with self.assertRaises(gateway.Later):
            await collector.attachments("2", "4")
        self.assertEqual(await collector.attachments("2", "4"), {"6": item})
        for reason in (gateway.REFUSED, gateway.GONE):
            with self.assertRaisesRegex(gateway.Unavailable, reason):
                await collector.attachments("2", "4")
        self.assertEqual(calls, [("fake", "/channels/2/messages" + ("" if i == 1 else "/4"))
                                 for i in range(6)])

    def test_the_ordinary_request_can_only_read(self):
        wire = []

        class Connection(HTTPSConnection):
            def connect(self):
                self.sock = self

            def sendall(self, data):
                wire.append(data)

            def getresponse(self):
                raise ConnectionResetError

            def close(self):
                pass

        def ask(path, *more, **named):
            return gateway.rights.request("fake", path, *more, **named, connection=Connection)

        with self.assertRaises(ConnectionResetError):
            ask("/channels/2/messages?limit=100")
        head, end, body = b"".join(wire).partition(b"\r\n\r\n")
        self.assertTrue(head.startswith(b"GET /api/v10/channels/2/messages?limit=100 HTTP/1.1\r\n"))
        self.assertEqual((end, body), (b"\r\n\r\n", b""))
        wire.clear()
        for more, named in ((("POST",), {}), ((), {"method": "POST"}), ((), {"body": b"{}"}),
                            ((), {"data": b"{}"})):
            with self.subTest(more=more, named=named), self.assertRaises(TypeError):
                ask("/channels/2/messages", *more, **named)
        for path in ("/x HTTP/1.1\r\n\r\nPOST /api/v10/channels/2/messages", "/x\nDELETE /y"):
            with self.subTest(path=path), self.assertRaises(InvalidURL):
                ask(path)
        self.assertEqual(wire, [])

    def test_no_other_part_of_the_bridge_can_reach_a_server(self):
        """`rights.py` asks, `gateway.py` listens, `attachments.py` reads the CDN,
        and only `sending.write` can change a bot message.
        Any additional way out must fail here,
        also one through asyncio or another program."""
        folder = Path(gateway.__file__).parent
        ways = {"aiohttp", "ftplib", "http", "httpx", "requests", "smtplib", "socket", "ssl",
                "multiprocessing", "pty", "subprocess", "urllib", "urllib3", "websockets"}
        allowed = {
            "rights.py": {"http.client"},
            "sending.py": {"http.client"},
            "attachments.py": {"http.client", "urllib.parse"},
            # Of http.client only the name of its error, of urllib only the quoting.
            "gateway.py": {"http.client", "urllib.parse", "websockets.exceptions",
                           "websockets.legacy.client"},
            # The same two. It asks through `rights.py` as well.
            "count.py": {"http.client", "urllib.parse"},
            "saved.py": {"urllib.parse"},  # Only to take a question apart.
            "move.py": {"subprocess"},  # The local pack pipe, checked below.
            "move_checks.py": {"pty", "subprocess"},  # Isolated launcher trials.
            # Sockets of this computer, of the old network layer.
            "collector.py": {"socket"},
            "writer.py": {"socket"},
        }
        # The name of each call that opens a connection or starts a program.
        opens = re.compile(r"(\w+_connection|start_\w*server|create_\w*(server|endpoint)|sock_\w+"
                           r"|connect_\w+_pipe|create_subprocess_\w+|subprocess_\w+|system|popen"
                           r"|exec[lv]\w*|spawn\w+|posix_spawnp?|fork(pty)?|import_module"
                           r"|__import__)")
        program, own = "asyncio.create_subprocess_exec", "asyncio.start_unix_server"
        opened = {
            "delivery.py": [program],
            "mirror.py": [program],
            "move.py": ["subprocess.Popen"],
            "move_checks.py": ["os.fork", "pty.openpty", "subprocess.Popen", "subprocess.run"],
            # A file of this computer, never an address.
            "collector.py": [own],
            "writer.py": sorted([program, program, own, "asyncio.open_unix_connection"]),
        }
        checked = set()
        for file in folder.glob("*.py"):
            if file.name.startswith("test_"):
                continue
            checked.add(file.name)
            tree = ast.parse(file.read_text())
            found = {name for node in ast.walk(tree) for name in (
                [alias.name for alias in node.names] if isinstance(node, ast.Import)
                else [node.module or ""] if isinstance(node, ast.ImportFrom) else [])
                if name.split(".")[0] in ways}
            with self.subTest(file=file.name):
                self.assertEqual(found, allowed.get(file.name, set()))
                # Keep starts visible as qualified names below.
                for node in ast.walk(tree):
                    if isinstance(node, ast.ImportFrom):
                        self.assertNotIn(node.module, ("subprocess", "pty"))
                    elif isinstance(node, ast.Import):
                        for alias in node.names:
                            if alias.name in ("subprocess", "pty"):
                                self.assertIsNone(alias.asname)
                names = [ast.unparse(node) for node in ast.walk(tree)
                         if isinstance(node, (ast.Attribute, ast.Name))]
                self.assertEqual(sorted(name for name in names
                                        if opens.fullmatch(name.split(".")[-1])
                                        or (name.startswith(("subprocess.", "pty."))
                                            and name not in ("subprocess.PIPE", "subprocess.DEVNULL"))),
                                 opened.get(file.name, []))
                if file.name == "move.py":
                    pipes = [ast.unparse(node) for node in ast.walk(tree)
                             if isinstance(node, ast.Call) and ast.unparse(node.func) == "subprocess.Popen"]
                    self.assertEqual(pipes, ["subprocess.Popen([binary, 'pack-pipe', operation], "
                                             "stdin=subprocess.PIPE, stdout=subprocess.PIPE, "
                                             "stderr=subprocess.DEVNULL)"])
                calls = {ast.unparse(node) for node in ast.walk(tree)
                         if isinstance(node, ast.Attribute)
                         and ast.unparse(node).startswith("http.client.")}
                reads = file.name in ("rights.py", "attachments.py")
                self.assertLessEqual(calls, {"http.client.HTTPException"} | (
                    {"http.client.HTTPSConnection"} if reads or file.name == "sending.py" else set()))
                sends = [node for node in ast.walk(tree) if isinstance(node, ast.Call)
                         and ast.unparse(node.func) == "client.request"]
                if file.name == "sending.py":
                    write = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                                 and node.name == "write")
                    self.assertTrue(set(sends) <= set(ast.walk(write)))
                    self.assertEqual(sorted(node.args[0].value for node in sends),
                                     ["DELETE", "PATCH", "POST"])
                else:
                    self.assertEqual([node.args[0].value for node in sends], ["GET"] if reads else [])
                if file.name == "attachments.py":
                    self.assertEqual(ast.unparse(sends[0]),
                                     "client.request('GET', path, headers={'User-Agent': USER_AGENT})")
        self.assertLessEqual(set(allowed) | {"mirror.py", "places.py"}, checked)

    async def test_the_live_connection_says_only_that_it_listens(self):
        socket = Socket(READY)
        with patch.object(gateway, "_SAID", frozenset({1, 6})):
            with self.assertRaisesRegex(gateway.GatewayError, "only reads"):
                await Transcript(socket).client().listen(socket)
        self.assertEqual(socket.sent, [])
        self.assertEqual(gateway._SAID, {1, 2, 6})

    async def test_an_empty_page_of_a_used_channel_is_reported(self):
        for newest, page, said in (("20", [], 1), ("20", [message(19)], 0), (None, [], 0)):
            with self.subTest(newest=newest, page=len(page)):
                told, changed = [], asyncio.Event()
                script = Transcript(Socket(READY))
                script.responses["/channels/2"] = {"id": "2", "guild_id": "1",
                                                   "last_message_id": newest}
                script.responses["/channels/2/messages?before=21&limit=100"] = page

                async def forward(loop=asyncio.get_running_loop(), changed=changed):
                    loop.call_soon_threadsafe(changed.set)
                    return []

                script.responses["/channels/2/messages?after=9&limit=100"] = forward
                client = script.client()
                client.tell = told.append
                running = asyncio.create_task(
                    gateway._run(client, Spool(), lambda: None, look=True))
                async with asyncio.timeout(10):
                    await changed.wait()
                running.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await running
                self.assertEqual(told, [gateway.NO_HISTORY] * said)

    async def test_without_message_content_nothing_is_read(self):
        async def refused():
            raise ConnectionClosedError(Close(4014, "Disallowed intent(s)."), None)

        spool, script = Spool(), Transcript(Socket(refused))
        with self.assertRaisesRegex(gateway.GatewayError, "Message Content Intent is off"):
            await gateway._run(script.client(), spool, lambda: None)
        self.assertEqual(script.paths, ["/gateway/bot"])
        self.assertEqual(spool.messages, {})

    async def test_rate_limits_and_unknown_message(self):
        replies = iter([
            (429, {}, b'{"global":true,"retry_after":3.5}'),
            (429, {"Retry-After": "2"}, b""),
            (200, {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset-After": "4"}, b"[]"),
            (404, {}, b'{"code":10008}'),
            (404, {}, b'{"code":10003}'),
            (200, {}, b"null"),
            (404, {}, b'{"code":10008.0}'),
            (404, {}, b'{"code":"10008"}'),
            (404, {}, b'null'),
        ])
        script = Transcript()
        rest = gateway._Rest("fake", lambda *_: next(replies), script.sleep)
        self.assertEqual(await rest.get("/channels/2/messages"), [])
        self.assertIsNone(await rest.get("/channels/2/messages/3", message=True))
        self.assertEqual([round(wait, 1) for wait in script.waits], [3.5, 2, 4])
        for mid in range(4, 9):
            with self.assertRaises(gateway.GatewayError):
                await rest.get(f"/channels/2/messages/{mid}", message=True)
        waits = len(script.waits)
        replies = iter([(429, {"Retry-After": "600"}, b"")] * 9 + [(200, {}, b"[]")])
        self.assertEqual(await rest.get("/channels/2/messages"), [])
        self.assertEqual([round(wait) for wait in script.waits[waits + 1:]], [600] * 9)

    async def test_zero_rate_intervals_preserve_the_answer(self):
        reset = {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset-After": "0.000"}
        for status, headers, data in ((200, reset, {"id": "2"}), (201, reset, {"id": "3"}),
                                      (403, reset, {}), (429, {"Retry-After": "0"}, {}),
                                      (429, {}, {"retry_after": 0})):
            with self.subTest(status=status, headers=headers):
                body = json.dumps(data).encode()
                rest = gateway._Rest("fake", write=lambda *_: (status, headers, body))
                self.assertEqual(await rest.send(gateway.sending.write), (status, data, 1 / 50))
        for bad in ("-1", "NaN", "later", False):
            body = json.dumps({"retry_after": bad}).encode()
            rest = gateway._Rest("fake", write=lambda *_: (429, {}, body))
            with self.assertRaises(gateway.sending.Retry):
                await rest.send(gateway.sending.write)
        socket = Socket(interval=0)
        with self.assertRaisesRegex(gateway.GatewayError, "Invalid Discord interval"):
            await Transcript(socket).client().listen(socket)
        self.assertEqual(socket.sent, [])

    async def test_only_a_global_sending_limit_holds_back_a_read(self):
        for limited, expected in ((b'{"retry_after":7,"global":true}', 7),
                                  (b'{"retry_after":7}', 0)):
            script = Transcript()
            rest = gateway._Rest("fake", lambda *_: (200, {}, b"[]"), script.sleep,
                                 write=lambda *_: (429, {}, limited))
            with self.assertRaises(gateway.GatewayError):
                await rest.send(lambda *_: self.fail("an unknown operation got the token"))
            status, _, delay = await rest.send(gateway.sending.write)
            self.assertEqual((status, delay), (429, 7))
            self.assertEqual(await rest.get("/channels/2/messages"), [])
            self.assertEqual(round(sum(script.waits)), expected)


if __name__ == "__main__":
    unittest.main()
